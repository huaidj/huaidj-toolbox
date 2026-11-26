//! Atomic publication for every result document this crate writes.
//!
//! B2 M-4/M-12: `create_new` + `write_all` + `sync_all` is not atomic. A crash,
//! a full disk or a killed process left a truncated document under the real
//! name, and the next attempt then failed forever with `AlreadyExists`.
//!
//! Every document is now staged as a sibling `.tmp`, flushed, then published
//! with one directory-entry move:
//!
//! * `save`/`save_owned` keep the repository-wide "never overwrite evidence"
//!   rule (`PublishMode::NoReplace`): a target that already exists is reported
//!   as an interrupted previous write instead of being overwritten, and the
//!   target name never appears half-written;
//! * `save_replace` is for documents that are rewritten (the writer-lock
//!   evidence log): the old file stays complete and readable until the new one
//!   is complete on disk.
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;

static STAGE_SERIAL: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
#[cfg(not(windows))]
const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;

pub(crate) fn digest(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}

/// Readback hash of a published document. Never follows a reparse point twice:
/// callers validate the path before calling.
pub(crate) fn file_digest(p: &Path) -> Result<String> {
    let raw = fs::read(p).with_context(|| format!("document_readback_io:{}", p.display()))?;
    Ok(digest(&raw))
}

fn parent_of(p: &Path) -> Result<&Path> {
    let parent = p.parent().context("document_parent")?;
    ensure!(
        parent.is_dir(),
        "document_parent_missing:{}",
        parent.display()
    );
    Ok(parent)
}

fn unique_stage(parent: &Path, name: &str, tag: &str) -> Result<PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| anyhow!(e))?
        .as_nanos();
    let serial = STAGE_SERIAL.fetch_add(1, Ordering::Relaxed);
    Ok(parent.join(format!(
        "{name}.{tag}-{}-{stamp}-{serial}.tmp",
        std::process::id()
    )))
}

/// Reserve a unique sibling staging name for a binary copy (no file is created).
pub(crate) fn staged_path(path: &Path, tag: &str) -> Result<PathBuf> {
    let parent = parent_of(path)?;
    let name = path
        .file_name()
        .context("document_name")?
        .to_string_lossy()
        .into_owned();
    unique_stage(parent, &name, tag)
}

/// Create, fill and flush a sibling staging file. The caller owns cleanup.
pub(crate) fn stage(path: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let parent = parent_of(path)?;
    let name = path
        .file_name()
        .context("document_name")?
        .to_string_lossy()
        .into_owned();
    for _ in 0..32 {
        let staged = unique_stage(parent, &name, "stage")?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(windows)]
        options.share_mode(1);
        let mut file = match options.open(&staged) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => bail!("document_stage_create:{}:{e}", staged.display()),
        };
        if let Err(e) = file.write_all(bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&staged);
            bail!("document_stage_write:{}:{e}", staged.display());
        }
        return Ok(staged);
    }
    bail!("document_stage_collision_limit")
}

fn stage_scope(staged: &Path, target: &Path) -> Result<()> {
    ensure!(
        staged.parent().is_some()
            && staged.parent() == target.parent()
            && staged.extension().is_some_and(|e| e == "tmp"),
        "document_stage_scope"
    );
    Ok(())
}

#[cfg(windows)]
fn move_file(staged: &Path, target: &Path, flags: u32) -> Result<()> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(source: *const u16, destination: *const u16, flags: u32) -> i32;
    }
    fn wide(path: &Path) -> Vec<u16> {
        let text = path.to_string_lossy().replace('/', "\\");
        let mut value = if text.starts_with("\\\\?\\") {
            vec![]
        } else {
            vec![92, 92, 63, 92]
        };
        value.extend(text.encode_utf16());
        value.push(0);
        value
    }
    let source = wide(staged);
    let destination = wide(target);
    if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), flags) } != 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if flags & MOVEFILE_REPLACE_EXISTING == 0
        && matches!(error.raw_os_error(), Some(80) | Some(183))
    {
        bail!(
            "document_target_exists_previous_write_interrupted:{}",
            target.display()
        );
    }
    bail!("document_publish_failed:{}:{error}", target.display())
}

#[cfg(not(windows))]
fn move_file(staged: &Path, target: &Path, flags: u32) -> Result<()> {
    if flags & MOVEFILE_REPLACE_EXISTING == 0 && target.exists() {
        bail!(
            "document_target_exists_previous_write_interrupted:{}",
            target.display()
        );
    }
    fs::rename(staged, target).with_context(|| format!("document_publish_failed:{}", target.display()))
}

/// Publish a staged sibling, refusing to replace an existing document.
pub(crate) fn publish_no_replace(staged: &Path, target: &Path) -> Result<()> {
    stage_scope(staged, target)?;
    move_file(staged, target, 0x8)
}

/// Publish a staged sibling, replacing the previous complete document.
pub(crate) fn publish_replace(staged: &Path, target: &Path) -> Result<()> {
    stage_scope(staged, target)?;
    move_file(staged, target, 0x1 | 0x8)
}

fn publish_bytes(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    let staged = stage(path, bytes)?;
    let expected = digest(bytes);
    let published = if replace {
        publish_replace(&staged, path)
    } else {
        publish_no_replace(&staged, path)
    };
    if let Err(e) = published {
        let _ = fs::remove_file(&staged);
        return Err(e);
    }
    let actual = file_digest(path)?;
    ensure!(
        actual == expected,
        "document_readback_mismatch:{}:{actual}",
        path.display()
    );
    Ok(())
}

