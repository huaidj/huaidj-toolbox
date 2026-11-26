//! Local DJ adapters share the current native process and cancellation scope.
//! Decoding preserves all audio bytes (including embedded tags/artwork).
use crate::{conversion_cancel as cancel, cover_sync as guard};
use anyhow::{anyhow, ensure, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct Receipt {
    pub schema: String,
    pub input_path: PathBuf,
    pub input_sha256: String,
    pub audio_path: PathBuf,
    pub audio_sha256: String,
    pub audio_bytes: u64,
    pub format: String,
}
pub fn is_encrypted_extension(extension: &str) -> bool {
    dj_audio_bridge::is_encrypted_extension(extension)
}
/// Some wrappers have a stable header; QMC requires its filename/trailer context.
pub fn kind(input: &Path) -> Result<Option<String>> {
    let ext = input
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if is_encrypted_extension(&ext) {
        return Ok(Some(ext));
    }
    let mut prefix = [0; 16];
    let size = File::open(input)?.read(&mut prefix)?;
    let prefix = &prefix[..size];
    Ok(
        if prefix
            == [
                0x7c, 0xd5, 0x32, 0xeb, 0x86, 0x02, 0x7f, 0x4b, 0xa8, 0xaf, 0xa6, 0x8e, 0x0f, 0xff,
                0x99, 0x14,
            ]
        {
            Some("kgm".into())
        } else if prefix
            == [
                0x05, 0x28, 0xbc, 0x96, 0xe9, 0xe4, 0x5a, 0x43, 0x91, 0xaa, 0xbd, 0xd0, 0x7a, 0xf5,
                0x36, 0x31,
            ]
        {
            Some("vpr".into())
        } else if prefix.starts_with(b"yeelion-kuwo") {
            Some("kwm".into())
        } else {
            None
        },
    )
}
fn absolute(path: &Path) -> Result<PathBuf> {
    huaidj_identity_cover::source_index::local_absolute(path).map_err(|e| anyhow!(e))
}
fn hash_file(file: &mut File) -> Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut h = Sha256::new();
    let mut block = [0; 65536];
    loop {
        cancel::checkpoint()?;
        let n = file.read(&mut block)?;
        if n == 0 {
            break;
        }
        h.update(&block[..n]);
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(format!("{:x}", h.finalize()))
}
#[cfg(test)]
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
struct HashingWriter<'a> {
    file: &'a mut File,
    hash: Sha256,
}
impl Write for HashingWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let n = self.file.write(bytes)?;
        self.hash.update(&bytes[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
fn open_lease(path: &Path, limit: u64) -> Result<File> {
    guard::no_links(path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let file = options.open(path)?;
    ensure!(file.metadata()?.is_file(), "input must be a regular file");
    ensure!(
        file.metadata()?.len() <= limit,
        "input exceeds allowed size"
    );
    Ok(file)
}
fn read_lease(path: &Path, limit: u64) -> Result<(File, Vec<u8>)> {
    let mut file = open_lease(path, limit)?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    let mut block = [0; 65536];
    loop {
        cancel::checkpoint()?;
        let n = file.read(&mut block)?;
        if n == 0 {
            break;
        }
        ensure!(
            bytes.len() as u64 + n as u64 <= limit,
            "input exceeds allowed size"
        );
        bytes.extend_from_slice(&block[..n]);
    }
    ensure!(bytes.len() as u64 == size, "source changed while reading");
    Ok((file, bytes))
}
struct EmptyOutput(PathBuf);
pub fn receipt(path: &Path) -> Result<Receipt> {
    let mut file = open_lease(path, 64 * 1024)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
struct Replay {
    hash: Sha256,
    bytes: u64,
}
impl Write for Replay {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.hash.update(bytes);
        self.bytes += bytes.len() as u64;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
/// Replay decryption without creating outputs. Explicit keys stay only in memory.
/// The enclosing caller pins the receipt/raw audio and enforces the owned scope.
pub fn verify(
    input: &Path,
    expected: &Receipt,
    key_file: Option<&Path>,
    database: Option<&Path>,
) -> Result<()> {
    ensure!(
        expected.schema == "mixtape.dj-audio-unpack.v1" && expected.input_path == input,
        "DJ receipt identity mismatch"
    );
    let mut source = open_lease(input, u64::MAX)?;
    let source_sha = hash_file(&mut source)?;
    let key_data = key_file.map(|p| read_lease(p, 32768)).transpose()?;
    let key = key_data
        .as_ref()
        .map(|(_, bytes)| std::str::from_utf8(bytes).map_err(|_| anyhow!("key file must be UTF-8")))
        .transpose()?;
    let database_lease = database
        .map(|p| open_lease(p, 128 * 1024 * 1024))
        .transpose()?;
    let keys = database
        .map(|p| {
            dj_audio_bridge::load_kugou_keys_in(
                p,
                expected
                    .audio_path
                    .parent()
                    .ok_or_else(|| anyhow!("raw audio parent missing"))?,
            )
            .map_err(|e| anyhow!(e))
        })
        .transpose()?
        .unwrap_or_default();
    let _database_lease = database_lease;
    let name = format!(
        "audio.{}",
        kind(input)?.ok_or_else(|| anyhow!("unsupported DJ container"))?
    );
    let mut replay = Replay {
        hash: Sha256::new(),
        bytes: 0,
    };
    // Explicit key material wins; when neither an ekey nor a database was supplied,
    // the bridge wrapper auto-discovers the local Kugou key database for KGM v5 /
    // KGG / KGMA / VPR-v5 inputs (whitelist directories, non-recursive, content
    // validated). Discovery facts carry paths and counts, never key values.
    let decoded = dj_audio_bridge::key_discovery::decrypt_stream_with_discovery(
        &mut source,
        &mut replay,
        &name,
        input,
        key,
        &keys,
        || cancel::checkpoint().is_err(),
    )
    .map_err(|e| {
        if e == "CANCELLED" {
            anyhow!(cancel::Cancelled)
        } else {
            anyhow!(e)
        }
    })?
    .0;
    let audio_sha = format!("{:x}", replay.hash.finalize());
    ensure!(
        expected.input_sha256 == source_sha
            && expected.audio_sha256 == audio_sha
            && expected.audio_bytes == replay.bytes
            && expected.format == decoded.extension
            && decoded.audio_bytes == replay.bytes,
        "DJ decrypted receipt replay mismatch"
    );
    ensure!(
        fs::metadata(&expected.audio_path)?.len() == expected.audio_bytes
            && guard::sha256(&expected.audio_path)? == audio_sha,
        "DJ raw audio changed"
    );
    Ok(())
}
impl Drop for EmptyOutput {
    fn drop(&mut self) {
        // Nonrecursive: a failed commit never removes any completed/user file.
        if guard::no_links(&self.0).is_ok() {
            let _ = fs::remove_dir(&self.0);
        }
    }
}
pub fn unpack(
    input: &Path,
    out: &Path,
    key_file: Option<&Path>,
    database: Option<&Path>,
) -> Result<Receipt> {
    cancel::checkpoint()?;
    let input = absolute(input)?;
    guard::no_links(out)?;
    ensure!(!out.exists(), "output must be a new absolute directory");
    let parent = absolute(
        out.parent()
            .ok_or_else(|| anyhow!("output parent missing"))?,
    )?;
    let out = parent.join(
        out.file_name()
            .ok_or_else(|| anyhow!("output name missing"))?,
    );
    let kind = kind(&input)?.ok_or_else(|| anyhow!("unsupported DJ container"))?;
    let name = format!("audio.{kind}");
    let mut source_lease = open_lease(&input, u64::MAX)?;
    let source_size = source_lease.metadata()?.len();
    let key_data = key_file.map(|p| read_lease(p, 32768)).transpose()?;
    let key = key_data
        .as_ref()
        .map(|(_, b)| std::str::from_utf8(b).map_err(|_| anyhow!("key file must be UTF-8")))
        .transpose()?;
    let database_lease = database
        .map(|p| open_lease(p, 128 * 1024 * 1024))
        .transpose()?;
    let keys = database
        .map(|p| dj_audio_bridge::load_kugou_keys_in(p, &parent).map_err(|e| anyhow!(e)))
        .transpose()?
        .unwrap_or_default();
    // The outer database lease remains alive through decryption/publication.
    let _database_lease = database_lease;
    cancel::checkpoint()?;
    let mut staged = tempfile::NamedTempFile::new_in(&parent)?;
    let input_sha256 = hash_file(&mut source_lease)?;
    let mut writer = HashingWriter {
        file: staged.as_file_mut(),
        hash: Sha256::new(),
    };
    // Explicit key material wins; when neither an ekey nor a database was supplied,
    // the bridge wrapper auto-discovers the local Kugou key database for KGM v5 /
    // KGG / KGMA / VPR-v5 inputs (whitelist directories, non-recursive, content
    // validated). Discovery facts carry paths and counts, never key values.
    let decoded = dj_audio_bridge::key_discovery::decrypt_stream_with_discovery(
        &mut source_lease,
        &mut writer,
        &name,
        &input,
        key,
        &keys,
        || cancel::checkpoint().is_err(),
    )
    .map_err(|e| {
        if e == "CANCELLED" {
            anyhow!(cancel::Cancelled)
        } else {
            anyhow!(e)
        }
    })?
    .0;
    let audio_sha256 = format!("{:x}", writer.hash.finalize());
    staged.as_file().sync_all()?;
    ensure!(
        staged.as_file().metadata()?.len() == decoded.audio_bytes
            && hash_file(staged.as_file_mut())? == audio_sha256,
        "staged audio readback mismatch"
    );
    ensure!(
        source_lease.metadata()?.len() == source_size,
        "source changed while reading"
    );
    #[cfg(not(windows))]
    ensure!(
        hash_file(&mut source_lease)? == input_sha256,
        "source changed while reading"
    );
    cancel::checkpoint()?;
    fs::create_dir(&out)?;
    let _empty = EmptyOutput(out.clone());
    let audio_path = out.join(format!("audio.{}", decoded.extension));
    staged
        .persist_noclobber(&audio_path)
        .map_err(|_| anyhow!("audio commit failed; existing files preserved"))?;
    Ok(Receipt {
        schema: "mixtape.dj-audio-unpack.v1".into(),
        input_path: input,
        input_sha256,
        audio_path,
        audio_sha256,
        audio_bytes: decoded.audio_bytes,
        format: decoded.extension,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancelled_job_creates_no_directory() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("cancel");
        fs::write(&marker, []).unwrap();
        let _scope = cancel::Scope::new(Some(marker));
        let out = root.path().join("absent");
        assert!(unpack(&root.path().join("missing.qmc0"), &out, None, None)
            .unwrap_err()
            .is::<cancel::Cancelled>());
        assert!(!out.exists());
    }
    #[test]
    fn malformed_container_and_existing_destination_preserve_source_and_files() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("坏 曲 &.qmc0");
        fs::write(&source, b"wrong header").unwrap();
        let out = root.path().join("new");
        assert!(unpack(&source, &out, None, None).is_err());
        assert!(!out.exists());
        fs::create_dir(&out).unwrap();
        fs::write(out.join("keep"), b"user").unwrap();
        assert!(unpack(&source, &out, None, None).is_err());
        assert_eq!(fs::read(&source).unwrap(), b"wrong header");
        assert_eq!(fs::read(out.join("keep")).unwrap(), b"user");
    }
    #[test]
    fn qmc_fixture_preserves_exact_audio_bytes() {
        let root = tempfile::tempdir().unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../third_party/dj-audio-bridge/fixtures/synthetic-qmc");
        let source = root.path().join("原图 Été.qmc0");
        let raw = fs::read(fixtures.join("qmc0_static_raw.bin")).unwrap();
        fs::write(&source, &raw).unwrap();
        let receipt = unpack(&source, &root.path().join("output"), None, None).unwrap();
        let expected = fs::read(fixtures.join("qmc0_static_target.bin")).unwrap();
        assert_eq!(fs::read(receipt.audio_path).unwrap(), expected);
        assert_eq!(receipt.audio_sha256, digest(&expected));
        assert_eq!(fs::read(&source).unwrap(), raw);
    }
    #[test]
    fn receipt_replay_rejects_changed_raw_audio_schema_and_source() {
        let root = tempfile::tempdir().unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../third_party/dj-audio-bridge/fixtures/synthetic-qmc/qmc0_static_raw.bin");
        let input = root.path().join("same.qmc0");
        fs::copy(fixture, &input).unwrap();
        let mut r = unpack(&input, &root.path().join("output"), None, None).unwrap();
        verify(&input, &r, None, None).unwrap();
        r.schema = "unknown".into();
        assert!(verify(&input, &r, None, None).is_err());
        r.schema = "mixtape.dj-audio-unpack.v1".into();
        let bytes = fs::read(&r.audio_path).unwrap();
        fs::write(&r.audio_path, b"changed").unwrap();
        assert!(verify(&input, &r, None, None).is_err());
        fs::write(&r.audio_path, bytes).unwrap();
        fs::write(&input, b"changed-source").unwrap();
        assert!(verify(&input, &r, None, None).is_err());
    }
    #[test]
    fn stable_wrapper_headers_are_detected_without_trusting_filename() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("renamed.bin");
        fs::write(&input, b"yeelion-kuwo-tme\0rest").unwrap();
        assert_eq!(kind(&input).unwrap().as_deref(), Some("kwm"));
        fs::write(&input, b"opaque ordinary file").unwrap();
        assert!(kind(&input).unwrap().is_none());
    }
    #[test]
    fn kugou_v5_without_local_keys_reports_chinese_guidance() {
        // Minimal KGM v5 wrapper: valid magic/offset/version/hash, undecodable audio.
        // With no client installed the decode must fail with Chinese guidance, not
        // with an English code, and the discovery layer must not invent keys.
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("需要密钥的歌.kgg");
        let mut file = vec![0u8; 192];
        file[..16].copy_from_slice(&[
            0x7c, 0xd5, 0x32, 0xeb, 0x86, 0x02, 0x7f, 0x4b, 0xa8, 0xaf, 0xa6, 0x8e, 0x0f, 0xff, 0x99,
            0x14,
        ]);
        file[0x10..0x14].copy_from_slice(&128u32.to_le_bytes());
        file[0x14..0x18].copy_from_slice(&5u32.to_le_bytes());
        let song = b"d3-unmatched-song-id";
        file[0x44..0x48].copy_from_slice(&(song.len() as u32).to_le_bytes());
        file[0x48..0x48 + song.len()].copy_from_slice(song);
        fs::write(&input, &file).unwrap();
        let error = unpack(&input, &root.path().join("out"), None, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("NEEDS_KUGOU_KEY"), "{error}");
        assert!(
            error.contains("酷狗") && (error.contains("未在本机找到") || error.contains("已找到酷狗密钥库")),
            "{error}"
        );
        assert!(!root.path().join("out").exists());
    }
    #[test]
    fn pre_cancelled_unpack_does_not_publish_or_change_source() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("keep.qmc0");
        fs::write(&input, b"user-source").unwrap();
        let marker = root.path().join("cancel");
        fs::write(&marker, b"stop").unwrap();
        let _scope = cancel::Scope::new(Some(marker));
        let output = root.path().join("new");
        assert!(unpack(&input, &output, None, None).is_err());
        assert!(!output.exists());
        assert_eq!(fs::read(input).unwrap(), b"user-source");
    }
}
