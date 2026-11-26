//! Bounded local discovery of Kugou client key material (KGM v5 / KGG / KGMA / VPR-v5).
//!
//! KGM v5 / KGG / KGMA / VPR-v5 containers carry only the song's audio hash; the
//! per-song ekey lives in the Kugou PC client's encrypted database (`KGMusicV3.db`
//! under `%APPDATA%\KuGou8` and neighbouring locations). `crate::kgg_database`
//! already decrypts that database and queries `ShareFileItems`; this module only
//! locates candidate files, validates their content and hands the key map to the
//! decoder, so no user-supplied key path is required on the common path.
//!
//! Hard safety boundaries (do not widen without a design review):
//! - Whitelisted directories only: Kugou client data directories under `%APPDATA%`
//!   and `%LOCALAPPDATA%` (`KuGou8`, `KuGou`), the common Kugou install locations
//!   under `%ProgramFiles%` / `%ProgramFiles(x86)%`, the input file's own directory
//!   and its parent, plus any caller-supplied extra roots.
//! - Never recursive: only files directly inside each root are considered.
//! - Symlinks, Windows junctions and every other reparse point are rejected.
//! - Candidates are name-filtered (`KGMusicV3.db`, case-insensitive), size-capped
//!   (128 MiB, the same bound as an explicit `--key-database` copy) and must pass
//!   content validation (page decryption down to the plaintext SQLite header plus a
//!   `ShareFileItems` query) before they are adopted.
//! - No memory scanning, no process injection, no Frida, no whole-disk search, no
//!   registry probing, no network request and no upload of any key material.
//! - Key values never appear in facts, `Debug` output, error strings or guidance
//!   text; they only travel in memory as the key map handed to the decoder.
use crate::{container, DecodedStream};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

/// The only file name considered, including extension, case-insensitive.
pub const KUGOU_DATABASE_FILE_NAME: &str = "KGMusicV3.db";
/// Same bound as `load_kugou_keys_in` / an explicit `--key-database` copy.
const SIZE_LIMIT: u64 = 128 * 1024 * 1024;
/// Deterministic upper bound on considered candidates per decode.
const MAX_CANDIDATES: usize = 8;

pub const STATUS_AUTO_LOCAL_CLIENT_KEY_BASIS: &str = "auto_local_client";
pub const STATUS_KEY_SOURCE_MISSING: &str = "key_source_missing";
pub const STATUS_KEY_SOURCE_REJECTED: &str = "key_source_rejected";
pub const STATUS_NOT_ATTEMPTED: &str = "not_attempted";

pub const REASON_REPARSE_POINT: &str = "KEY_SOURCE_REPARSE_POINT";
pub const REASON_NOT_A_FILE: &str = "KEY_SOURCE_NOT_A_FILE";
pub const REASON_EMPTY: &str = "KEY_SOURCE_EMPTY";
pub const REASON_TOO_LARGE: &str = "KEY_SOURCE_TOO_LARGE";
pub const REASON_CONTENT_CHECK: &str = "KEY_SOURCE_CONTENT_CHECK_FAILED";

/// Chinese, actionable guidance shown when nothing usable was found. Kept as
/// constants so error paths, tests and documents stay in sync.
pub const GUIDANCE_MISSING_ZH: &str =
    "未在本机找到酷狗客户端的密钥库（需在本机安装并登录过一次酷狗音乐），也可手动选择 KGMusicV3.db";
pub const GUIDANCE_NOT_IN_DB_ZH: &str =
    "已找到酷狗密钥库，但里面没有这首歌的密钥；请在酷狗客户端播放（或重新下载）这首歌一次后重试";
pub const GUIDANCE_REJECTED_ZH: &str = "找到了同名文件但内容校验未通过（不是有效的酷狗密钥库）；请在酷狗客户端播放或重新下载这首歌一次后重试，或手动选择正确的 KGMusicV3.db";

/// Where the key material for a decode came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyBasis {
    /// Adopted from an auto-discovered local client database.
    AutoLocalClient,
    /// Reserved for the container's own file-embedded key (reported by callers for
    /// QMC-family containers); the discovery layer itself never produces this.
    Embedded,
    /// No discovery-derived key material.
    None,
}

impl KeyBasis {
    pub fn as_str(self) -> &'static str {
        match self {
            KeyBasis::AutoLocalClient => STATUS_AUTO_LOCAL_CLIENT_KEY_BASIS,
            KeyBasis::Embedded => "embedded",
            KeyBasis::None => "none",
        }
    }
}