/// Atomic `create_new`-equivalent document write (no overwrite, no half file).
pub fn save(path: &Path, value: &Value) -> Result<()> {
    publish_bytes(path, &serde_json::to_vec(value)?, false)
}

/// Atomic `create_new`-equivalent write of already serialised bytes.
pub fn save_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    publish_bytes(path, bytes, false)
}

/// Atomic replace-write for documents that are rewritten in place.
pub(crate) fn save_replace(path: &Path, value: &Value) -> Result<()> {
    publish_bytes(path, &serde_json::to_vec(value)?, true)
}

/// Boundary-checked variant: the document must live below the declared owned
/// workdir, so no write can escape the validated root (B2 §3).
pub fn save_owned(root: &Path, path: &Path, value: &Value) -> Result<()> {
    huaidj_audio_prepare::validate_owned_output(root, path).map_err(|e| anyhow!(e))?;
    huaidj_identity_cover::source_index::no_links(path).map_err(|e| anyhow!(e))?;
    save(path, value)
}

/// Boundary-checked atomic replace-write for a document below an owned root.
pub(crate) fn save_replace_owned(root: &Path, path: &Path, value: &Value) -> Result<()> {
    huaidj_audio_prepare::validate_owned_output(root, path).map_err(|e| anyhow!(e))?;
    huaidj_identity_cover::source_index::no_links(path).map_err(|e| anyhow!(e))?;
    save_replace(path, value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Read;

    fn sandbox(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "huaidj-document-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn save_publishes_whole_documents_and_leaves_no_stage_behind() {
        let root = sandbox("save");
        let target = root.join("result.json");
        save(&target, &json!({"schema":"test","value":1})).unwrap();
        let stored: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        assert_eq!(stored["value"], 1);
        assert_eq!(
            fs::read_dir(&root)
                .unwrap()
                .filter_map(|e| e.ok())
                .count(),
            1
        );
    }

    #[test]
    fn save_reports_an_existing_document_instead_of_overwriting_it() {
        let root = sandbox("no-replace");
        let target = root.join("result.json");
        save(&target, &json!({"generation":1})).unwrap();
        let refused = save(&target, &json!({"generation":2})).unwrap_err().to_string();
        assert!(
            refused.starts_with("document_target_exists_previous_write_interrupted"),
            "{refused}"
        );
        let stored: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        assert_eq!(stored["generation"], 1);
        // Only the complete first document is on disk; the second stage was cleaned up.
        assert_eq!(
            fs::read_dir(&root)
                .unwrap()
                .filter_map(|e| e.ok())
                .count(),
            1
        );
    }

    #[test]
    fn save_replace_keeps_the_previous_document_readable_until_the_new_one_lands() {
        let root = sandbox("replace");
        let target = root.join("evidence.json");
        save_replace(&target, &json!({"events":[1]})).unwrap();
        save_replace(&target, &json!({"events":[1,2]})).unwrap();
        let stored: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        assert_eq!(stored["events"].as_array().unwrap().len(), 2);
        assert_eq!(
            fs::read_dir(&root)
                .unwrap()
                .filter_map(|e| e.ok())
                .count(),
            1
        );
    }

    #[test]
    fn save_owned_refuses_targets_outside_the_declared_workdir() {
        let root = sandbox("boundary");
        let inner = root.join("inner");
        fs::create_dir(&inner).unwrap();
        assert!(save_owned(&root, &inner.join("ok.json"), &json!({})).is_ok());
        assert_eq!(
            save_owned(&root, &root.parent().unwrap().join("escape.json"), &json!({}))
                .unwrap_err()
                .to_string(),
            "out_must_be_inside_workdir"
        );
        assert!(save_owned(&root, &root.join("..").join("escape.json"), &json!({})).is_err());
        assert!(!root.parent().unwrap().join("escape.json").exists());
    }

    /// The staging half of a publish, executed in a child process that is then
    /// hard-killed. A crash may leave a recognisable `.tmp`, never a half-written
    /// document under the real name, and the next attempt must still succeed.
    const CRASH_TARGET: &str = "HUAIDJ_DOCUMENT_CRASH_TARGET";

    #[test]
    fn crash_mid_write_leaves_no_half_document_and_retry_succeeds() {
        let root = sandbox("crash");
        let target = root.join("result.json");
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "document::tests::crash_child_stages_half_a_document_then_aborts",
                "--nocapture",
            ])
            .env(CRASH_TARGET, &target)
            .status()
            .unwrap();
        assert!(!child.success(), "the child must be killed, not exit cleanly");
        assert!(
            !target.exists(),
            "a crash during the write must not create the document"
        );
        let leftovers = fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "tmp"))
            .collect::<Vec<_>>();
        assert_eq!(leftovers.len(), 1, "the interrupted write is a recognisable .tmp");
        let mut half = vec![];
        fs::File::open(leftovers[0].path())
            .unwrap()
            .read_to_end(&mut half)
            .unwrap();
        assert!(!half.is_empty() && serde_json::from_slice::<Value>(&half).is_err());
        // Self-healing: no `create_new` dead end, the retry publishes normally.
        save(&target, &json!({"schema":"retry","ok":true})).unwrap();
        let stored: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        assert_eq!(stored["ok"], true);
    }

    #[test]
    fn crash_child_stages_half_a_document_then_aborts() {
        let Ok(target) = std::env::var(CRASH_TARGET) else {
            return;
        };
        let staged = stage(Path::new(&target), b"{\"schema\":\"half\"").unwrap();
        // Kill the process with the staging write still in flight: no Drop runs,
        // no cleanup, exactly like a power loss or a task-manager kill.
        let _ = staged;
        std::process::abort();
    }
}
