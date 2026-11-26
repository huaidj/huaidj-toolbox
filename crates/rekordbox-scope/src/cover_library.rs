//! Direct cover-library writer for EXISTING library rows.
//!
//! It renders the three rekordbox artwork sizes into
//! `share/PIONEER/Artwork/<UUID[0..3]>/<UUID[3..]>/` and sets
//! `djmdContent.ImagePath` for exactly the approved rows. It never creates
//! content rows, never touches audio bytes, and never recommends itself as a
//! replacement for the reviewed-preview flow: every change carries the reviewed
//! image hash and the current audio hash, is re-checked (CAS) immediately before
//! the transaction, is backed up with a validated restore, and is read back from
//! an independent reopen.
use crate::{fingerprint, no_journal, open, rehearsal, save, sha};
use anyhow::{anyhow, ensure, Context, Result};
use huaidj_audio_prepare::{declared_owned_dirs, validate_owned_output, ReadOnlyFile};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Dedicated cover-library publication gate. Deliberately separate from
/// `import::IMPORT_PUBLICATION_ENABLED` (track import) and
/// `publisher::ORIGINAL_PUBLICATION_ENABLED` (legacy configured publish): a
/// cover-library write is a narrower operation (existing rows, one field plus
/// artwork assets) and must be able to be enabled or held on its own.
/// A build that wants covers to stay on owned copies flips this to `false`.
pub(crate) const COVER_LIBRARY_PUBLICATION_ENABLED: bool = true;

/// The library's own three sizes (same set as the import writer).
const ARTWORK_SIZES: [(&str, u32); 3] = [
    ("artwork.jpg", 800),
    ("artwork_m.jpg", 240),
    ("artwork_s.jpg", 80),
];
/// The pinned conversion/scan ffmpeg this repository already trusts.
const FFMPEG_SHA256: &str = "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CoverLibraryRequest {
    schema: String,
    owned_workdir: PathBuf,
    /// Preferred field: the library directory that owns `master.db`.
    library: PathBuf,
    /// Explicit target statement; a request cannot invent a third mode.
    mode: String,
    database_sha256: String,
    /// New owned directory that receives the backup and the evidence.
    output: PathBuf,
    ffmpeg: PathBuf,
    ffmpeg_sha256: String,
    changes: Vec<Change>,
    /// Optional cooperative stop, exactly like the other guided workflows: the
    /// marker is checked between items and only before the transaction, so a
    /// stop can never interrupt the database commit.
    #[serde(default)]
    cancel_marker: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    id: String,
    uuid: String,
    audio: PathBuf,
    audio_sha256: String,
    source_image: PathBuf,
    source_image_sha256: String,
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut at = 2usize;
    while at + 4 <= bytes.len() {
        if bytes[at] != 0xff {
            return None;
        }
        let marker = bytes[at + 1];
        if marker == 0xd8 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            at += 2;
            continue;
        }
        let length = u16::from_be_bytes(bytes.get(at + 2..at + 4)?.try_into().ok()?) as usize;
        if length < 2 {
            return None;
        }
        if (0xc0..=0xcf).contains(&marker) && marker != 0xc4 && marker != 0xc8 && marker != 0xcc {
            let height = u16::from_be_bytes(bytes.get(at + 5..at + 7)?.try_into().ok()?);
            let width = u16::from_be_bytes(bytes.get(at + 7..at + 9)?.try_into().ok()?);
            return Some((width as u32, height as u32));
        }
        at += 2 + length;
    }
    None
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .replace('/', "\\")
        .eq_ignore_ascii_case(&b.to_string_lossy().replace('/', "\\"))
}

fn artwork_relative(uuid: &str) -> Result<String> {
    ensure!(
        uuid.len() > 3 && uuid.chars().all(|c| c.is_ascii_graphic()) && !uuid.contains(['/', '\\', ':']),
        "cover_library_unsafe_uuid"
    );
    Ok(format!(
        "PIONEER/Artwork/{}/{}",
        &uuid[..3],
        &uuid[3..]
    ))
}