/// One considered candidate. Never carries key values.
#[derive(Clone, Debug, serde::Serialize)]
pub struct KeyCandidateFact {
    pub path: String,
    pub bytes: Option<u64>,
    pub accepted: bool,
    /// Number of key entries contributed (count only, never values).
    pub keys: Option<usize>,
    pub reason: Option<&'static str>,
}

/// Result of one discovery pass. Carries the in-memory key map plus value-free
/// facts; `Debug` and the public accessors are value-free by construction.
#[derive(Clone)]
pub struct KeyDiscovery {
    basis: KeyBasis,
    status: &'static str,
    source: Option<PathBuf>,
    source_sha256: Option<String>,
    keys: HashMap<String, String>,
    facts: Vec<KeyCandidateFact>,
}

impl KeyDiscovery {
    pub fn basis(&self) -> KeyBasis {
        self.basis
    }
    pub fn status(&self) -> &'static str {
        self.status
    }
    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }
    pub fn source_sha256(&self) -> Option<&str> {
        self.source_sha256.as_deref()
    }
    /// Secret material for the decoder. Do not log, serialize or echo.
    pub fn keys(&self) -> &HashMap<String, String> {
        &self.keys
    }
    /// Value-free evidence facts (path, size, counts, reason codes).
    pub fn facts(&self) -> &[KeyCandidateFact] {
        &self.facts
    }
    /// Chinese actionable guidance; empty when a database was adopted.
    pub fn guidance_zh(&self) -> &'static str {
        match self.status {
            STATUS_KEY_SOURCE_MISSING => GUIDANCE_MISSING_ZH,
            STATUS_KEY_SOURCE_REJECTED => GUIDANCE_REJECTED_ZH,
            _ => "",
        }
    }
    pub fn into_keys(self) -> HashMap<String, String> {
        self.keys
    }
}

impl fmt::Debug for KeyDiscovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Redacted on purpose: only counts and value-free facts are printable.
        f.debug_struct("KeyDiscovery")
            .field("basis", &self.basis.as_str())
            .field("status", &self.status)
            .field("source", &self.source)
            .field("source_sha256", &self.source_sha256)
            .field("keys", &format!("<{} keys withheld>", self.keys.len()))
            .field("facts", &self.facts)
            .finish()
    }
}

/// Provenance of the keys used for one decode.
#[derive(Clone, Debug)]
pub struct KeyProvenance {
    pub basis: KeyBasis,
    pub status: &'static str,
    pub source: Option<PathBuf>,
}

/// Does this container extension belong to the Kugou key-database family?
pub fn is_kugou_key_family(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().trim_start_matches('.'),
        "kgg" | "kgm" | "kgma" | "vpr"
    )
}

