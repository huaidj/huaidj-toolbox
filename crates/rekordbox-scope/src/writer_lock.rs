//! Self-identifying single-writer locks (B1-02).
//!
//! A lock file whose owner no longer exists used to refuse every later writer
//! forever: `create_new` + `share_mode(0)` cannot tell "another writer is
//! running" from "yesterday's crash left this file behind", so both became
//! `owned_library_writer_busy` with no way out and no evidence.
//!
//! Every lock now carries its own identity - owning pid, that process'
//! creation time (Windows FILETIME, 100 ns units), host name, writer role and
//! creation instant. Acquisition re-checks all of it:
//!
//! * another process holds the file exclusively -> a real concurrent writer,
//!   refuse (`writer_lock_busy_live_holder`);
//! * the record names a live process with a byte-identical start time -> a real
//!   concurrent writer, refuse (`writer_lock_owner_alive`);
//! * the record names another host -> refuse by default with a plain-language
//!   message (`writer_lock_foreign_host`): this build can prove nothing about a
//!   process on a different machine;
//! * anything else - owner gone, pid reused with a different start time, empty,
//!   legacy (`pid=...`) or damaged content, or a record that cannot be probed -
//!   is either stale (take over) or unverifiable (refuse). A takeover always
//!   writes an evidence record first: the old lock bytes verbatim, the verdict
//!   with its basis, and the action taken. Nothing is deleted silently; the lock
//!   path is reused and the previous content survives in the evidence log.
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

pub const LOCK_SCHEMA: &str = "mixtape.writer-lock.v1";
pub const EVIDENCE_SCHEMA: &str = "mixtape.writer-lock-evidence.v1";
pub const TAKEOVER_SCHEMA: &str = "mixtape.writer-lock-takeover.v1";
/// Refusal codes, kept stable so callers and tests can match on them.
pub const REFUSED_LIVE_HOLDER: &str = "writer_lock_busy_live_holder";
pub const REFUSED_OWNER_ALIVE: &str = "writer_lock_owner_alive";
pub const REFUSED_FOREIGN_HOST: &str = "writer_lock_foreign_host";
pub const REFUSED_UNVERIFIABLE: &str = "writer_lock_owner_unverifiable";

const MAX_LOCK_BYTES: u64 = 8 * 1024;
const MAX_EVIDENCE_BYTES: u64 = 4 * 1024 * 1024;

/// The identity a lock file states about itself.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct LockRecord {
    pub schema: String,
    /// Writer role, e.g. `owned-cover-rehearsal`, `import-apply`, `curation-archive`.
    pub writer: String,
    pub pid: u32,
    /// `GetProcessTimes` creation time: FILETIME 100 ns units. A reused pid has a
    /// different start time, which is what makes pid recycling detectable.
    pub process_started_100ns: u64,
    pub host: String,
    pub created_unix_ms: u64,
}

impl LockRecord {
    pub fn new(writer: &str) -> Result<Self> {
        Ok(Self {
            schema: LOCK_SCHEMA.into(),
            writer: writer.into(),
            pid: std::process::id(),
            process_started_100ns: current_process_start()
                .context("writer_lock_owner_start_time_unavailable")?,
            host: host_name(),
            created_unix_ms: now_ms()?,
        })
    }
}