fn render_assets(ffmpeg: &Path, source: &Path, dir: &Path) -> Result<Vec<Value>> {
    fs::create_dir_all(dir)?;
    let mut assets = vec![];
    for (name, edge) in ARTWORK_SIZES {
        let file = dir.join(name);
        ensure!(!file.exists(), "cover_library_artwork_would_overwrite");
        let status = huaidj_conversion_core::subprocess::background(ffmpeg)
            .args(["-hide_banner", "-nostdin", "-v", "error", "-xerror", "-i"])
            .arg(source)
            .args([
                "-vf",
                &format!("scale={edge}:{edge}:force_original_aspect_ratio=decrease"),
                "-frames:v",
                "1",
                "-n",
            ])
            .arg(&file)
            .status()?;
        ensure!(status.success(), "cover_library_artwork_render_failed");
        let bytes = fs::read(&file)?;
        let (width, height) = jpeg_dimensions(&bytes).context("cover_library_artwork_not_jpeg")?;
        assets.push(json!({"name":name,"edge":edge,"path":file,"sha256":sha(&file)?,
            "bytes":bytes.len(),"width":width,"height":height}));
    }
    Ok(assets)
}

/// Per-item progress on stderr, forwarded by the desktop host exactly like its
/// `@session|` lines. Numbers come from real work (each change is rendered and
/// written in order), never from a timer.
fn progress(current: usize, total: usize, label: &str) {
    eprintln!("@progress|cover_write|{current}|{total}|{label}|正在写入封面：{current} / {total} 首");
}