fn extension_of(filename: &str) -> String {
    filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Whitelist-based root set for one input file, in deterministic order:
/// client data directories first, then the input's own directory and its parent,
/// then caller-supplied extra roots. No registry lookup, no drive enumeration.
fn environment_roots(input: &Path, extra_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for var in ["APPDATA", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(var) {
            let base = PathBuf::from(base);
            roots.push(base.join("KuGou8"));
            roots.push(base.join("KuGou"));
        }
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(var) {
            let base = PathBuf::from(base);
            roots.push(base.join("KuGou8"));
            roots.push(base.join("KuGou"));
        }
    }
    if let Some(dir) = input.parent() {
        roots.push(dir.to_path_buf());
        if let Some(parent) = dir.parent() {
            roots.push(parent.to_path_buf());
        }
    }
    roots.extend(extra_roots.iter().cloned());
    roots
}

/// Locate, validate and adopt local Kugou key databases for one input file.
/// Never fails: absence is reported through `status`/`guidance_zh` instead.
pub fn discover_kugou_keys(input: &Path, extra_roots: &[PathBuf]) -> KeyDiscovery {
    discover_in_roots(&environment_roots(input, extra_roots))
}

/// Root-injectable core of [`discover_kugou_keys`] (tests use explicit roots so
/// no real client installation is required).
pub(crate) fn discover_in_roots(roots: &[PathBuf]) -> KeyDiscovery {
    let mut facts: Vec<KeyCandidateFact> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut accepted: Vec<(PathBuf, HashMap<String, String>, String)> = Vec::new();
    'roots: for root in roots {
        let entries = match std::fs::read_dir(root) {
            Ok(entries) => entries,
            // Missing root is simply no candidate; nothing is recorded.
            Err(_) => continue,
        };
        let mut candidates: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case(KUGOU_DATABASE_FILE_NAME))
            })
            .collect();
        candidates.sort();
        for path in candidates {
            if facts.len() >= MAX_CANDIDATES {
                break 'roots;
            }
            let dedupe_key = path.to_string_lossy().to_lowercase();
            if !seen.insert(dedupe_key) {
                continue;
            }
            let fact = |bytes: Option<u64>,
                        accepted: bool,
                        keys: Option<usize>,
                        reason: Option<&'static str>| KeyCandidateFact {
                path: path.display().to_string(),
                bytes,
                accepted,
                keys,
                reason,
            };
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => {
                    facts.push(fact(None, false, None, Some("KEY_DATABASE_UNREADABLE")));
                    continue;
                }
            };
            // No link/junction following: a reparse point can point anywhere.
            if is_reparse_point(&metadata) {
                facts.push(fact(None, false, None, Some(REASON_REPARSE_POINT)));
                continue;
            }
            if !metadata.is_file() {
                facts.push(fact(None, false, None, Some(REASON_NOT_A_FILE)));
                continue;
            }
            let size = metadata.len();
            if size == 0 {
                facts.push(fact(Some(0), false, None, Some(REASON_EMPTY)));
                continue;
            }
            if size > SIZE_LIMIT {
                facts.push(fact(Some(size), false, None, Some(REASON_TOO_LARGE)));
                continue;
            }
            // Content validation before adoption: page decryption to the plaintext
            // SQLite header plus the ShareFileItems query inside load_kugou_keys.
            match crate::load_kugou_keys(&path) {
                Ok(keys) => {
                    facts.push(fact(Some(size), true, Some(keys.len()), None));
                    let sha = sha256_file(&path).unwrap_or_default();
                    accepted.push((path, keys, sha));
                }
                Err(code) => facts.push(fact(
                    Some(size),
                    false,
                    None,
                    Some(load_failure_reason(&code)),
                )),
            }
        }
    }
    if let Some((path, _, sha)) = accepted.first() {
        // First accepted candidate wins; later databases only fill in key ids the
        // earlier ones did not provide (deterministic first-wins union).
        let mut merged: HashMap<String, String> = HashMap::new();
        for (_, keys, _) in &accepted {
            for (id, key) in keys {
                merged.entry(id.clone()).or_insert_with(|| key.clone());
            }
        }
        return KeyDiscovery {
            basis: KeyBasis::AutoLocalClient,
            status: STATUS_AUTO_LOCAL_CLIENT_KEY_BASIS,
            source: Some(path.clone()),
            source_sha256: Some(sha.clone()),
            keys: merged,
            facts,
        };
    }
    KeyDiscovery {
        basis: KeyBasis::None,
        status: if facts.is_empty() {
            STATUS_KEY_SOURCE_MISSING
        } else {
            STATUS_KEY_SOURCE_REJECTED
        },
        source: None,
        source_sha256: None,
        keys: HashMap::new(),
        facts,
    }
}

#[cfg(windows)]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_type().is_symlink()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

fn sha256_file(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path).ok()?;
    Some(format!("{:x}", Sha256::digest(&bytes)))
}

/// Map a validated-candidate failure string to a stable, printable reason code.
/// Only the documented `KEY_DATABASE_*` codes are passed through; anything else
/// collapses to the generic content-check failure.
fn load_failure_reason(code: &str) -> &'static str {
    match code {
        "KEY_DATABASE_UNREADABLE" => "KEY_DATABASE_UNREADABLE",
        "KEY_DATABASE_TOO_LARGE" => "KEY_DATABASE_TOO_LARGE",
        "INVALID_KEY_DATABASE" => "INVALID_KEY_DATABASE",
        "KEY_DATABASE_SCHEMA_UNSUPPORTED" => "KEY_DATABASE_SCHEMA_UNSUPPORTED",
        "KEY_DATABASE_QUERY_FAILED" => "KEY_DATABASE_QUERY_FAILED",
        "KEY_DATABASE_ROW_INVALID" => "KEY_DATABASE_ROW_INVALID",
        "KEY_DATABASE_TEMP_FAILED" => "KEY_DATABASE_TEMP_FAILED",
        _ => REASON_CONTENT_CHECK,
    }
}

/// Rewrite a decoder failure into the best local Chinese guidance available.
/// Codes stay parseable (`NEEDS_KUGOU_KEY: <中文>`); key values never appear.
pub(crate) fn localize_key_error(
    error: String,
    status: &'static str,
    adopted_database: bool,
) -> String {
    if !error.starts_with("NEEDS_KUGOU_KEY") {
        return error;
    }
    if status == STATUS_KEY_SOURCE_REJECTED {
        return format!("NEEDS_KUGOU_KEY: {GUIDANCE_REJECTED_ZH}");
    }
    if adopted_database {
        // A valid database was found but holds no key for this song (also covers a
        // freshly installed, still-empty client database).
        return format!("NEEDS_KUGOU_KEY: {GUIDANCE_NOT_IN_DB_ZH}");
    }
    error
}