/// What an existing lock file says about its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// A live process on this host claims ownership and its start time matches.
    OwnerAlive { pid: u32, host: String },
    /// The record names another machine; ownership cannot be proven here.
    ForeignHost { pid: u32, host: String },
    /// The owner cannot be checked (probe failed); treated as a live owner.
    Unverifiable { pid: u32, reason: &'static str },
    /// The recorded owner no longer exists, or its pid was reused.
    StaleOwner { pid: u32, reason: &'static str },
    /// The file content cannot identify any owner (empty/legacy/damaged).
    Corrupt { reason: &'static str },
}

impl Verdict {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::OwnerAlive { .. } => "owner_alive",
            Self::ForeignHost { .. } => "foreign_host",
            Self::Unverifiable { .. } => "owner_unverifiable",
            Self::StaleOwner { .. } => "stale_owner",
            Self::Corrupt { .. } => "corrupt_or_legacy",
        }
    }
    pub fn refuses(&self) -> bool {
        matches!(
            self,
            Self::OwnerAlive { .. } | Self::ForeignHost { .. } | Self::Unverifiable { .. }
        )
    }
    pub fn recorded_pid(&self) -> Option<u32> {
        match self {
            Self::OwnerAlive { pid, .. }
            | Self::ForeignHost { pid, .. }
            | Self::Unverifiable { pid, .. }
            | Self::StaleOwner { pid, .. } => Some(*pid),
            Self::Corrupt { .. } => None,
        }
    }
    pub fn reason(&self) -> &'static str {
        match self {
            Self::OwnerAlive { .. } => "owner_process_running_with_matching_start_time",
            Self::ForeignHost { .. } => "owner_recorded_on_another_host",
            Self::Unverifiable { reason, .. } | Self::StaleOwner { reason, .. } => reason,
            Self::Corrupt { reason } => reason,
        }
    }
    /// Plain-language sentence for user-facing surfaces.
    pub fn message(&self) -> String {
        match self {
            Self::OwnerAlive { pid, .. } => format!(
                "检测到正在运行的写者（进程 {pid} 就在本机且启动时间完全一致）；本次不写入。"
            ),
            Self::ForeignHost { pid, host } => format!(
                "该锁记录的主人来自另一台电脑（主机 {host}，进程 {pid}）。本机无法确认它是否仍在运行，默认拒绝写入同一资料库；请在原电脑完成操作，或人工确认后归档该锁文件再重试。"
            ),
            Self::Unverifiable { pid, .. } => format!(
                "无法确认锁记录的主人（进程 {pid}）是否仍在运行；按最坏情况处理，本次不写入。"
            ),
            Self::StaleOwner { pid, reason } => {
                format!("锁记录的主人（进程 {pid}）已不存在（{reason}），判定为陈旧锁。")
            }
            Self::Corrupt { reason } => {
                format!("锁文件内容无法自证身份（{reason}），且没有任何进程占用它，判定为陈旧锁。")
            }
        }
    }
}

/// Where takeover evidence is written. `root` is the declared owned workdir the
/// evidence file must stay inside; `file` is the evidence log itself.
#[derive(Clone, Copy)]
pub struct Evidence<'a> {
    pub root: &'a Path,
    pub file: &'a Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Acquisition {
    Fresh,
    TakenOver { verdict: Verdict },
}

#[derive(Debug)]
pub struct WriterLock {
    path: PathBuf,
    file: Option<File>,
    record: Vec<u8>,
    acquisition: Acquisition,
    takeover: Option<Value>,
}

impl WriterLock {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn acquisition(&self) -> &Acquisition {
        &self.acquisition
    }
    pub fn takeover(&self) -> Option<&Value> {
        self.takeover.as_ref()
    }
    /// The record this lock published about itself.
    pub fn record(&self) -> Result<LockRecord> {
        Ok(serde_json::from_slice(&self.record)?)
    }
}

impl Drop for WriterLock {
    fn drop(&mut self) {
        self.file.take();
        // Only ever remove our own lock: re-read and compare before deleting, so
        // a lock somebody else replaced is preserved.
        if let Ok(raw) = fs::read(&self.path) {
            if crate::document::digest(&raw) == crate::document::digest(&self.record) {
                let _ = fs::remove_file(&self.path);
            }
        }
    }
}

pub fn now_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| anyhow!(e))?
        .as_millis() as u64)
}

