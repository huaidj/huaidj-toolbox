//! Current declared DB scope, readonly inventory, and NEW isolated-restoration artwork pilot.
//! No production database writer, configuration credentials, network, or Python runtime.
use anyhow::{anyhow, bail, ensure, Context, Result};
use huaidj_audio_prepare::{declared_owned_dirs, validate_owned_output, ReadOnlyFile};
use huaidj_library_inventory as inv;
use rusqlite::{types::ValueRef, Connection, OpenFlags};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
pub mod closed;
pub mod configured;
mod cover_library;
#[cfg(test)]
mod encrypted_fixture_tests;
pub mod import;
pub mod publisher;
pub mod document;
mod rehearsal;
pub mod version;
pub mod writer_lock;

// Result documents are published atomically (stage + single rename): a crash
// leaves the previous complete document or a recognisable `.tmp`, never a half
// written file under the document's own name (B2 M-4/M-12).
pub(crate) use document::{save, save_owned};

fn digest(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}
fn sha(p: &Path) -> Result<String> {
    Ok(
        ReadOnlyFile::open(p).map_err(|e| anyhow!(e))?.fact()["sha256"]
            .as_str()
            .context("sha")?
            .into(),
    )
}
fn bound(p: &Path, s: &str) -> Result<(ReadOnlyFile, Value)> {
    let f = ReadOnlyFile::open(p).map_err(|e| anyhow!(e))?;
    ensure!(
        f.fact()["sha256"] == s.to_lowercase(),
        "document_sha_mismatch"
    );
    let v = serde_json::from_slice(&f.raw_limit(32 * 1024 * 1024).map_err(|e| anyhow!(e))?)?;
    Ok((f, v))
}
fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
fn active_path_count(rows: &[Value], audio: &Path) -> usize {
    let expected = audio.to_string_lossy().replace('/', "\\");
    rows.iter()
        .filter(|r| {
            r["rb_local_deleted"].as_i64().unwrap_or(0) == 0
                && r["FolderPath"]
                    .as_str()
                    .is_some_and(|p| p.replace('/', "\\").eq_ignore_ascii_case(&expected))
        })
        .count()
}
fn reviewed_identity_valid(value: &str) -> bool {
    huaidj_identity_cover::review::identity_valid(value)
}
// Public format algorithm from accepted v45 db.rs (pyrekordbox); never reads a credential store.
fn format_key() -> Result<String> {
    // SPDX-License-Identifier: GPL-3.0-or-later
    // RFC 1924 decoding of the fixed public pyrekordbox format constant is
    // precomputed; no base85 implementation is copied or linked.
    let data: &[u8] = &[
        0x4e, 0xa9, 0x3a, 0xac, 0xf5, 0x39, 0xa6, 0x18, 0x3c, 0x60, 0xf4, 0xa6,
        0xf3, 0x03, 0x60, 0xd2, 0x16, 0x01, 0xcc, 0xe9, 0xe4, 0xe6, 0x9d, 0x44,
        0x59, 0xee, 0xf3, 0x5d, 0x73, 0x7b, 0x78, 0x76, 0x9c, 0xa5, 0x59, 0x52,
        0x13, 0x59, 0xe8, 0x73, 0xfb, 0xf4, 0x37, 0x08, 0x14, 0xb5, 0x1c, 0x81,
        0xfd, 0x11, 0xf0, 0xd5, 0xf6, 0xab, 0x79, 0x0d, 0x7f, 0x72, 0x26,
    ];
    let xor: Vec<_> = data
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ b"657f48f84c437cc1"[i % 16])
        .collect();
    let mut out = String::new();
    flate2::read::ZlibDecoder::new(&xor[..]).read_to_string(&mut out)?;
    Ok(out)
}
fn open(p: &Path, writable: bool) -> Result<Connection> {
    huaidj_identity_cover::source_index::no_links(p).map_err(|e| anyhow!(e))?;
    let flags = if writable {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI
    };
    // A sealed, closed, WAL-free snapshot is immutable: reading must not create WAL/SHM.
    let encoded = p
        .to_string_lossy()
        .replace('\\', "/")
        .as_bytes()
        .iter()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"/:._-".contains(b) {
                (*b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect::<String>();
    let uri = PathBuf::from(format!("file:{encoded}?immutable=1&mode=ro"));
    let c = Connection::open_with_flags(if writable { p } else { uri.as_path() }, flags)?;
    c.pragma_update(None, "key", format_key()?)?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    c.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })
    .context("database_format_not_supported")?;
    if !writable {
        c.pragma_update(None, "query_only", true)?;
    } else {
        c.pragma_update(None, "journal_mode", "DELETE")?;
    }
    ensure!(
        c.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
        "database_integrity_failed"
    );
    Ok(c)
}
fn values(c: &Connection, sql: &str) -> Result<Vec<Value>> {
    let mut s = c.prepare(sql)?;
    let columns: Vec<_> = s.column_names().iter().map(|s| s.to_string()).collect();
    let mut cursor = s.query([])?;
    let mut out = vec![];
    while let Some(r) = cursor.next()? {
        let mut obj = serde_json::Map::new();
        for (i, k) in columns.iter().enumerate() {
            let v = match r.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(v) => json!(v),
                ValueRef::Real(v) => json!({"real_bits":v.to_bits()}),
                ValueRef::Text(b) => {
                    json!(std::str::from_utf8(b).context("invalid_database_utf8")?)
                }
                ValueRef::Blob(b) => {
                    json!({"blob_hex":b.iter().map(|v|format!("{v:02x}")).collect::<String>()})
                }
            };
            obj.insert(k.clone(), v);
        }
        out.push(Value::Object(obj));
        ensure!(out.len() <= 1000000, "table_row_limit");
    }
    Ok(out)
}
fn fingerprint(c: &Connection, allowed: &BTreeSet<String>) -> Result<Value> {
    let schema = values(
        c,
        "SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY type,name",
    )?;
    let mut tables = serde_json::Map::new();
    for row in &schema {
        if row["type"] != "table" {
            continue;
        }
        let name = row["name"].as_str().context("table_name")?;
        let mut hashes = vec![];
        for mut v in values(c, &format!("SELECT * FROM {}", quoted(name)))? {
            if name == "djmdContent" && v["ID"].as_str().is_some_and(|id| allowed.contains(id)) {
                v.as_object_mut().context("row")?.remove("ImagePath");
            }
            hashes.push(digest(&serde_json::to_vec(&v)?));
        }
        hashes.sort();
        tables.insert(
            name.into(),
            json!({"rows":hashes.len(),"sha256":digest(&serde_json::to_vec(&hashes)?)}),
        );
    }
    Ok(json!({"schema_sha256":digest(&serde_json::to_vec(&schema)?),"tables":tables}))
}
fn no_journal(p: &Path) -> Result<()> {
    for suffix in ["-wal", "-journal", "-shm"] {
        ensure!(
            !PathBuf::from(format!("{}{suffix}", p.display())).exists(),
            "database_sidecar_present_requires_consistent_backup"
        );
    }
    Ok(())
}
fn sidecar_path(db: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", db.display()))
}
/// Hash of a file that another process may hold open for writing. The strict
/// `ReadOnlyFile` lease intentionally forbids foreign writers; a resident
/// `rekordboxAgent.exe` keeps `-wal`/`-shm` open, so the discovery path needs a
/// permissive read to observe them at all.
fn permissive_sha(p: &Path) -> Result<String> {
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(7); // READ | WRITE | DELETE
    }
    let mut f = o.open(p)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(digest(&buf))
}
/// Present SQLite sidecars with their content hashes. A Rekordbox library that
/// was not cleanly closed keeps a committed `-wal`; the read-only discovery path
/// copies and recovers it instead of refusing the whole library. A sidecar that
/// cannot be observed (nobody allows a reader) is simply absent from the map.
fn sidecars(db: &Path) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for suffix in ["-wal", "-journal", "-shm"] {
        let p = sidecar_path(db, suffix);
        if p.exists() {
            if let Ok(hash) = permissive_sha(&p) {
                out.insert(suffix.to_string(), hash);
            }
        }
    }
    Ok(out)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    schema: String,
    database: PathBuf,
    database_sha256: String,
    owned_workdir: PathBuf,
    output: PathBuf,
    pin_media: bool,
}
fn export(q: Export) -> Result<Value> {
    export_inner(q, false)
}
/// Read-only DDL dump. Exists so a writer can be built against the real schema
/// instead of guessed column sets; never writes to the database file.
fn schema_dump(q: Export) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.database-export-request.v1",
        "export_schema"
    );
    validate_owned_output(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    ensure!(
        !q.database.starts_with(&q.output)
            && !q
                .output
                .starts_with(q.database.parent().context("db_parent")?),
        "database_output_overlap"
    );
    ensure!(
        q.database.file_name().is_some_and(|n| n == "master.db"),
        "explicit_master_database_required"
    );
    closed::require_readable()?;
    let source = ReadOnlyFile::open(&q.database).map_err(|e| anyhow!(e))?;
    ensure!(
        source.fact()["sha256"] == q.database_sha256.to_lowercase(),
        "database_source_CAS"
    );
    // 版本门放在任何输出目录创建之前：不能适配的版本要**明确拒绝**且不产生副作用。
    let c = open(&q.database, false)?;
    let database_version = version::require_read(&c)?;
    let sidecars = sidecars(&q.database)?;
    let _owned = declared_owned_dirs(&q.owned_workdir, &q.owned_workdir).map_err(|e| anyhow!(e))?;
    fs::create_dir_all(&q.output)?;
    let _output_pin = declared_owned_dirs(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    let mut objects = vec![];
    let mut ddl = vec![];
    {
        let mut stmt = c.prepare("SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY type,name")?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (kind, name, table, sql) in rows {
            if kind == "table" {
                if let Some(text) = &sql {
                    ddl.push(format!("-- {name}\n{text};"));
                }
            }
            objects.push(json!({"type":kind,"name":name,"table":table,"sql":sql}));
        }
    }
    let counts = {
        let mut out = serde_json::Map::new();
        for o in &objects {
            if o["type"] == "table" {
                let name = o["name"].as_str().context("table_name")?;
                if name.starts_with("sqlite_") {
                    continue;
                }
                let n: i64 = c
                    .query_row(&format!("SELECT count(*) FROM \"{name}\""), [], |r| r.get(0))
                    .unwrap_or(-1);
                out.insert(name.to_string(), json!(n));
            }
        }
        Value::Object(out)
    };
    let result = json!({"schema":"mixtape.database-schema.v1","status":"read_only",
        "database":q.database,"database_sha256":q.database_sha256,"sidecars":sidecars,
        "database_version":database_version.to_json(),
        "table_counts":counts,"objects":objects,"ddl":ddl.join("\n\n")});
    save(&q.output.join("schema.json"), &result)?;
    Ok(result)
}
fn owned_rehearsal_catalog(q: Export) -> Result<Value> {
    validate_owned_output(&q.owned_workdir, &q.database).map_err(|e| anyhow!(e))?;
    ensure!(q.database.parent().and_then(Path::file_name).is_some_and(|n| n == "rehearsal-library"), "explicit_rehearsal_clone_only");
    export_inner(q, true)
}
fn export_inner(q: Export, owned_clone: bool) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.database-export-request.v1",
        "export_schema"
    );
    validate_owned_output(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    ensure!(
        !q.database.starts_with(&q.output)
            && !q
                .output
                .starts_with(q.database.parent().context("db_parent")?),
        "database_output_overlap"
    );
    ensure!(
        q.database.file_name().is_some_and(|n| n == "master.db"),
        "explicit_master_database_required"
    );
    if !owned_clone {
        closed::require_readable()?;
    } else {
        no_journal(&q.database)?;
    }
    let sidecars_before = sidecars(&q.database)?;
    let source = ReadOnlyFile::open(&q.database).map_err(|e| anyhow!(e))?;
    ensure!(
        source.fact()["sha256"] == q.database_sha256.to_lowercase(),
        "database_source_CAS"
    );
    let _owned = declared_owned_dirs(&q.owned_workdir, &q.owned_workdir).map_err(|e| anyhow!(e))?;
    // 版本门：先判定来源曲库的版本（只读），不能适配的版本在创建输出前明确拒绝。
    let database_version = {
        let probe = open(&q.database, false)?;
        version::require_read(&probe)?
    };
    fs::create_dir(&q.output)?;
    let _output_pin = declared_owned_dirs(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    let snap = q.output.join("master.db");
    fs::copy(&q.database, &snap)?;
    ensure!(sha(&snap)? == q.database_sha256, "database_copy_hash");
    let mut sidecars_copied = 0usize;
    for suffix in sidecars_before.keys() {
        if fs::copy(sidecar_path(&q.database, suffix), sidecar_path(&snap, suffix)).is_ok() {
            sidecars_copied += 1;
        }
    }
    // A copied WAL holds committed frames that are not in master.db yet: let
    // SQLite recover them into our own snapshot copy before reading it. When the
    // sidecars are held by a resident service we cannot copy them, and the read
    // falls back to the last checkpointed main-file state (reported honestly).
    let wal_recovered = !sidecars_before.is_empty() && sidecars_copied == sidecars_before.len();
    let c = open(&snap, wal_recovered)?;
    c.execute_batch("BEGIN")?;
    let before = fingerprint(&c, &BTreeSet::new())?;
    let mut tables = serde_json::Map::new();
    for name in [
        "djmdContent",
        "djmdArtist",
        "djmdGenre",
        "djmdAlbum",
        "djmdPlaylist",
        "djmdSongPlaylist",
        "djmdCue",
        "djmdBeatGrid",
        "djmdSongMyTag",
        "djmdMyTag",
    ] {
        if c.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
            [name],
            |r| r.get::<_, i64>(0),
        )? > 0
        {
            tables.insert(
                name.into(),
                json!(values(&c, &format!("SELECT * FROM {}", quoted(name)))?),
            );
        }
    }
    c.execute_batch("ROLLBACK")?;
    drop(c);
    // 读歌单阶段读完那一刻的真实计数（人话进度，外壳逐行转发）。
    // 口径与外壳的 library_summary 一致：只数未删除、非文件夹的歌单，以及这些歌单里未删除的曲目位置。
    if let Some(songs) = tables.get("djmdSongPlaylist").and_then(Value::as_array) {
        let active = tables
            .get("djmdPlaylist")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter(|p| {
                        p["rb_local_deleted"].as_i64().unwrap_or(0) == 0
                            && p["Attribute"].as_i64().unwrap_or(0) != 1
                    })
                    .filter_map(|p| p["ID"].as_str())
                    .collect::<BTreeSet<_>>()
            })
            .unwrap_or_default();
        let positions = songs
            .iter()
            .filter(|s| {
                s["rb_local_deleted"].as_i64().unwrap_or(0) == 0
                    && s["PlaylistID"].as_str().is_some_and(|id| active.contains(id))
            })
            .count();
        eprintln!(
            "@progress|library_playlists|{}|{}|读取歌单|已读到 {} 个歌单、{} 个歌单位置",
            active.len(),
            active.len(),
            active.len(),
            positions
        );
    }
    let catalog = json!({"schema":"mixtape.database-catalog.v1","database":q.database,"database_sha256":q.database_sha256,"snapshot":snap,"fingerprint":before,"tables":tables,"database_version":database_version.to_json(),"rb_write":false});
    save(&q.output.join("catalog.json"), &catalog)?;
    let catalog_sha = sha(&q.output.join("catalog.json"))?;
    let (inventory, scope) = projection(&catalog, &catalog_sha, q.pin_media, &q.output)?;
    save(
        &q.output.join("inventory.json"),
        &serde_json::to_value(inventory)?,
    )?;
    save(&q.output.join("declared-scope.json"), &scope)?;
    source.check().map_err(|e| anyhow!(e))?;
    if !owned_clone {
        closed::require_readable()?;
    }
    let sidecars_after = sidecars(&q.database)?;
    let sidecars_changed = sidecars_after != sidecars_before;
    let result = json!({"schema":"mixtape.database-export-result.v1","status":"completed","catalog":q.output.join("catalog.json"),"catalog_sha256":catalog_sha,"inventory":q.output.join("inventory.json"),"inventory_sha256":sha(&q.output.join("inventory.json"))?,"scope":scope,"database_version":database_version.to_json(),"snapshot_sha256":sha(&snap)?,"database_sidecars":sidecars_before,"database_sidecars_after":sidecars_after,"database_wal_recovered":wal_recovered,"database_sidecars_changed_during_read":sidecars_changed,"database_snapshot_basis":if wal_recovered{"main_file_plus_wal_in_owned_copy"}else if sidecars_before.is_empty(){"main_file_only_no_sidecars"}else{"main_file_only_sidecars_unreadable_or_held"},"source_fact":source.fact(),"source_write":false,"rb_write":false,"owned_rehearsal_clone":owned_clone,"original_library_closed_gate":if owned_clone {"not_applicable_owned_clone_only"} else {"verified"},"production_accepted":false});
    save(&q.output.join("export-result.json"), &result)?;
    Ok(result)
}
fn lookup(t: &Value, table: &str, id: &Value) -> Option<Value> {
    t[table]
        .as_array()?
        .iter()
        .find(|r| r["ID"] == *id)
        .and_then(|r| r.get("Name"))
        .cloned()
}
fn observed(v: Value) -> inv::Observation {
    if v.is_null() {
        inv::Observation::unknown()
    } else {
        inv::Observation::known(v)
    }
}
fn projection(
    catalog: &Value,
    catalog_sha: &str,
    pin_media: bool,
    out: &Path,
) -> Result<(inv::Inventory, Value)> {
    let t = &catalog["tables"];
    let tracks = t["djmdContent"].as_array().context("content_table")?;
    ensure!(tracks.len() <= 10000, "library_limit_10000");
    let mut objects = vec![];
    let mut readable = vec![];
    let mut missing = vec![];
    let mut errors = vec![];
    let mut refs = BTreeMap::new();
    let mut paths = BTreeMap::<String, Vec<String>>::new();
    for (n, r) in tracks.iter().enumerate() {
        if r["rb_local_deleted"].as_i64().unwrap_or(0) != 0 {
            continue;
        }
        let id = r["ID"].as_str().context("content_ID")?;
        let uuid = r["UUID"].as_str().context("content_UUID")?;
        let path = r["FolderPath"].as_str().context("FolderPath")?;
        let object_ref = format!("rb-{id}-{uuid}");
        refs.insert(id.to_string(), object_ref.clone());
        paths
            .entry(path.replace('/', "\\").to_lowercase())
            .or_default()
            .push(id.into());
        let file = Path::new(path);
        let mut fact = Value::Null;
        if file.is_file() {
            readable.push(path.to_string());
            if pin_media {
                match ReadOnlyFile::open(file) {
                    Ok(p) => {
                        fact = p.fact();
                        p.check().map_err(|e| anyhow!(e))?;
                    }
                    Err(e) => errors.push(json!({"id":id,"path":path,"error":e})),
                }
            }
        } else {
            missing.push(json!({"id":id,"uuid":uuid,"path":path,"state":"missing"}));
        }
        let cues = t["djmdCue"].as_array().map(|rows| {
            rows.iter()
                .filter(|v| v["ContentID"] == r["ID"])
                .cloned()
                .collect::<Vec<_>>()
        });
        let grid = t["djmdBeatGrid"].as_array().map(|rows| {
            rows.iter()
                .filter(|v| v["ContentID"] == r["ID"])
                .cloned()
                .collect::<Vec<_>>()
        });
        let protected = inv::Protected {
            title: observed(r["Title"].clone()),
            artist: observed(lookup(t, "djmdArtist", &r["ArtistID"]).unwrap_or(Value::Null)),
            album: observed(lookup(t, "djmdAlbum", &r["AlbumID"]).unwrap_or(Value::Null)),
            genre: observed(lookup(t, "djmdGenre", &r["GenreID"]).unwrap_or(Value::Null)),
            version: inv::Observation::unknown(),
            manual_rating: observed(r["Rating"].clone()),
            notes: observed(r["Commnt"].clone()),
            cues: observed(cues.map(|v| json!(v)).unwrap_or(Value::Null)),
            grid: observed(grid.map(|v| json!(v)).unwrap_or(Value::Null)),
        };
        objects.push(inv::ObjectInput {object_ref:object_ref.clone(),source_namespace:format!("readonly_database:{}",catalog["database_sha256"].as_str().context("db_sha")?),canonical_file_path:path.into(),expected_before:inv::ExpectedBefore {size:fact["bytes"].as_u64(),mtime_ns:None,full_sha256:fact["sha256"].as_str().map(str::to_owned),file_identity:fact["file_id"].as_str().map(str::to_owned)},historical_track_id:Some(id.into()),historical_uuid:Some(uuid.into()),file_tags:inv::Observation::unknown(),library_protected:protected,source_assertions:json!({"database_record_observed":true,"catalog_sha256":catalog_sha,"original_row":r,"analysis_path":r["AnalysisDataPath"],"grid_external_analysis_not_decoded":true,"production_write_authority":false}),quality_observation:inv::Observation::unknown(),scanner_report_sha256:None,uncertainty:vec!["version_and_audio_quality_not_inferred_from_title_or_manual_stars".into(),"current_identity_write_authority_not_granted".into()]});
        save(
            &out.join(format!("inventory-progress-{n:05}.json")),
            &json!({"processed":n+1,"total":tracks.len(),"readable":readable.len(),"missing":missing.len(),"pin_errors":errors.len(),"id":id}),
        )?;
        // 逐首人话进度：与 `@session|` 同一约定，由桌面外壳逐行转发（同 cover_library）。
        // 数字来自刚写完的那条真实进度记录（这一首处理完才发），不是计时器；节流到每 64 首一次。
        if n == 0 || (n + 1) % 64 == 0 || n + 1 == tracks.len() {
            eprintln!(
                "@progress|library_tracks|{}|{}|读取曲目|正在读取曲目：{} / {} 首",
                n + 1,
                tracks.len(),
                n + 1,
                tracks.len()
            );
        }
    }
    let mut placements = vec![];
    if let Some(songs) = t["djmdSongPlaylist"].as_array() {
        for s in songs {
            let id = s["ContentID"].as_str().unwrap_or("");
            let playlist = s["PlaylistID"].as_str().context("playlist_ID")?;
            let object_refs = refs.get(id).cloned().into_iter().collect::<Vec<_>>();
            let state = if object_refs.is_empty() {
                inv::PlacementState::Missing
            } else {
                inv::PlacementState::Present
            };
            placements.push(inv::Placement {
                playlist_ref: playlist.into(),
                ordinal: s["TrackNo"].as_u64().context("playlist_track_no")?,
                object_refs,
                exact_version: inv::Observation::unknown(),
                state,
            });
        }
    }
    let snapshot = inv::SnapshotInput {
        schema: "mixtape.inventory-input.v1".into(),
        source_kind: inv::SourceKind::HistoricalExport,
        observed_at: Some(format!(
            "unix_seconds:{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs()
        )),
        version: Some("current_database_readonly_snapshot.1".into()),
        objects,
        placements,
        source_assertions: json!({"catalog_sha256":catalog_sha,"database_sha256":catalog["database_sha256"],"database":catalog["database"],"source_write":false,"rb_write":false,"manual_fields":"observed_this_snapshot_and_protected","identity":"snapshot_observation_no_write_authority"}),
    };
    let raw = serde_json::to_vec(&snapshot)?;
    let inventory = inv::parse_snapshot(&raw, &digest(&raw), inv::SourceKind::HistoricalExport)
        .map_err(|e| anyhow!(e))?;
    readable.sort();
    readable.dedup();
    let duplicates = paths
        .iter()
        .filter(|(_, v)| v.len() > 1)
        .map(|(k, v)| json!({"path":k,"ids":v}))
        .collect::<Vec<_>>();
    let scope = json!({"schema":"mixtape.declared-library-scope.v1","source":"current_configured_database_rows_only","catalog_sha256":catalog_sha,"total_content_rows":tracks.len(),"active_objects":inventory.objects.len(),"readable_unique_paths":readable,"missing":missing,"pin_errors":errors,"duplicate_path_identities":duplicates,"pin_media":pin_media,"full_library_audio_scan":"not_run","source_write":false});
    Ok((inventory, scope))
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Pilot {
    schema: String,
    owned_workdir: PathBuf,
    output: PathBuf,
    snapshot: PathBuf,
    snapshot_sha256: String,
    catalog: PathBuf,
    catalog_sha256: String,
    ffmpeg: PathBuf,
    ffmpeg_sha256: String,
    tracks: Vec<Cover>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    public_source_context: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_catalog: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    public_origin_authorization: Option<huaidj_identity_cover::public_source::origin::Seal>,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Cover {
    id: String,
    uuid: String,
    audio: PathBuf,
    audio_sha256: String,
    artwork: PathBuf,
    artwork_sha256: String,
    reviewed_identity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_record: Option<SourceRecordArtwork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_context: Option<Value>,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct SourceRecordArtwork {
    id: String,
    uuid: String,
    audio_sha256: String,
    image_path_before: String,
    artwork_root: PathBuf,
    artwork_sha256: String,
}
fn pilot(q: Pilot) -> Result<Value> {
    ensure!(
        matches!(
            q.schema.as_str(),
            "mixtape.isolated-cover-pilot-request.v1"
                | "mixtape.isolated-cover-pilot-request.v2"
                | "mixtape.isolated-cover-pilot-request.v3"
        ) && !q.tracks.is_empty()
            && q.tracks.len() <= 3,
        "pilot_scope"
    );
    if matches!(
        q.schema.as_str(),
        "mixtape.isolated-cover-pilot-request.v2" | "mixtape.isolated-cover-pilot-request.v3"
    ) || q.public_source_context.is_some()
        || q.public_origin_authorization.is_some()
        || q.source_catalog.is_some()
        || q.tracks.iter().any(|t| t.source_context.is_some())
    {
        huaidj_identity_cover::public_source::origin::verify_public_pilot(
            &q.owned_workdir,
            &serde_json::to_value(&q)?,
        )
        .map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
    }
    validate_owned_output(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    validate_owned_output(&q.owned_workdir, &q.snapshot).map_err(|e| anyhow!(e))?;
    ensure!(!q.snapshot.starts_with(&q.output), "snapshot_inside_output");
    no_journal(&q.snapshot)?;
    let db_pin = ReadOnlyFile::open(&q.snapshot).map_err(|e| anyhow!(e))?;
    ensure!(db_pin.fact()["sha256"] == q.snapshot_sha256, "snapshot_CAS");
    let (catalog_pin, cat) = bound(&q.catalog, &q.catalog_sha256)?;
    ensure!(
        cat["schema"] == "mixtape.database-catalog.v1"
            && cat["database_sha256"] == q.snapshot_sha256,
        "catalog_snapshot_binding"
    );
    let tool_pin = ReadOnlyFile::open(&q.ffmpeg).map_err(|e| anyhow!(e))?;
    ensure!(
        tool_pin.fact()["sha256"] == q.ffmpeg_sha256
            && q.ffmpeg_sha256
                == "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3",
        "untrusted_ffmpeg"
    );
    // 写入门：本 pilot 会写一份 rekordbox 格式的数据库副本。只有已验证家族
    // （rekordbox 6）放行；未验证版本明确拒绝，原因写给人看。
    let app_version = version::installed_app_version();
    let database_version = {
        let probe = open(&q.snapshot, false)?;
        version::require_write_verified(&probe, &app_version)?
    };
    let mut ids = BTreeSet::new();
    let mut pins = vec![];
    let mut pcm = vec![];
    let mut source_artwork_pins = vec![];
    for t in &q.tracks {
        ensure!(
            ids.insert(t.id.clone()) && reviewed_identity_valid(&t.reviewed_identity),
            "pilot_identity_review_required"
        );
        let a = ReadOnlyFile::open(&t.audio).map_err(|e| anyhow!(e))?;
        let art = ReadOnlyFile::open(&t.artwork).map_err(|e| anyhow!(e))?;
        ensure!(
            a.fact()["sha256"] == t.audio_sha256 && art.fact()["sha256"] == t.artwork_sha256,
            "pilot_file_CAS"
        );
        let rows = cat["tables"]["djmdContent"]
            .as_array()
            .context("catalog_tracks")?;
        let matches: Vec<_> = rows
            .iter()
            .filter(|r| {
                r["ID"] == t.id
                    && r["UUID"] == t.uuid
                    && r["FolderPath"].as_str().is_some_and(|p| {
                        p.replace('/', "\\")
                            .eq_ignore_ascii_case(&t.audio.to_string_lossy().replace('/', "\\"))
                    })
                    && r["rb_local_deleted"].as_i64().unwrap_or(0) == 0
            })
            .collect();
        ensure!(matches.len() == 1, "exact_database_identity_required");
        if let Some(source) = &t.source_record {
            ensure!(
                matches[0]["ImagePath"].is_null() || matches[0]["ImagePath"] == "",
                "source_record_branch_missing_target_only"
            );
            ensure!(
                source.id != t.id
                    && source.audio_sha256 == t.audio_sha256
                    && source.artwork_sha256 == t.artwork_sha256,
                "source_record_content_binding"
            );
            let source_rows: Vec<_> = rows
                .iter()
                .filter(|r| {
                    r["ID"] == source.id
                        && r["UUID"] == source.uuid
                        && r["rb_local_deleted"].as_i64().unwrap_or(0) == 0
                        && r["FolderPath"].as_str().is_some_and(|p| {
                            p.replace('/', "\\")
                                .eq_ignore_ascii_case(&t.audio.to_string_lossy().replace('/', "\\"))
                        })
                        && r["ImagePath"] == source.image_path_before
                })
                .collect();
            ensure!(
                source_rows.len() == 1 && !source.image_path_before.is_empty(),
                "source_record_exact_identity_required"
            );
            let relative = PathBuf::from(
                source
                    .image_path_before
                    .trim_start_matches(['/', '\\'])
                    .replace('/', "\\"),
            );
            ensure!(
                relative
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
                "source_artwork_relative_path_required"
            );
            let original =
                ReadOnlyFile::open(&source.artwork_root.join(relative)).map_err(|e| anyhow!(e))?;
            ensure!(
                original.fact()["sha256"] == t.artwork_sha256,
                "source_artwork_CAS"
            );
            source_artwork_pins.push(original);
        } else {
            ensure!(
                active_path_count(rows, &t.audio) == 1,
                "same_path_multiple_identities"
            );
        }
        pcm.push(huaidj_conversion_core::native::decoded_pcm_hash(
            &q.ffmpeg, &t.audio,
        )?);
        pins.push((a, art));
    }
    let _dir = declared_owned_dirs(&q.owned_workdir, &q.owned_workdir).map_err(|e| anyhow!(e))?;
    fs::create_dir(&q.output)?;
    let _output_pin = declared_owned_dirs(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    let mut lock = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(q.output.join("isolated-writer.lock"))?;
    write!(lock, "pid={}", std::process::id())?;
    lock.sync_all()?;
    let target = q.output.join("master.db");
    let backup = q.output.join("master.db.before.bak");
    fs::copy(&q.snapshot, &target)?;
    fs::copy(&q.snapshot, &backup)?;
    let before_conn = open(&target, false)?;
    let before = fingerprint(&before_conn, &BTreeSet::new())?;
    ensure!(before == cat["fingerprint"], "catalog_logical_CAS");
    let protected = fingerprint(&before_conn, &ids)?;
    drop(before_conn);
    // Validate a fresh restore before the first isolated database mutation.
    let restored = q.output.join("restore-before.db");
    fs::copy(&backup, &restored)?;
    ensure!(
        fingerprint(&open(&restored, false)?, &BTreeSet::new())? == before,
        "fresh_restore_validation"
    );
    let mut c = open(&target, true)?;
    if matches!(
        q.schema.as_str(),
        "mixtape.isolated-cover-pilot-request.v2" | "mixtape.isolated-cover-pilot-request.v3"
    ) {
        huaidj_identity_cover::public_source::origin::verify_public_pilot(
            &q.owned_workdir,
            &serde_json::to_value(&q)?,
        )
        .map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
    }
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(
        fingerprint(&tx, &BTreeSet::new())? == before,
        "pilot_before_commit_CAS"
    );
    let mut updates = vec![];
    for (i, t) in q.tracks.iter().enumerate() {
        let rel = format!("/huaidj-isolated-{}/{}", &q.catalog_sha256[..16], t.id);
        ensure!(t.id.bytes().all(|b| b.is_ascii_digit()), "unsafe_track_ID");
        let artdir = q.output.join("share").join(rel.trim_start_matches('/'));
        fs::create_dir_all(&artdir)?;
        let mut assets = vec![];
        for (name, scale) in [
            ("artwork.jpg", 800),
            ("artwork_m.jpg", 240),
            ("artwork_s.jpg", 80),
        ] {
            let file = artdir.join(name);
            let status = huaidj_conversion_core::subprocess::background(&q.ffmpeg)
                .args(["-hide_banner", "-nostdin", "-v", "error", "-xerror", "-i"])
                .arg(&t.artwork)
                .args([
                    "-vf",
                    &format!("scale={scale}:{scale}:force_original_aspect_ratio=decrease"),
                    "-frames:v",
                    "1",
                    "-n",
                ])
                .arg(&file)
                .status()?;
            ensure!(status.success(), "artwork_render_failed");
            assets.push(json!({"path":file,"sha256":sha(&file)?}));
        }
        let image = format!("{rel}/artwork.jpg");
        let changed = tx.execute(
            "UPDATE djmdContent SET ImagePath=?1 WHERE ID=?2 AND UUID=?3",
            rusqlite::params![image, t.id, t.uuid],
        )?;
        ensure!(changed == 1, "pilot_identity_update_count");
        updates.push(json!({"id":t.id,"uuid":t.uuid,"audio":t.audio,"source_sha256":t.audio_sha256,"artwork_source_sha256":t.artwork_sha256,"reviewed_identity":t.reviewed_identity,"source_record":t.source_record,"pcm_before_sha256":pcm[i],"new_ImagePath":image,"assets":assets}));
    }
    ensure!(
        fingerprint(&tx, &ids)? == protected,
        "protected_database_fields_changed"
    );
    for (a, art) in &pins {
        a.check().map_err(|e| anyhow!(e))?;
        art.check().map_err(|e| anyhow!(e))?;
    }
    db_pin.check().map_err(|e| anyhow!(e))?;
    catalog_pin.check().map_err(|e| anyhow!(e))?;
    tool_pin.check().map_err(|e| anyhow!(e))?;
    for original in &source_artwork_pins {
        original.check().map_err(|e| anyhow!(e))?;
    }
    if matches!(
        q.schema.as_str(),
        "mixtape.isolated-cover-pilot-request.v2" | "mixtape.isolated-cover-pilot-request.v3"
    ) {
        huaidj_identity_cover::public_source::origin::verify_public_pilot(
            &q.owned_workdir,
            &serde_json::to_value(&q)?,
        )
        .map_err(|e| anyhow!("{}:{}", e.reason, e.stage))?;
    }
    tx.commit()?;
    drop(c);
    let after = open(&target, false)?;
    ensure!(
        fingerprint(&after, &ids)? == protected,
        "independent_reopen_protected_readback"
    );
    for (i, t) in q.tracks.iter().enumerate() {
        let actual: String = after.query_row(
            "SELECT ImagePath FROM djmdContent WHERE ID=?1 AND UUID=?2",
            rusqlite::params![t.id, t.uuid],
            |r| r.get(0),
        )?;
        ensure!(updates[i]["new_ImagePath"] == actual, "ImagePath_readback");
        let after_pcm = huaidj_conversion_core::native::decoded_pcm_hash(&q.ffmpeg, &t.audio)?;
        ensure!(pcm[i] == after_pcm, "PCM_changed");
        updates[i]["pcm_after_sha256"] = json!(after_pcm);
        pins[i].0.check().map_err(|e| anyhow!(e))?;
        pins[i].1.check().map_err(|e| anyhow!(e))?;
    }
    let result = json!({"schema":"mixtape.isolated-cover-pilot-result.v1","status":"completed_isolated_only","source_snapshot":q.snapshot,"source_snapshot_sha256":q.snapshot_sha256,"output_database":target,"output_database_sha256":sha(&target)?,"backup":backup,"backup_sha256":sha(&backup)?,"restore":restored,"restore_sha256":sha(&restored)?,"restore_validated_before_write":true,"database_version":database_version.to_json(),"whole_database_before":before,"protected_database_before_and_after":protected,"allowed_changes":["djmdContent.ImagePath on exact approved IDs only"],"updates":updates,"single_writer_pid":std::process::id(),"original_audio_write":false,"source_database_write":false,"production_write":false,"rb_UI_accepted":false});
    save(&q.output.join("pilot-result.json"), &result)?;
    Ok(result)
}
pub fn cli(args: &[String]) -> (i32, Value) {
    let run = (|| -> Result<Value> {
        if args==["library","database","publisher-status","--json"] { return Ok(publisher::status()); }
        if args==["library","database","import-status","--json"] { return Ok(import::status()); }
        ensure!(
            args.len() == 6 && args[5] == "--json",
            "usage: library database export|schema|version|import-plan|import-rehearsal|import-apply|cover-pilot|cover-rehearsal-catalog|cover-rehearsal|cover-rehearsal-restore|cover-configured-preview|cover-configured-dry-run|cover-configured-restore|cover-configured-status|cover-configured-publish|cover-configured-publish-restore|cover-library-write REQUEST SHA --json; publisher-status|import-status --json"
        );
        if matches!(args[2].as_str(),"cover-configured-publish"|"cover-configured-publish-restore") { publisher::require_policy()?; }
        if args[2].as_str()=="import-apply" { import::require_policy()?; }
        ensure!(
            matches!(args[2].as_str(), "export" | "schema" | "version" | "import-plan" | "import-rehearsal" | "import-apply" | "cover-pilot" | "cover-rehearsal-catalog" | "cover-rehearsal" | "cover-rehearsal-restore" | "cover-configured-preview" | "cover-configured-dry-run" | "cover-configured-restore" | "cover-configured-status" | "cover-configured-publish" | "cover-configured-publish-restore" | "cover-library-write"),
            "production_database_write_not_supported"
        );
        // A new explicit publisher never changes the legacy apply rejection.
        let (pin, v) = bound(Path::new(&args[3]), &args[4])?;
        let result = match args[2].as_str() {
            "export" => export(serde_json::from_value(v)?)?,
            "schema" => schema_dump(serde_json::from_value(v)?)?,
            "version" => version::probe_request(serde_json::from_value(v)?)?,
            "cover-pilot" => pilot(serde_json::from_value(v)?)?,
            "cover-rehearsal-catalog" => owned_rehearsal_catalog(serde_json::from_value(v)?)?,
            "cover-rehearsal" => rehearsal::run(serde_json::from_value(v)?)?,
            "cover-rehearsal-restore" => rehearsal::restore_request(serde_json::from_value(v)?)?,
            "cover-configured-preview" => configured::preview(serde_json::from_value(v)?)?,
            "cover-configured-dry-run" => configured::dry_run(serde_json::from_value(v)?)?,
            "cover-configured-restore" => rehearsal::restore_request(serde_json::from_value(v)?)?,
            "cover-configured-status" => configured::status(serde_json::from_value(v)?)?,
            "cover-configured-publish" => publisher::publish(serde_json::from_value(v)?)?,
            "cover-configured-publish-restore" => publisher::restore(serde_json::from_value(v)?)?,
            "cover-library-write" => cover_library::write(serde_json::from_value(v)?)?,
            "import-plan" => import::plan_request(serde_json::from_value(v)?)?,
            "import-rehearsal" => import::rehearsal_request(serde_json::from_value(v)?)?,
            "import-apply" => import::apply_request(serde_json::from_value(v)?)?,
            _ => bail!("production_database_write_not_supported"),
        };
        pin.check().map_err(|e| anyhow!(e))?;
        Ok(result)
    })();
    match run {
        Ok(v) => (0, v),
        Err(e) => (
            if e.to_string()=="configured_cancel_requested"{5}else{2},
            json!({"schema":"mixtape.database-workflow-error.v1","status":if e.to_string()=="configured_cancel_requested"{"cancelled_before_shared_transaction"}else{"rejected"},"error":e.to_string(),"production_write":false,"side_effects":"inspect_owned_output_if_created"}),
        ),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_format_constant_preserves_decoded_key() {
        // Frozen digest of the previous public-format algorithm, not user credentials.
        assert_eq!(digest(format_key().unwrap().as_bytes()),
            "ff44e8729e6dfe792d4cef556e4cc1ed3f27225604ede12877a5a04a776c0665");
    }
    #[test]
    fn review_reserves_placeholder_after_purpose_serialization() {
        for value in [
            "preview_only_not_authorized; role=source_image",
            "  PREVIEW_ONLY_NOT_AUTHORIZED ; ROLE = front_reviewed  ",
            " ; role=source_image",
            "role=source_image",
            "preview_only_not_authorized; role=source_image; role=source_image",
        ] {
            assert!(
                !reviewed_identity_valid(value),
                "accepted unreviewed value: {value}"
            );
        }
    }
    #[test]
    fn preview_sentinel_is_not_an_identity_review() {
        assert!(!reviewed_identity_valid(""));
        assert!(!reviewed_identity_valid(" preview_only_not_authorized "));
        assert!(!reviewed_identity_valid("PREVIEW_ONLY_NOT_AUTHORIZED"));
        assert!(reviewed_identity_valid(
            "exact same audio source image; isolated only"
        ));
    }
    #[test]
    fn artwork_writer_rejects_same_path_with_other_id_and_slash_case_spelling() {
        let rows = vec![
            json!({"ID":"1","FolderPath":"D:/Music/One.wav","rb_local_deleted":0}),
            json!({"ID":"2","FolderPath":"d:\\music\\one.WAV","rb_local_deleted":0}),
        ];
        assert_eq!(active_path_count(&rows, Path::new("D:/Music/One.wav")), 2);
        let mut deleted = rows.clone();
        deleted[1]["rb_local_deleted"] = json!(1);
        assert_eq!(
            active_path_count(&deleted, Path::new("D:/Music/One.wav")),
            1
        );
    }
    #[test]
    fn production_dispatch_is_rejected_before_input_reads() {
        let (c, v) =
            cli(&["library", "database", "apply", "missing", "sha", "--json"].map(str::to_owned));
        assert_eq!(c, 2);
        assert_eq!(v["production_write"], false);
        assert_eq!(v["error"], "production_database_write_not_supported");
    }
    #[test]
    fn protected_fingerprint_detects_rating_notes_and_relationship_edits() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE djmdContent(ID TEXT,UUID TEXT,ImagePath TEXT,Rating INTEGER,Commnt TEXT);CREATE TABLE djmdSongPlaylist(ID TEXT,ContentID TEXT,TrackNo INTEGER);INSERT INTO djmdContent VALUES('1','u','old',4,'manual');INSERT INTO djmdSongPlaylist VALUES('p','1',1)").unwrap();
        let ids = BTreeSet::from(["1".into()]);
        let original = fingerprint(&c, &ids).unwrap();
        c.execute("UPDATE djmdContent SET ImagePath='new'", [])
            .unwrap();
        assert_eq!(original, fingerprint(&c, &ids).unwrap());
        c.execute("UPDATE djmdContent SET Rating=3", []).unwrap();
        assert_ne!(original, fingerprint(&c, &ids).unwrap());
        c.execute("UPDATE djmdContent SET Rating=4,Commnt='overwritten'", [])
            .unwrap();
        assert_ne!(original, fingerprint(&c, &ids).unwrap());
        c.execute("UPDATE djmdContent SET Commnt='manual'", [])
            .unwrap();
        c.execute("UPDATE djmdSongPlaylist SET TrackNo=2", [])
            .unwrap();
        assert_ne!(original, fingerprint(&c, &ids).unwrap());
    }
    #[test]
    fn unknown_blob_float_and_schema_are_bound() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE unknown(x BLOB,y REAL);INSERT INTO unknown VALUES(x'0102',1.2)",
        )
        .unwrap();
        let original = fingerprint(&c, &BTreeSet::new()).unwrap();
        c.execute("UPDATE unknown SET x=x'0103'", []).unwrap();
        assert_ne!(original, fingerprint(&c, &BTreeSet::new()).unwrap());
    }
}