pub(super) fn write(q: CoverLibraryRequest) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.cover-library-write-request.v1",
        "cover_library_schema"
    );
    ensure!(!q.changes.is_empty() && q.changes.len() <= 10_000, "cover_library_change_count");
    let original = match q.mode.as_str() {
        "configured_library" => true,
        "owned_rehearsal" => false,
        _ => anyhow::bail!("cover_library_mode"),
    };
    let db = q.library.join("master.db");
    if original {
        ensure!(
            COVER_LIBRARY_PUBLICATION_ENABLED,
            "cover_library_publication_policy_off"
        );
        let configured = crate::configured::configured_database().map_err(|e| anyhow!(e))?;
        ensure!(same_path(&configured, &db), "cover_library_configured_binding");
        crate::closed::require_closed()?;
    } else {
        validate_owned_output(&q.owned_workdir, &q.library).map_err(|e| anyhow!(e))?;
        huaidj_identity_cover::source_index::no_links(&q.library).map_err(|e| anyhow!(e))?;
        ensure!(db.is_file(), "cover_library_owned_copy_missing");
    }
    no_journal(&db)?;
    // 写入门：本操作会写曲库数据库（真机或 owned 副本）。只有已验证家族放行。
    {
        let probe = open(&db, false)?;
        crate::version::require_write_verified(
            &probe,
            &crate::version::installed_app_version(),
        )?;
    }
    if let Some(marker) = &q.cancel_marker {
        validate_owned_output(&q.owned_workdir, marker).map_err(|e| anyhow!(e))?;
    }
    let tool = ReadOnlyFile::open(&q.ffmpeg).map_err(|e| anyhow!(e))?;
    ensure!(
        tool.fact()["sha256"] == q.ffmpeg_sha256.to_lowercase() && FFMPEG_SHA256 == q.ffmpeg_sha256.to_lowercase(),
        "cover_library_untrusted_ffmpeg"
    );
    // Read the hash through a short-lived lease: `ReadOnlyFile` keeps a
    // read-only share mode, so nothing may hold one while the writer works.
    let before_sha = sha(&db)?;
    ensure!(
        before_sha == q.database_sha256.to_lowercase(),
        "cover_library_database_source_CAS"
    );
    let _root = declared_owned_dirs(&q.owned_workdir, &q.owned_workdir).map_err(|e| anyhow!(e))?;
    ensure!(!q.output.exists(), "cover_library_output_exists");
    fs::create_dir(&q.output)?;
    let _out = declared_owned_dirs(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;

    // Preflight against a fresh read-only view: exact identity, still-missing
    // ImagePath, unchanged audio bytes, reviewed image bytes, unique ids.
    let mut ids = BTreeSet::new();
    let mut prepared = vec![];
    for change in &q.changes {
        ensure!(
            ids.insert(change.id.clone()) && change.id.bytes().all(|b| b.is_ascii_digit()),
            "cover_library_track_ID"
        );
        let rows = {
            let c = open(&db, false)?;
            let mut s = c.prepare("SELECT ID,UUID,FolderPath,ImagePath,Title,ArtistID FROM djmdContent WHERE ID=?1 AND rb_local_deleted=0")?;
            let mut cursor = s.query(rusqlite::params![change.id])?;
            let mut out = vec![];
            while let Some(row) = cursor.next()? {
                out.push(json!({"ID":row.get::<_,String>(0)?,"UUID":row.get::<_,String>(1)?,
                    "FolderPath":row.get::<_,String>(2)?,"ImagePath":row.get::<_,Option<String>>(3)?}));
            }
            out
        };
        ensure!(rows.len() == 1, "cover_library_target_ID_CAS");
        let row = &rows[0];
        ensure!(row["UUID"] == json!(change.uuid), "cover_library_target_UUID_CAS");
        ensure!(
            row["ImagePath"].is_null() || row["ImagePath"] == json!(""),
            "cover_library_target_no_longer_missing"
        );
        ensure!(
            row["FolderPath"].as_str().is_some_and(|p| same_path(Path::new(p), &change.audio)),
            "cover_library_target_audio_path_CAS"
        );
        let audio = ReadOnlyFile::open(&change.audio).map_err(|e| anyhow!(e))?;
        ensure!(
            audio.fact()["sha256"] == change.audio_sha256.to_lowercase(),
            "cover_library_audio_CAS"
        );
        let image = ReadOnlyFile::open(&change.source_image).map_err(|e| anyhow!(e))?;
        ensure!(
            image.fact()["sha256"] == change.source_image_sha256.to_lowercase(),
            "cover_library_image_CAS"
        );
        let bytes = image.raw_limit(8 * 1024 * 1024).map_err(|e| anyhow!(e))?;
        ensure!(
            huaidj_identity_cover::validate_image(&bytes).is_some(),
            "cover_library_image_format"
        );
        audio.check().map_err(|e| anyhow!(e))?;
        image.check().map_err(|e| anyhow!(e))?;
        let relative = artwork_relative(&change.uuid)?;
        let dir = q.library.join("share").join(relative.replace('/', "\\"));
        ensure!(
            dir.starts_with(q.library.join("share")),
            "cover_library_artwork_scope"
        );
        for (name, _) in ARTWORK_SIZES {
            ensure!(!dir.join(name).exists(), "cover_library_artwork_would_overwrite");
        }
        prepared.push(json!({
            "id":change.id,"uuid":change.uuid,"audio":change.audio,"audio_sha256":change.audio_sha256,
            "source_image":change.source_image,"source_image_sha256":change.source_image_sha256,
            "relative_dir":relative,"image_path":format!("/{relative}/artwork.jpg"),
            "artwork_dir":dir,"title":row["Title"]
        }));
    }
    let count = prepared.len();
    // Two fingerprints: the whole-database one the backup/restore validation
    // compares against, and the protected one (ImagePath excluded for exactly
    // the approved rows) that must be identical before and after the write.
    let whole_before = {
        let c = open(&db, false)?;
        fingerprint(&c, &BTreeSet::new())?
    };
    let before = {
        let c = open(&db, false)?;
        fingerprint(&c, &ids)?
    };
    // Fresh backup of the database plus the whole library tree, validated by an
    // isolated restore before the first mutation.
    let aux = rehearsal::tree(&q.library)?;
    let backup = rehearsal::backup_library(&db, &q.output, &aux, &whole_before)?;
    let evidence_file = q.output.join("writer-lock-evidence.json");
    let evidence = crate::writer_lock::Evidence {
        root: &q.owned_workdir,
        file: &evidence_file,
    };
    let lock = rehearsal::cover_writer_lock(&q.library, "cover-library-write", &evidence)?;
    let lock_takeover = lock.takeover().cloned();
    // Render every asset first (the only long part), then commit all ImagePath
    // updates in one transaction: an interrupted render leaves orphan artwork
    // files and an unchanged database, never a half-updated one.
    let mut updates: Vec<Value> = vec![];
    let mut staged: Vec<Value> = vec![];
    let cancelled = |q: &CoverLibraryRequest| q.cancel_marker.as_ref().is_some_and(|m| m.is_file());
    if cancelled(&q) {
        return Ok(json!({
            "schema":"mixtape.cover-library-write-result.v1",
            "status":"cancelled_before_write","mode":q.mode,"library":q.library,
            "database_sha256_before":before_sha,"updates":[],"readback":[],
            "original_library_write":false,"production_write":false,"rb_write":false,
            "source_write":false,"audio_write":false,
            "orphan_artwork":[],
            "summary_text":"已在写入前停止：曲库没有任何改动。"
        }));
    }
    for (n, item) in prepared.iter().enumerate() {
        progress(n + 1, count, item["title"].as_str().unwrap_or("未命名曲目"));
        if cancelled(&q) {
            // Assets already rendered stay on disk (list them); the database is
            // untouched because the commit happens after every render.
            let orphan = updates.iter().flat_map(|u|u["assets"].as_array().into_iter().flatten().cloned()).collect::<Vec<_>>();
            return Ok(json!({
                "schema":"mixtape.cover-library-write-result.v1",
                "status":"cancelled_before_write","mode":q.mode,"library":q.library,
                "database_sha256_before":before_sha,"updates":[],"readback":[],
                "original_library_write":false,"production_write":false,"rb_write":false,
                "source_write":false,"audio_write":false,
                "orphan_artwork":orphan,
                "summary_text":format!("已在写入前停止：曲库没有任何改动；{n} 首已渲染的封面文件留在封面库目录，未设置封面引用。")
            }));
        }
        ensure!(sha(&db)? == before_sha, "cover_library_original_database_CAS");
        let image = Path::new(item["source_image"].as_str().context("cover_library_source_image")?);
        ensure!(
            sha(image)? == item["source_image_sha256"],
            "cover_library_image_CAS"
        );
        let assets = render_assets(
            &q.ffmpeg,
            image,
            Path::new(item["artwork_dir"].as_str().context("cover_library_artwork_dir")?),
        )?;
        updates.push(json!({"id":item["id"],"uuid":item["uuid"],"audio":item["audio"],
            "audio_sha256":item["audio_sha256"],"source_image_sha256":item["source_image_sha256"],
            "new_ImagePath":item["image_path"],"assets":assets}));
        staged.push(item.clone());
    }
    {
        let mut c = open(&db, true)?;
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            fingerprint(&tx, &ids)? == before,
            "cover_library_before_commit_CAS"
        );
        for item in &staged {
            let changed = tx.execute(
                "UPDATE djmdContent SET ImagePath=?1 WHERE ID=?2 AND UUID=?3 AND rb_local_deleted=0 AND (ImagePath IS NULL OR ImagePath='')",
                rusqlite::params![item["image_path"].as_str().context("cover_library_image_path")?, item["id"].as_str().context("cover_library_id")?, item["uuid"].as_str().context("cover_library_uuid")?],
            )?;
            ensure!(changed == 1, "cover_library_identity_update_count");
        }
        ensure!(
            fingerprint(&tx, &ids)? == before,
            "cover_library_protected_database_fields_changed"
        );
        tx.commit()?;
    }
    tool.check().map_err(|e| anyhow!(e))?;
    // Independent reopen: protected fields unchanged, ImagePath read back, and
    // the artwork files still byte-identical to what was reported.
    let readback = {
        let c = open(&db, false)?;
        ensure!(
            fingerprint(&c, &ids)? == before,
            "cover_library_protected_database_fields_changed"
        );
        let mut readback = vec![];
        for (i, item) in prepared.iter().enumerate() {
            let actual: Option<String> = c.query_row(
                "SELECT ImagePath FROM djmdContent WHERE ID=?1 AND UUID=?2",
                rusqlite::params![item["id"].as_str().context("cover_library_id")?, item["uuid"].as_str().context("cover_library_uuid")?],
                |r| r.get(0),
            )?;
            ensure!(
                actual.as_deref() == Some(item["image_path"].as_str().context("cover_library_image_path")?),
                "cover_library_ImagePath_readback"
            );
            for asset in updates[i]["assets"].as_array().context("cover_library_assets")? {
                let path = Path::new(asset["path"].as_str().context("cover_library_asset_path")?);
                ensure!(sha(path)? == asset["sha256"], "cover_library_asset_readback");
            }
            readback.push(json!({"id":item["id"],"uuid":item["uuid"],"ImagePath":actual}));
        }
        readback
    };
    ensure!(
        rehearsal::tree(&q.library)? != aux,
        "cover_library_no_asset_written"
    );
    let after_sha = sha(&db)?;
    // Final integrity lease on the written database (created and dropped here,
    // never held across a write).
    {
        let pin = ReadOnlyFile::open(&db).map_err(|e| anyhow!(e))?;
        ensure!(
            pin.fact()["sha256"] == json!(after_sha),
            "cover_library_written_database_readback"
        );
        pin.check().map_err(|e| anyhow!(e))?;
    }
    let result = json!({
        "schema":"mixtape.cover-library-write-result.v1",
        "status":"completed_cover_library_write_UI_pending",
        "mode":q.mode,
        "library":q.library,
        "database":db,
        "database_sha256_before":before_sha,
        "database_sha256_after":after_sha,
        "backup":backup,
        "library_manifest":q.output.join("library-manifest.json"),
        "updates":updates,
        "readback":readback,
        "single_writer_pid":std::process::id(),
        "original_library_write":original,
        "production_write":original,
        "source_write":false,
        "audio_write":false,
        "rb_write":original,
        "production_accepted":false,
        "rb_UI_accepted":false,
        "summary_text":format!("已把 {count} 首封面写入 rekordbox 封面库并设置曲库封面引用；原音乐文件未改动。")
    });
    let mut result = result;
    if let Some(takeover) = lock_takeover {
        result["stale_writer_lock_takeover"] = takeover;
        result["writer_lock_evidence"] = json!(evidence_file);
    }
    save(&q.output.join("library-manifest.json"), &json!(aux))?;
    save(&q.output.join("cover-library-result.json"), &result)?;
    Ok(result)
}