/// Acquire `path` for `writer`, taking over an unambiguously stale lock and
/// recording the takeover in `evidence`.
pub fn acquire(path: &Path, writer: &str, evidence: Option<Evidence<'_>>) -> Result<WriterLock> {
    ensure!(writer != "" && !writer.contains(':'), "writer_lock_role_invalid");
    let host = host_name();
    let record = LockRecord::new(writer)?;
    let bytes = serde_json::to_vec(&record)?;
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.file_attributes() & 0x400 == 0,
                "writer_lock_reparse_rejected:{}",
                path.display()
            );
            ensure!(
                meta.is_file(),
                "writer_lock_not_regular_file:{}",
                path.display()
            );
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(WriterLock {
                file: Some(create_lock(path, &bytes)?),
                path: path.to_path_buf(),
                record: bytes,
                acquisition: Acquisition::Fresh,
                takeover: None,
            });
        }
        Err(e) => bail!("writer_lock_metadata_failed:{}:{e}", path.display()),
    }
    // An exclusive open proves whether any process still holds this lock. It also
    // gives us the handle we keep for the whole write.
    let mut file = match OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Raced away between metadata and open: start from scratch.
            return Ok(WriterLock {
                file: Some(create_lock(path, &bytes)?),
                path: path.to_path_buf(),
                record: bytes,
                acquisition: Acquisition::Fresh,
                takeover: None,
            });
        }
        Err(e) if e.raw_os_error() == Some(32) => bail!(
            "{REFUSED_LIVE_HOLDER}:{} 另一个进程正持有该锁句柄（共享冲突 32），本次不写入。",
            path.display()
        ),
        Err(e) if e.raw_os_error() == Some(5) => bail!(
            "writer_lock_access_denied:{}:{e} 锁文件无法打开，原因未知，按最坏情况拒绝写入。",
            path.display()
        ),
        Err(e) => bail!("writer_lock_open_failed:{}:{e}", path.display()),
    };
    let mut raw = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    std::io::Read::by_ref(&mut file)
        .take(MAX_LOCK_BYTES)
        .read_to_end(&mut raw)?;
    let verdict = classify(&raw, &host);
    if verdict.refuses() {
        bail!(
            "{}:{}:{} {}",
            match verdict {
                Verdict::OwnerAlive { .. } => REFUSED_OWNER_ALIVE,
                Verdict::ForeignHost { .. } => REFUSED_FOREIGN_HOST,
                Verdict::Unverifiable { .. } => REFUSED_UNVERIFIABLE,
                _ => REFUSED_LIVE_HOLDER,
            },
            verdict.kind(),
            path.display(),
            verdict.message()
        );
    }
    let event = takeover_event(path, &raw, &meta_mtime(path), &verdict, &record)?;
    let evidence = evidence.ok_or_else(|| {
        anyhow!(
            "writer_lock_stale_takeover_requires_evidence:{}:判定为陈旧锁，但没有提供证据落盘位置；本次不接管、不删除、不写入任何文件。{}",
            path.display(),
            verdict.message()
        )
    })?;
    append_evidence(evidence.root, evidence.file, event.clone())?;
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(WriterLock {
        path: path.to_path_buf(),
        file: Some(file),
        record: bytes,
        acquisition: Acquisition::TakenOver { verdict },
        takeover: Some(event),
    })
}