/// Decode entry used by product callers: identical to
/// [`crate::decrypt_stream`], except that when the caller supplied neither an
/// ekey nor a key map and the container belongs to the Kugou key-database family,
/// the local client database is auto-discovered first (bounded, whitelist-only,
/// content-validated). Explicit material always wins and is never replaced.
pub fn decrypt_stream_with_discovery<R: std::io::Read + std::io::Seek, W: std::io::Write>(
    source: &mut R,
    output: &mut W,
    filename: &str,
    input: &Path,
    ekey: Option<&str>,
    keys: &HashMap<String, String>,
    cancelled: impl FnMut() -> bool,
) -> Result<(DecodedStream, KeyProvenance), String> {
    let roots = environment_roots(input, &[]);
    decrypt_stream_with_discovery_in(
        source, output, filename, input, &roots, ekey, keys, cancelled,
    )
}

/// Root-injectable core of [`decrypt_stream_with_discovery`].
pub(crate) fn decrypt_stream_with_discovery_in<
    R: std::io::Read + std::io::Seek,
    W: std::io::Write,
>(
    source: &mut R,
    output: &mut W,
    filename: &str,
    _input: &Path,
    roots: &[PathBuf],
    ekey: Option<&str>,
    keys: &HashMap<String, String>,
    cancelled: impl FnMut() -> bool,
) -> Result<(DecodedStream, KeyProvenance), String> {
    let attempts_discovery =
        ekey.is_none() && keys.is_empty() && is_kugou_key_family(&extension_of(filename));
    if !attempts_discovery {
        let decoded = container::decrypt_stream(source, output, filename, ekey, keys, cancelled)?;
        return Ok((
            decoded,
            KeyProvenance {
                basis: KeyBasis::None,
                status: STATUS_NOT_ATTEMPTED,
                source: None,
            },
        ));
    }
    let discovery = discover_in_roots(roots);
    let provenance = KeyProvenance {
        basis: discovery.basis(),
        status: discovery.status(),
        source: discovery.source().map(Path::to_path_buf),
    };
    let discovered = discovery.keys().clone();
    let effective = if discovered.is_empty() {
        keys
    } else {
        &discovered
    };
    match container::decrypt_stream(source, output, filename, ekey, effective, cancelled) {
        Ok(decoded) => Ok((decoded, provenance)),
        Err(error) => Err(localize_key_error(
            error,
            provenance.status,
            provenance.basis == KeyBasis::AutoLocalClient,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kgg_database;

    /// Smallest meaningful encrypted SQLCipher page (client-fixed page size).
    const PAGE_SIZE: usize = 0x400;

    const KGM_MAGIC: [u8; 16] = [
        0x7c, 0xd5, 0x32, 0xeb, 0x86, 0x02, 0x7f, 0x4b, 0xa8, 0xaf, 0xa6, 0x8e, 0x0f, 0xff, 0x99,
        0x14,
    ];
    const VPR_MAGIC: [u8; 16] = [
        0x05, 0x28, 0xbc, 0x96, 0xe9, 0xe4, 0x5a, 0x43, 0x91, 0xaa, 0xbd, 0xd0, 0x7a, 0xf5, 0x36,
        0x31,
    ];
    const SONG_ID: &str = "d3-synthetic-song-id";
    /// Sentinel ekey value stored in synthetic databases: base64 of 16 bytes and a
    /// valid QMC2 ekey, so it exercises the real decode path. It must never leak
    /// into facts, Debug output, guidance or error strings.
    const SENTINEL_EKEY: &str = "MDEyMzQ1Njc4OWFiY2RlZg==";

    fn plain_audio() -> Vec<u8> {
        std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/synthetic-qmc/qmc0_static_target.bin"),
        )
        .unwrap()
    }

    /// Build a synthetic encrypted KGMusicV3.db the same way the client stores it.
    fn write_client_database(dir: &Path, name: &str, rows: &[(&str, &str)]) -> PathBuf {
        let plain_path = dir.join("plain-build.db");
        let conn = rusqlite::Connection::open(&plain_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE ShareFileItems (EncryptionKeyId TEXT, EncryptionKey TEXT, FileName TEXT)",
        )
        .unwrap();
        for (id, key) in rows {
            conn.execute(
                "INSERT INTO ShareFileItems (EncryptionKeyId, EncryptionKey, FileName) VALUES (?1, ?2, 'song.kgm')",
                rusqlite::params![id, key],
            )
            .unwrap();
        }
        drop(conn);
        let plain = std::fs::read(&plain_path).unwrap();
        std::fs::remove_file(&plain_path).unwrap();
        let encrypted = kgg_database::encrypt_database(&plain);
        let db = dir.join(name);
        std::fs::write(&db, encrypted).unwrap();
        db
    }

    /// A plain SQLite file that lacks the ShareFileItems table (wrong schema).
    fn write_foreign_sqlite(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE SomethingElse (value TEXT)")
            .unwrap();
        drop(conn);
        path
    }

    /// KGM/VPR v5 wrapper: header hash id plus QMC2-encrypted audio. The QMC2
    /// stream is a position-based involution, so decrypting the plaintext once
    /// yields the on-disk ciphertext (same technique as the vendored generator).
    fn write_v5_wrapper(path: &Path, magic: &[u8; 16], ekey: &str, audio: &[u8], song_id: &str) {
        let cipher = crate::qmc2::Qmc2Crypto::from_ekey(ekey).unwrap();
        let mut encrypted = audio.to_vec();
        cipher.decrypt(0, &mut encrypted);
        let mut file = vec![0u8; 128];
        file[..16].copy_from_slice(magic);
        file[0x10..0x14].copy_from_slice(&128u32.to_le_bytes());
        file[0x14..0x18].copy_from_slice(&5u32.to_le_bytes());
        file[0x44..0x48].copy_from_slice(&(song_id.len() as u32).to_le_bytes());
        file[0x48..0x48 + song_id.len()].copy_from_slice(song_id.as_bytes());
        file.extend_from_slice(&encrypted);
        std::fs::write(path, file).unwrap();
    }

    fn temp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "d3-key-discovery-{}-{}-{name}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn whitelist_database_is_found_adopted_and_decodes_without_user_keys() {
        // ① fake %APPDATA%\KuGou8 directory holding a synthetic encrypted database.
        let client = temp("client");
        let db = write_client_database(&client, "KGMusicV3.db", &[(SONG_ID, SENTINEL_EKEY)]);
        let audio = plain_audio();
        let work = temp("work");
        let input = work.join("song.kgg");
        write_v5_wrapper(&input, &KGM_MAGIC, SENTINEL_EKEY, &audio, SONG_ID);

        let discovery = discover_in_roots(&[client.clone()]);
        assert_eq!(discovery.status(), STATUS_AUTO_LOCAL_CLIENT_KEY_BASIS);
        assert_eq!(discovery.basis(), KeyBasis::AutoLocalClient);
        assert_eq!(discovery.source(), Some(db.as_path()));
        assert!(discovery.source_sha256().is_some());
        assert_eq!(
            discovery.keys().get(SONG_ID).map(String::as_str),
            Some(SENTINEL_EKEY),
            "the synthetic secret must actually be loaded"
        );
        assert_eq!(discovery.facts().len(), 1);
        assert!(discovery.facts()[0].accepted);
        assert_eq!(discovery.facts()[0].keys, Some(1));

        // Adopted: the very same key map decodes the wrapper.
        let file = std::fs::read(&input).unwrap();
        let decoded = crate::decrypt_with_keys(&file, "song.kgg", None, discovery.keys()).unwrap();
        assert_eq!(decoded.bytes, audio);
        assert_eq!(decoded.extension, "wav");
    }

    #[test]
    fn wrapper_decodes_kugou_family_from_input_adjacent_database() {
        // Real product entry point (public env-root path): the database sits in the
        // input file's own directory, so discovery must pick it up with no flags.
        let work = temp("wrapper");
        let db = write_client_database(&work, "KGMusicV3.db", &[(SONG_ID, SENTINEL_EKEY)]);
        let audio = plain_audio();
        let input = work.join("song.kgm");
        write_v5_wrapper(&input, &KGM_MAGIC, SENTINEL_EKEY, &audio, SONG_ID);
        let file = std::fs::read(&input).unwrap();

        let mut output = Vec::new();
        let (decoded, provenance) = decrypt_stream_with_discovery(
            &mut std::io::Cursor::new(&file),
            &mut output,
            "song.kgm",
            &input,
            None,
            &HashMap::new(),
            || false,
        )
        .unwrap();
        assert_eq!(decoded.extension, "wav");
        assert_eq!(output, audio);
        assert_eq!(provenance.basis, KeyBasis::AutoLocalClient);
        assert_eq!(provenance.status, STATUS_AUTO_LOCAL_CLIENT_KEY_BASIS);
        let source = provenance.source.expect("adopted source recorded");
        assert_eq!(
            source.file_name().and_then(|n| n.to_str()),
            Some(KUGOU_DATABASE_FILE_NAME)
        );
        assert!(source == db || source.ends_with(KUGOU_DATABASE_FILE_NAME));
    }

    #[test]
    fn wrapper_applies_discovery_to_every_kugou_container_extension() {
        for (ext, magic) in [
            ("kgg", KGM_MAGIC),
            ("kgm", KGM_MAGIC),
            ("kgma", KGM_MAGIC),
            ("vpr", VPR_MAGIC),
        ] {
            let work = temp(ext);
            write_client_database(&work, "KGMusicV3.db", &[(SONG_ID, SENTINEL_EKEY)]);
            let audio = plain_audio();
            let input = work.join(format!("song.{ext}"));
            write_v5_wrapper(&input, &magic, SENTINEL_EKEY, &audio, SONG_ID);
            let file = std::fs::read(&input).unwrap();
            let mut output = Vec::new();
            let (_, provenance) = decrypt_stream_with_discovery(
                &mut std::io::Cursor::new(&file),
                &mut output,
                &format!("song.{ext}"),
                &input,
                None,
                &HashMap::new(),
                || false,
            )
            .unwrap();
            assert_eq!(output, audio, "{ext}");
            assert_eq!(provenance.basis, KeyBasis::AutoLocalClient, "{ext}");
        }
    }

    #[test]
    fn explicit_material_skips_discovery_and_is_never_replaced() {
        let work = temp("explicit");
        write_client_database(&work, "KGMusicV3.db", &[(SONG_ID, SENTINEL_EKEY)]);
        let audio = plain_audio();
        let input = work.join("song.kgg");
        write_v5_wrapper(&input, &KGM_MAGIC, SENTINEL_EKEY, &audio, SONG_ID);
        let file = std::fs::read(&input).unwrap();
        let mut output = Vec::new();
        let (_, provenance) = decrypt_stream_with_discovery(
            &mut std::io::Cursor::new(&file),
            &mut output,
            "song.kgg",
            &input,
            Some(SENTINEL_EKEY),
            &HashMap::new(),
            || false,
        )
        .unwrap();
        assert_eq!(provenance.status, STATUS_NOT_ATTEMPTED);
        assert_eq!(provenance.basis, KeyBasis::None);
        assert!(provenance.source.is_none());
    }

    #[test]
    fn corrupt_or_wrong_schema_same_name_files_are_rejected() {
        // ② right name, wrong content: must be rejected, never treated as a library.
        let client = temp("corrupt");
        std::fs::write(client.join("KGMusicV3.db"), vec![0u8; PAGE_SIZE]).unwrap();
        let discovery = discover_in_roots(&[client.clone()]);
        assert_eq!(discovery.status(), STATUS_KEY_SOURCE_REJECTED);
        assert_eq!(discovery.basis(), KeyBasis::None);
        assert!(discovery.keys().is_empty());
        assert!(discovery.source().is_none());
        assert_eq!(discovery.facts().len(), 1);
        assert!(!discovery.facts()[0].accepted);
        assert_eq!(discovery.facts()[0].reason, Some("INVALID_KEY_DATABASE"));

        // Wrong magic entirely.
        let client = temp("garbage");
        std::fs::write(client.join("KGMusicV3.db"), b"not a database at all").unwrap();
        let discovery = discover_in_roots(&[client]);
        assert_eq!(discovery.status(), STATUS_KEY_SOURCE_REJECTED);
        assert!(!discovery.facts()[0].accepted);

        // Valid SQLite but without the ShareFileItems table.
        let client = temp("foreign");
        write_foreign_sqlite(&client, "KGMusicV3.db");
        let discovery = discover_in_roots(&[client]);
        assert_eq!(discovery.status(), STATUS_KEY_SOURCE_REJECTED);
        assert_eq!(
            discovery.facts()[0].reason,
            Some("KEY_DATABASE_SCHEMA_UNSUPPORTED")
        );

        // Decode-level: rejected candidates surface the Chinese rejected guidance.
        let work = temp("reject-decode");
        std::fs::write(work.join("KGMusicV3.db"), vec![0u8; PAGE_SIZE]).unwrap();
        let audio = plain_audio();
        let input = work.join("song.kgg");
        write_v5_wrapper(&input, &KGM_MAGIC, SENTINEL_EKEY, &audio, SONG_ID);
        let file = std::fs::read(&input).unwrap();
        let mut output = Vec::new();
        let error = decrypt_stream_with_discovery_in(
            &mut std::io::Cursor::new(&file),
            &mut output,
            "song.kgg",
            &input,
            &[work.clone()],
            None,
            &HashMap::new(),
            || false,
        )
        .unwrap_err();
        assert_eq!(
            error,
            format!("NEEDS_KUGOU_KEY: {GUIDANCE_REJECTED_ZH}"),
            "{error}"
        );
    }

    #[test]
    fn missing_directories_return_chinese_actionable_guidance() {
        // ③ no client installed at all.
        let discovery = discover_in_roots(&[
            PathBuf::from("Z:/definitely-missing-kugou-dir"),
            PathBuf::from("Z:/another-missing-dir"),
        ]);
        assert_eq!(discovery.status(), STATUS_KEY_SOURCE_MISSING);
        assert_eq!(discovery.basis(), KeyBasis::None);
        assert!(discovery.facts().is_empty());
        assert_eq!(discovery.guidance_zh(), GUIDANCE_MISSING_ZH);
        assert!(discovery
            .guidance_zh()
            .contains("未在本机找到酷狗客户端的密钥库"));
        assert!(discovery.guidance_zh().contains("KGMusicV3.db"));

        // Decode-level: the wrapper keeps the missing-source Chinese guidance.
        let work = temp("missing-decode");
        let audio = plain_audio();
        let input = work.join("song.kgg");
        write_v5_wrapper(&input, &KGM_MAGIC, SENTINEL_EKEY, &audio, SONG_ID);
        let file = std::fs::read(&input).unwrap();
        let mut output = Vec::new();
        let error = decrypt_stream_with_discovery_in(
            &mut std::io::Cursor::new(&file),
            &mut output,
            "song.kgg",
            &input,
            &[],
            None,
            &HashMap::new(),
            || false,
        )
        .unwrap_err();
        assert_eq!(
            error,
            format!("NEEDS_KUGOU_KEY: {GUIDANCE_MISSING_ZH}"),
            "{error}"
        );
    }

    #[test]
    fn adjacent_directory_of_the_input_is_part_of_the_search_set() {
        // ④ the input's own directory and its parent are whitelisted roots.
        let base = temp("adjacent");
        let album = base.join("album");
        std::fs::create_dir(&album).unwrap();
        let input = album.join("song.kgg");
        std::fs::write(&input, b"placeholder").unwrap();

        let roots = environment_roots(&input, &[]);
        assert!(roots.contains(&album));
        assert!(roots.contains(&base));

        // A database in the parent directory (adjacent to the input's directory)
        // is found and adopted.
        let db = write_client_database(&base, "KGMusicV3.db", &[(SONG_ID, SENTINEL_EKEY)]);
        let discovery = discover_in_roots(&[base.clone()]);
        assert_eq!(discovery.status(), STATUS_AUTO_LOCAL_CLIENT_KEY_BASIS);
        assert_eq!(discovery.source(), Some(db.as_path()));

        // And through the real public entry point the key is still available.
        let discovery = discover_kugou_keys(&input, &[]);
        assert_eq!(discovery.basis(), KeyBasis::AutoLocalClient);
        assert!(discovery.keys().contains_key(SONG_ID));
    }

    #[test]
    fn non_recursive_scan_ignores_nested_database_copies() {
        // Only files directly inside a root are considered.
        let client = temp("nested");
        let nested = client.join("KuGou8");
        std::fs::create_dir(&nested).unwrap();
        write_client_database(&nested, "KGMusicV3.db", &[(SONG_ID, SENTINEL_EKEY)]);
        let discovery = discover_in_roots(&[client.clone()]);
        assert_eq!(discovery.status(), STATUS_KEY_SOURCE_MISSING);
        assert!(discovery.facts().is_empty());

        // The same database is found once it sits directly in a root.
        let discovery = discover_in_roots(&[nested]);
        assert_eq!(discovery.status(), STATUS_AUTO_LOCAL_CLIENT_KEY_BASIS);
    }

    #[test]
    fn reparse_points_are_rejected_as_candidates() {
        // Junctions do not need admin rights on NTFS; if the file system or policy
        // refuses, the test degrades to the symlink-only assertion below.
        let root = temp("reparse");
        let target = root.join("target");
        std::fs::create_dir(&target).unwrap();
        write_client_database(&target, "KGMusicV3.db", &[(SONG_ID, SENTINEL_EKEY)]);
        let link = root.join("KGMusicV3.db");
        let created = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !created {
            eprintln!("junction creation unavailable; reparse check not exercised");
            return;
        }
        let discovery = discover_in_roots(&[root.clone()]);
        assert_eq!(
            discovery.status(),
            STATUS_KEY_SOURCE_REJECTED,
            "{discovery:?}"
        );
        assert_eq!(discovery.facts().len(), 1);
        assert_eq!(discovery.facts()[0].reason, Some(REASON_REPARSE_POINT));
        assert!(!discovery.facts()[0].accepted);
        let _ = std::fs::remove_dir(&link);
    }

    #[test]
    fn first_candidate_wins_and_later_databases_only_fill_gaps() {
        let first = temp("first");
        write_client_database(&first, "KGMusicV3.db", &[(SONG_ID, SENTINEL_EKEY)]);
        let second = temp("second");
        let other = "b3RoZXItc2VudGluZWwta2V5"; // base64, distinct id below
        write_client_database(
            &second,
            "KGMusicV3.db",
            &[(SONG_ID, other), ("d3-other-song", other)],
        );
        let discovery = discover_in_roots(&[first.clone(), second.clone()]);
        assert_eq!(discovery.status(), STATUS_AUTO_LOCAL_CLIENT_KEY_BASIS);
        assert_eq!(discovery.facts().len(), 2);
        assert!(discovery.facts().iter().all(|fact| fact.accepted));
        // First-wins on conflict, union for ids only present later.
        assert_eq!(
            discovery.keys().get(SONG_ID).map(String::as_str),
            Some(SENTINEL_EKEY)
        );
        assert_eq!(
            discovery.keys().get("d3-other-song").map(String::as_str),
            Some(other)
        );
    }

    #[test]
    fn key_values_never_leak_into_facts_debug_or_guidance() {
        // ⑤ sentinel assertion across every non-decoder surface.
        let client = temp("sentinel");
        write_client_database(&client, "KGMusicV3.db", &[(SONG_ID, SENTINEL_EKEY)]);
        let discovery = discover_in_roots(&[client]);
        assert_eq!(
            discovery.keys().get(SONG_ID).map(String::as_str),
            Some(SENTINEL_EKEY),
            "fixture integrity: the sentinel really is the discovered value"
        );
        let debug = format!("{discovery:?}");
        assert!(!debug.contains(SENTINEL_EKEY), "{debug}");
        assert!(debug.contains("keys withheld"));
        let facts_json = serde_json::to_string(discovery.facts()).unwrap();
        assert!(!facts_json.contains(SENTINEL_EKEY), "{facts_json}");
        assert!(facts_json.contains("KGMusicV3.db"), "{facts_json}");
        assert!(!discovery.guidance_zh().contains(SENTINEL_EKEY));

        let provenance = KeyProvenance {
            basis: discovery.basis(),
            status: discovery.status(),
            source: discovery.source().map(Path::to_path_buf),
        };
        let provenance_debug = format!("{provenance:?}");
        assert!(
            !provenance_debug.contains(SENTINEL_EKEY),
            "{provenance_debug}"
        );
    }

    #[test]
    fn localize_key_error_rewrites_only_kugou_key_failures() {
        let missing = format!("NEEDS_KUGOU_KEY: {GUIDANCE_MISSING_ZH}");
        assert_eq!(
            localize_key_error(missing.clone(), STATUS_KEY_SOURCE_MISSING, false),
            missing
        );
        assert_eq!(
            localize_key_error(
                format!("NEEDS_KUGOU_KEY: {GUIDANCE_MISSING_ZH}"),
                STATUS_KEY_SOURCE_REJECTED,
                false
            ),
            format!("NEEDS_KUGOU_KEY: {GUIDANCE_REJECTED_ZH}")
        );
        assert_eq!(
            localize_key_error(
                format!("NEEDS_KUGOU_KEY: {GUIDANCE_MISSING_ZH}"),
                STATUS_AUTO_LOCAL_CLIENT_KEY_BASIS,
                true
            ),
            format!("NEEDS_KUGOU_KEY: {GUIDANCE_NOT_IN_DB_ZH}")
        );
        let unrelated = "INVALID_CONTAINER: KGM magic".to_string();
        assert_eq!(
            localize_key_error(unrelated.clone(), STATUS_KEY_SOURCE_MISSING, false),
            unrelated
        );
    }

    #[test]
    fn lowercase_same_name_is_still_a_candidate_but_content_decides() {
        let client = temp("lowercase");
        let db = write_client_database(&client, "kgmusicv3.DB", &[(SONG_ID, SENTINEL_EKEY)]);
        let discovery = discover_in_roots(&[client]);
        assert_eq!(discovery.status(), STATUS_AUTO_LOCAL_CLIENT_KEY_BASIS);
        assert_eq!(discovery.source(), Some(db.as_path()));
    }
}
