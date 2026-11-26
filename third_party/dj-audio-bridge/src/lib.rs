mod container;
mod kgg_database;
pub mod key_discovery;
mod legacy_kgm;
pub mod messages;
mod ncm;
mod sniff;
#[cfg(test)]
mod synthetic;
// The shared static OpenSSL build references these Windows service helpers.
// Link the system library for standalone decoder tests as well as GUI hosts.
#[cfg(windows)]
#[link(name = "user32")]
extern "system" {}

#[cfg(windows)]
#[link(name = "crypt32")]
extern "system" {}
#[path = "../vendor/qmc1.rs"]
mod qmc1;
#[path = "../vendor/qmc2.rs"]
mod qmc2;
#[cfg(feature = "signal")]
pub mod quality_signal;
#[cfg(feature = "quality")]
pub mod quality;

use std::collections::HashMap;
use std::path::Path;

#[derive(Debug)]
pub struct DecodedAudio {
    pub bytes: Vec<u8>,
    pub extension: String,
}

#[derive(Debug)]
pub struct DecodedStream {
    pub extension: String,
    pub audio_bytes: u64,
}

/// Streams exact decoded bytes (including tags/artwork) in 64 KiB blocks.
/// The caller owns staging/cleanup: an IO error or cancellation can leave partial output.
pub fn decrypt_stream<R: std::io::Read + std::io::Seek, W: std::io::Write>(
    source: &mut R, output: &mut W, filename: &str, ekey: Option<&str>,
    keys: &HashMap<String, String>, cancelled: impl FnMut() -> bool,
) -> Result<DecodedStream, String> {
    container::decrypt_stream(source, output, filename, ekey, keys, cancelled)
}

pub fn decrypt(data: &[u8], filename: &str, ekey: Option<&str>) -> Result<DecodedAudio, String> {
    decrypt_with_keys(data, filename, ekey, &HashMap::new())
}

pub fn decrypt_with_keys(
    data: &[u8],
    filename: &str,
    ekey: Option<&str>,
    keys: &HashMap<String, String>,
) -> Result<DecodedAudio, String> {
    container::decrypt(data, filename, ekey, keys)
}

/// Only an explicitly supplied copy is read. No client location or credential discovery.
pub fn load_kugou_keys(path: &Path) -> Result<HashMap<String, String>, String> {
    load_kugou_keys_in(path, &std::env::temp_dir())
}
/// Product callers supply their owned data directory for temporary plaintext.
pub fn load_kugou_keys_in(path: &Path, temporary_directory: &Path) -> Result<HashMap<String, String>, String> {
    if std::fs::metadata(path)
        .map_err(|_| "KEY_DATABASE_UNREADABLE")?
        .len()
        > 128 * 1024 * 1024
    {
        return Err("KEY_DATABASE_TOO_LARGE".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let file = options.open(path).map_err(|_| "KEY_DATABASE_UNREADABLE")?;
    use std::io::Read;
    let mut raw = Vec::new();
    file.take(128 * 1024 * 1024 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "KEY_DATABASE_UNREADABLE")?;
    if raw.len() > 128 * 1024 * 1024 {
        return Err("KEY_DATABASE_TOO_LARGE".into());
    }
    let plain = kgg_database::decrypt_database(&raw);
    if !plain.starts_with(b"SQLite format 3\0") {
        return Err("INVALID_KEY_DATABASE".into());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(temporary_directory).map_err(|_| "KEY_DATABASE_TEMP_FAILED")?;
    use std::io::Write;
    tmp.write_all(&plain)
        .map_err(|_| "KEY_DATABASE_TEMP_FAILED")?;
    let conn = rusqlite::Connection::open_with_flags(
        tmp.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|_| "INVALID_KEY_DATABASE")?;
    let mut statement = conn.prepare("SELECT EncryptionKeyId, EncryptionKey FROM ShareFileItems WHERE EncryptionKey IS NOT NULL AND EncryptionKey != ''")
        .map_err(|_| "KEY_DATABASE_SCHEMA_UNSUPPORTED")?;
    let rows = statement
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|_| "KEY_DATABASE_QUERY_FAILED")?;
    let mut result = HashMap::new();
    for row in rows {
        let (id, key) = row.map_err(|_| "KEY_DATABASE_ROW_INVALID")?;
        if id.len() <= 256 && key.len() <= 32768 && !key.is_empty() {
            result.insert(id, key);
        }
    }
    Ok(result)
}

pub fn is_encrypted_extension(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().trim_start_matches('.'),
        "ncm"
            | "kgg"
            | "kgm"
            | "kgma"
            | "vpr"
            | "kwm"
            | "qmc0"
            | "qmc2"
            | "qmc3"
            | "qmc4"
            | "qmc6"
            | "qmc8"
            | "qmcflac"
            | "qmcogg"
            | "tkm"
            | "mflac"
            | "mflac0"
            | "mflac1"
            | "mflac2"
            | "mflach"
            | "mgg"
            | "mgg0"
            | "mgg1"
            | "mgg2"
            | "mggl"
            | "mmp4"
            | "bkcmp3"
            | "bkcm4a"
            | "bkcflac"
            | "bkcwav"
            | "bkcape"
            | "bkcogg"
            | "bkcwma"
    )
}