#[cfg(test)]
#[path = "cover_library_real_tests.rs"]
mod real_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artwork_relative_follows_the_library_rule_and_rejects_unsafe_uuids() {
        assert_eq!(
            artwork_relative("01234567-89ab").unwrap(),
            "PIONEER/Artwork/012/34567-89ab"
        );
        for bad in ["", "ab", "../evil", "a/b", "a\\b", "a:b"] {
            assert!(artwork_relative(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn jpeg_dimensions_reads_a_minimal_sof0_header() {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xc0, 0x00, 0x11, 0x08];
        bytes.extend([0x01, 0x40, 0x00, 0xc8]);
        bytes.extend([0x03, 0x01, 0x11, 0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00]);
        assert_eq!(jpeg_dimensions(&bytes), Some((200, 320)));
        assert_eq!(jpeg_dimensions(b"not-a-jpeg"), None);
    }

    #[test]
    fn the_cover_gate_is_separate_from_import_and_publisher_gates() {
        // A cover write must never be able to ride on the import gate, and the
        // import gate must never be flipped by enabling covers.
        assert!(!crate::import::IMPORT_PUBLICATION_ENABLED);
        assert_eq!(
            crate::publisher::status()["original_publication_enabled"],
            json!(false)
        );
        assert!(COVER_LIBRARY_PUBLICATION_ENABLED);
    }
}