fn create_lock(path: &Path, bytes: &[u8]) -> Result<File> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .with_context(|| format!("{REFUSED_LIVE_HOLDER}:{}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(file)
}

fn meta_mtime(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Classify existing lock bytes without modifying anything.
pub fn classify(raw: &[u8], host: &str) -> Verdict {
    if let Ok(record) = serde_json::from_slice::<LockRecord>(raw) {
        if record.schema == LOCK_SCHEMA {
            if !record.host.eq_ignore_ascii_case(host) {
                return Verdict::ForeignHost {
                    pid: record.pid,
                    host: record.host,
                };
            }
            return match probe(record.pid) {
                Owner::Alive(start) if start == record.process_started_100ns => {
                    Verdict::OwnerAlive {
                        pid: record.pid,
                        host: record.host,
                    }
                }
                Owner::Alive(_) => Verdict::StaleOwner {
                    pid: record.pid,
                    reason: "pid_reused_start_time_mismatch",
                },
                Owner::Gone => Verdict::StaleOwner {
                    pid: record.pid,
                    reason: "owner_process_not_running",
                },
                Owner::Unknown => Verdict::Unverifiable {
                    pid: record.pid,
                    reason: "owner_probe_failed",
                },
            };
        }
        // Valid JSON that is not our record: another tool or an older build.
        if let Some(pid) = serde_json::from_slice::<Value>(raw)
            .ok()
            .and_then(|v| v.get("pid").and_then(Value::as_u64))
            .and_then(|v| u32::try_from(v).ok())
        {
            return match probe(pid) {
                Owner::Alive(_) => Verdict::OwnerAlive {
                    pid,
                    host: String::new(),
                },
                Owner::Gone => Verdict::StaleOwner {
                    pid,
                    reason: "foreign_record_owner_not_running",
                },
                Owner::Unknown => Verdict::Unverifiable {
                    pid,
                    reason: "owner_probe_failed",
                },
            };
        }
        return Verdict::Corrupt {
            reason: "unrecognized_lock_record",
        };
    }
    if raw.is_empty() {
        return Verdict::Corrupt {
            reason: "empty_lock_file",
        };
    }
    if let Some(pid) = legacy_pid(raw) {
        return match probe(pid) {
            Owner::Alive(_) => Verdict::OwnerAlive {
                pid,
                host: String::new(),
            },
            Owner::Gone => Verdict::StaleOwner {
                pid,
                reason: "legacy_owner_process_not_running",
            },
            Owner::Unknown => Verdict::Unverifiable {
                pid,
                reason: "owner_probe_failed",
            },
        };
    }
    Verdict::Corrupt {
        reason: if String::from_utf8(raw.to_vec()).is_ok() {
            "unrecognized_legacy_lock"
        } else {
            "unreadable_lock_file"
        },
    }
}

/// `pid=<n>` style content written by older builds (and by the pinned Curator
/// CLI): the only ownership hint those files carry.
fn legacy_pid(raw: &[u8]) -> Option<u32> {
    let text = String::from_utf8_lossy(raw).to_lowercase();
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(at) = text[from..].find("pid") {
        let token_end = from + at + 3;
        let before_is_word = from + at > 0 && bytes.get(from + at - 1).is_some_and(|b| b.is_ascii_alphanumeric());
        let mut i = token_end;
        while bytes.get(i) == Some(&b' ') {
            i += 1;
        }
        if !before_is_word && bytes.get(i) == Some(&b'=') {
            i += 1;
            while bytes.get(i) == Some(&b' ') {
                i += 1;
            }
            let digits = bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0 {
                if let Ok(pid) = text[i..i + digits].parse::<u32>() {
                    return Some(pid);
                }
            }
        }
        from = token_end;
        if from >= text.len() {
            break;
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Alive(u64),
    Gone,
    Unknown,
}

#[cfg(windows)]
fn probe(pid: u32) -> Owner {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const ERROR_INVALID_PARAMETER: u32 = 87;
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    const STILL_ACTIVE: u32 = 259;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetProcessTimes(
            handle: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn GetExitCodeProcess(handle: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }
    if pid == 0 {
        return Owner::Unknown;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return match unsafe { GetLastError() } {
            ERROR_INVALID_PARAMETER => Owner::Gone,
            _ => Owner::Unknown,
        };
    }
    let mut creation = FileTime::default();
    let mut exit = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    let times = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    // A process that has terminated still answers OpenProcess while any handle
    // keeps its object alive; only the exit code proves whether it is running.
    let mut code = STILL_ACTIVE;
    let running = unsafe { GetExitCodeProcess(handle, &mut code) };
    unsafe { CloseHandle(handle) };
    if times == 0 || running == 0 {
        return Owner::Unknown;
    }
    if code != STILL_ACTIVE {
        return Owner::Gone;
    }
    Owner::Alive(((creation.high as u64) << 32) | creation.low as u64)
}

#[cfg(not(windows))]
fn probe(pid: u32) -> Owner {
    if pid == std::process::id() {
        return Owner::Alive(0);
    }
    Owner::Unknown
}

/// Start time of the running process (Windows FILETIME 100 ns units).
pub fn current_process_start() -> Option<u64> {
    match probe(std::process::id()) {
        Owner::Alive(start) => Some(start),
        _ => None,
    }
}

/// Start time reported for `pid`, or `None` when the process is gone or cannot
/// be probed. A terminated process reads as gone even if handles still pin it.
pub fn process_start_100ns(pid: u32) -> Option<u64> {
    match probe(pid) {
        Owner::Alive(start) => Some(start),
        _ => None,
    }
}

#[cfg(windows)]
pub fn host_name() -> String {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetComputerNameW(buffer: *mut u16, size: *mut u32) -> i32;
    }
    let mut buffer = [0u16; 256];
    let mut size = buffer.len() as u32;
    if unsafe { GetComputerNameW(buffer.as_mut_ptr(), &mut size) } != 0 && size > 0 {
        return String::from_utf16_lossy(&buffer[..size as usize]);
    }
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "unknown-host".into())
}

#[cfg(not(windows))]
pub fn host_name() -> String {
    std::env::var("HOSTNAME").unwrap_or_else(|_| "unknown-host".into())
}

fn takeover_event(
    path: &Path,
    raw: &[u8],
    mtime_unix_ms: &u64,
    verdict: &Verdict,
    new_record: &LockRecord,
) -> Result<Value> {
    let text = String::from_utf8(raw.to_vec()).ok();
    Ok(json!({
        "schema": TAKEOVER_SCHEMA,
        "at_unix_ms": now_ms()?,
        "host": host_name(),
        "lock": {
            "path": path.display().to_string(),
            "bytes": raw.len(),
            "sha256": crate::document::digest(raw),
            "modified_unix_ms": mtime_unix_ms,
            "content_text": text,
            "content_hex": if text.is_none() { Some(hex(raw)) } else { None },
        },
        "verdict": {
            "kind": verdict.kind(),
            "reason": verdict.reason(),
            "recorded_pid": verdict.recorded_pid(),
            "message": verdict.message(),
        },
        "action": {
            "kind": "exclusive_takeover",
            "old_content_preserved_in_this_record": true,
            "lock_file_deleted": false,
            "lock_file_renamed": false,
            "lock_path_reused": true,
            "new_owner_pid": new_record.pid,
            "new_owner_writer": new_record.writer,
            "new_owner_process_started_100ns": new_record.process_started_100ns,
        },
    }))
}

fn hex(raw: &[u8]) -> String {
    raw.iter().map(|b| format!("{b:02x}")).collect()
}

/// Append one event to the evidence log. Existing events are never discarded:
/// an unreadable log refuses the takeover instead of being overwritten.
pub fn append_evidence(root: &Path, file: &Path, event: Value) -> Result<()> {
    huaidj_audio_prepare::validate_owned_output(root, file).map_err(|e| anyhow!(e))?;
    huaidj_identity_cover::source_index::no_links(file).map_err(|e| anyhow!(e))?;
    let mut log = match fs::read(file) {
        Ok(raw) if raw.len() as u64 <= MAX_EVIDENCE_BYTES => serde_json::from_slice::<Value>(&raw)
            .with_context(|| format!("writer_lock_evidence_log_unreadable:{}", file.display()))?,
        Ok(_) => bail!(
            "writer_lock_evidence_log_too_large:{}",
            file.display()
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            json!({"schema": EVIDENCE_SCHEMA, "events": []})
        }
        Err(e) => bail!("writer_lock_evidence_read_failed:{}:{e}", file.display()),
    };
    log["schema"] = json!(EVIDENCE_SCHEMA);
    log["events"]
        .as_array_mut()
        .context("writer_lock_evidence_log_shape")?
        .push(event);
    crate::document::save_replace_owned(root, file, &log)?;
    Ok(())
}

/// Evidence for a stale *compatible* lock that is allowed to stay on disk
/// byte-identical (it is never modified or renamed, only judged).
pub fn compatible_lock_event(
    path: &Path,
    raw: &[u8],
    verdict: &Verdict,
    action: &str,
) -> Result<Value> {
    Ok(json!({
        "schema": TAKEOVER_SCHEMA,
        "at_unix_ms": now_ms()?,
        "host": host_name(),
        "lock": {
            "path": path.display().to_string(),
            "bytes": raw.len(),
            "sha256": crate::document::digest(raw),
            "modified_unix_ms": meta_mtime(path),
            "content_text": String::from_utf8(raw.to_vec()).ok(),
        },
        "verdict": {
            "kind": verdict.kind(),
            "reason": verdict.reason(),
            "recorded_pid": verdict.recorded_pid(),
            "message": verdict.message(),
        },
        "action": {
            "kind": action,
            "old_content_preserved_in_this_record": true,
            "lock_file_deleted": false,
            "lock_file_renamed": false,
            "lock_file_left_byte_identical": true,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// sha256 of the two lock files observed read-only on this machine
    /// (2026-10-14): `master.db.mixtape-writer.lock` = b"0" and
    /// `mixtape-artwork-writer.lock` = b"".
    const REAL_WRITER_LOCK_SHA: &str =
        "5feceb66ffc86f38d952786c6d696c79c2dbc239dd4e91b46729d73a27fb57e9";
    const REAL_ARTWORK_LOCK_SHA: &str =
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    /// Optional fixture directory holding byte-identical copies of the real
    /// stale locks, so the shipped tests can run against the real bytes.
    const REAL_FIXTURE_DIR: &str = "HUAIDJ_REAL_STALE_LOCK_DIR";
    const CHILD_LOCK: &str = "HUAIDJ_LOCK_CHILD_TARGET";
    const CHILD_READY: &str = "HUAIDJ_LOCK_CHILD_READY";

    fn sandbox(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "huaidj-lock-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn evidence_file(root: &Path) -> PathBuf {
        root.join("writer-lock-evidence.json")
    }

    /// The real stale bytes: from the fixture directory when the machine's own
    /// files are pointed at, otherwise the same byte values recorded in the
    /// audit (both hash-checked below, so the two paths cannot silently differ).
    fn real_stale_locks() -> Vec<(&'static str, Vec<u8>)> {
        let names = [
            "master.db.mixtape-writer.lock",
            "mixtape-artwork-writer.lock",
        ];
        match std::env::var(REAL_FIXTURE_DIR) {
            Ok(dir) => names
                .iter()
                .map(|name| {
                    (
                        *name,
                        fs::read(Path::new(&dir).join(name))
                            .unwrap_or_else(|e| panic!("real fixture {name}: {e}")),
                    )
                })
                .collect(),
            Err(_) => vec![
                ("master.db.mixtape-writer.lock", b"0".to_vec()),
                ("mixtape-artwork-writer.lock", Vec::new()),
            ],
        }
    }

    #[test]
    fn fresh_lock_states_its_owner_and_is_removed_by_its_owner() {
        let root = sandbox("fresh");
        let ev_file = evidence_file(&root);
        let ev = Evidence { root: &root, file: &ev_file };
        let lock_path = root.join("huaidj-cover-writer.lock");
        {
            let lock = acquire(&lock_path, "test-fresh", Some(ev)).unwrap();
            assert_eq!(*lock.acquisition(), Acquisition::Fresh);
            // The owning handle is exclusive: the record is read through the guard.
            let stored = lock.record().unwrap();
            assert_eq!(stored.schema, LOCK_SCHEMA);
            assert_eq!(stored.writer, "test-fresh");
            assert_eq!(stored.pid, std::process::id());
            assert_eq!(stored.process_started_100ns, current_process_start().unwrap());
            assert_eq!(stored.host, host_name());
            assert!(stored.created_unix_ms > 0);
        }
        assert!(!lock_path.exists(), "the owner removes its own lock");
    }

    #[test]
    fn real_world_stale_locks_are_taken_over_and_recorded_verbatim() {
        let root = sandbox("stale");
        let ev_file = evidence_file(&root);
        let ev = Evidence { root: &root, file: &ev_file };
        let source = std::env::var(REAL_FIXTURE_DIR)
            .unwrap_or_else(|_| "recorded audit bytes".into());
        println!("stale-lock evidence source: {source}");
        for (name, raw) in real_stale_locks() {
            println!(
                "{name}: bytes={} sha256={} verdict={:?}",
                raw.len(),
                crate::document::digest(&raw),
                classify(&raw, &host_name())
            );
            assert_eq!(
                crate::document::digest(&raw),
                if name.contains("artwork") {
                    REAL_ARTWORK_LOCK_SHA
                } else {
                    REAL_WRITER_LOCK_SHA
                },
                "the fixture bytes are the ones recorded from the real library"
            );
            fs::create_dir_all(root.join("library")).unwrap();
            let lock_path = root.join("library").join("huaidj-cover-writer.lock");
            fs::write(&lock_path, &raw).unwrap();
            let lock = acquire(&lock_path, "test-takeover", Some(ev)).unwrap();
            match lock.acquisition() {
                Acquisition::TakenOver { verdict } => {
                    assert!(
                        !verdict.refuses(),
                        "{name}: stale content must not refuse"
                    );
                    assert!(matches!(verdict, Verdict::Corrupt { .. }), "{name}: {verdict:?}");
                }
                other => panic!("{name}: expected a takeover, got {other:?}"),
            }
            let takeover = lock.takeover().unwrap();
            assert_eq!(takeover["lock"]["sha256"], json!(crate::document::digest(&raw)));
            assert_eq!(takeover["lock"]["bytes"], json!(raw.len()));
            assert_eq!(
                takeover["lock"]["content_text"],
                if raw.is_empty() { json!("") } else { json!("0") }
            );
            assert_eq!(takeover["action"]["old_content_preserved_in_this_record"], true);
            assert_eq!(takeover["action"]["lock_file_deleted"], false);
            assert_eq!(takeover["action"]["new_owner_writer"], "test-takeover");
            // The lock path is now owned by this process and states its identity.
            let stored = lock.record().unwrap();
            assert_eq!(stored.writer, "test-takeover");
            drop(lock);
            assert!(!lock_path.exists());
        }
        let log: Value = serde_json::from_slice(&fs::read(&ev_file).unwrap()).unwrap();
        assert_eq!(log["schema"], EVIDENCE_SCHEMA);
        assert_eq!(log["events"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn live_owner_record_refuses_even_when_the_file_is_free() {
        let root = sandbox("live-owner");
        let ev_file = evidence_file(&root);
        let ev = Evidence { root: &root, file: &ev_file };
        let lock_path = root.join("huaidj-cover-writer.lock");
        let record = LockRecord {
            schema: LOCK_SCHEMA.into(),
            writer: "someone-else".into(),
            pid: std::process::id(),
            process_started_100ns: current_process_start().unwrap(),
            host: host_name(),
            created_unix_ms: now_ms().unwrap(),
        };
        fs::write(&lock_path, serde_json::to_vec(&record).unwrap()).unwrap();
        let refused = acquire(&lock_path, "test", Some(ev)).unwrap_err().to_string();
        assert!(refused.starts_with(REFUSED_OWNER_ALIVE), "{refused}");
        // Nothing was rewritten: the live owner's record is intact.
        let stored: LockRecord = serde_json::from_slice(&fs::read(&lock_path).unwrap()).unwrap();
        assert_eq!(stored.writer, "someone-else");
    }

    #[test]
    fn reused_pid_with_a_different_start_time_is_stale() {
        let root = sandbox("pid-reuse");
        let ev_file = evidence_file(&root);
        let ev = Evidence { root: &root, file: &ev_file };
        let lock_path = root.join("huaidj-cover-writer.lock");
        let record = LockRecord {
            schema: LOCK_SCHEMA.into(),
            writer: "crashed-build".into(),
            pid: std::process::id(),
            // Same pid, different process instance: exactly what pid recycling looks like.
            process_started_100ns: current_process_start().unwrap().wrapping_sub(1),
            host: host_name(),
            created_unix_ms: 1,
        };
        fs::write(&lock_path, serde_json::to_vec(&record).unwrap()).unwrap();
        let lock = acquire(&lock_path, "test-reuse", Some(ev)).unwrap();
        match lock.acquisition() {
            Acquisition::TakenOver { verdict } => assert_eq!(
                verdict.reason(),
                "pid_reused_start_time_mismatch"
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn foreign_host_lock_is_refused_with_a_plain_language_reason() {
        let root = sandbox("foreign");
        let ev_file = evidence_file(&root);
        let ev = Evidence { root: &root, file: &ev_file };
        let lock_path = root.join("huaidj-cover-writer.lock");
        let record = LockRecord {
            schema: LOCK_SCHEMA.into(),
            writer: "other-machine".into(),
            pid: 4242,
            process_started_100ns: 1,
            host: "OTHER-STUDIO-PC".into(),
            created_unix_ms: 1,
        };
        fs::write(&lock_path, serde_json::to_vec(&record).unwrap()).unwrap();
        let refused = acquire(&lock_path, "test", Some(ev)).unwrap_err().to_string();
        assert!(refused.starts_with(REFUSED_FOREIGN_HOST), "{refused}");
        assert!(refused.contains("OTHER-STUDIO-PC"), "{refused}");
        assert!(refused.contains("另一台电脑"), "{refused}");
        let stored: LockRecord = serde_json::from_slice(&fs::read(&lock_path).unwrap()).unwrap();
        assert_eq!(stored.host, "OTHER-STUDIO-PC");
    }

    #[test]
    fn legacy_pid_records_are_judged_by_their_own_owner_hint() {
        let root = sandbox("legacy");
        let ev_file = evidence_file(&root);
        let ev = Evidence { root: &root, file: &ev_file };
        let live = root.join("live.lock");
        fs::write(
            &live,
            format!("pid={} operation=archive-abc", std::process::id()),
        )
        .unwrap();
        let refused = acquire(&live, "test", Some(ev)).unwrap_err().to_string();
        assert!(refused.starts_with(REFUSED_OWNER_ALIVE), "{refused}");
        let stale = root.join("stale.lock");
        // A pid that cannot be running (big pids collide with the reserved range).
        fs::write(&stale, b"pid=4294967294 operation=archive-old").unwrap();
        let lock = acquire(&stale, "test-legacy", Some(ev)).unwrap();
        assert!(matches!(
            lock.acquisition(),
            Acquisition::TakenOver { .. }
        ));
    }

    #[test]
    fn takeover_refuses_without_an_evidence_sink_and_leaves_the_lock_untouched() {
        let root = sandbox("no-evidence");
        let lock_path = root.join("huaidj-cover-writer.lock");
        fs::write(&lock_path, b"0").unwrap();
        let refused = acquire(&lock_path, "test", None).unwrap_err().to_string();
        assert!(
            refused.starts_with("writer_lock_stale_takeover_requires_evidence"),
            "{refused}"
        );
        assert_eq!(fs::read(&lock_path).unwrap(), b"0");
    }

    #[test]
    fn a_live_writer_process_refuses_and_its_crash_makes_the_lock_stale() {
        let root = sandbox("live-process");
        let ev_file = evidence_file(&root);
        let ev = Evidence { root: &root, file: &ev_file };
        let lock_path = root.join("huaidj-cover-writer.lock");
        let ready = root.join("child-ready.txt");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "writer_lock::tests::child_process_holds_the_lock_until_it_is_killed",
                "--nocapture",
            ])
            .env(CHILD_LOCK, &lock_path)
            .env(CHILD_READY, &ready)
            .spawn()
            .unwrap();
        for _ in 0..200 {
            if ready.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(ready.exists(), "the child never acquired the lock");
        let refused = acquire(&lock_path, "test", Some(ev)).unwrap_err().to_string();
        assert!(
            refused.starts_with(REFUSED_LIVE_HOLDER) || refused.starts_with(REFUSED_OWNER_ALIVE),
            "{refused}"
        );
        // Hard kill: no destructor, no cleanup - exactly a crash mid-write.
        let crashed = child.id();
        child.kill().unwrap();
        let _ = child.wait();
        assert!(lock_path.exists(), "a crashed writer leaves its lock behind");
        // Keep the reaped child handle alive while we re-check: a terminated
        // process must read as gone, not as a writer that still owns the lock.
        let mut probed = None;
        for _ in 0..100 {
            probed = process_start_100ns(crashed);
            if probed.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(probed, None, "a killed owner must read as gone");
        let lock = acquire(&lock_path, "test-after-crash", Some(ev)).unwrap();
        match lock.acquisition() {
            Acquisition::TakenOver { verdict } => {
                assert_eq!(verdict.reason(), "owner_process_not_running")
            }
            other => panic!("{other:?}"),
        }
        let log: Value = serde_json::from_slice(&fs::read(&ev_file).unwrap()).unwrap();
        let events = log["events"].as_array().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["action"]["kind"], "exclusive_takeover");
        assert_eq!(events[0]["verdict"]["reason"], "owner_process_not_running");
        assert_eq!(events[0]["verdict"]["recorded_pid"], crashed);
    }

    #[test]
    fn child_process_holds_the_lock_until_it_is_killed() {
        let Ok(target) = std::env::var(CHILD_LOCK) else {
            return;
        };
        let ready = std::env::var(CHILD_READY).unwrap();
        let _lock = acquire(Path::new(&target), "test-child-holder", None).unwrap();
        fs::write(&ready, b"ready").unwrap();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}
