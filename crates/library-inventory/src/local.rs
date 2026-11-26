//! Explicit local-file/root inventory; read pins and real tags, no inferred RB fields.
use super::*;
use huaidj_audio_prepare::{own_dirs, validate_owned_output, ReadOnlyFile};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema: String,
    pub sources: Vec<PathBuf>,
    pub roots: Vec<PathBuf>,
    pub max_files: usize,
    pub cancel_marker: Option<PathBuf>,
}
fn write(p: &Path, v: &impl Serialize) -> Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .map_err(|e| e.to_string())?;
    f.write_all(&serde_json::to_vec(v).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())
}
pub fn enumerate(q: &Request) -> Result<Vec<PathBuf>> {
    require(
        q.schema == "mixtape.local-inventory-request.v1"
            && q.max_files > 0
            && q.max_files <= MAX_OBJECTS
            && q.sources.len() <= MAX_OBJECTS
            && q.roots.len() <= 32
            && (!q.sources.is_empty() || !q.roots.is_empty()),
        "invalid_local_inventory_request",
    )?;
    let mut files = BTreeMap::new();
    let add = |p: PathBuf, files: &mut BTreeMap<String, PathBuf>| -> Result<()> {
        huaidj_identity_cover::source_index::local_absolute(&p)?;
        require(
            path_ok(&p.to_string_lossy()),
            "ordinary_local_path_required",
        )?;
        files
            .entry(p.to_string_lossy().replace('/', "\\").to_lowercase())
            .or_insert(p);
        require(files.len() <= q.max_files, "inventory_scope_limit")
    };
    for p in &q.sources {
        add(p.clone(), &mut files)?;
    }
    let mut dirs = q.roots.clone();
    let mut seen = BTreeSet::new();
    while let Some(p) = dirs.pop() {
        if q.cancel_marker.as_ref().is_some_and(|m| m.exists()) {
            break;
        }
        huaidj_identity_cover::source_index::local_absolute(&p)?;
        require(
            path_ok(&p.to_string_lossy()),
            "ordinary_local_root_required",
        )?;
        let key = p.to_string_lossy().replace('/', "\\").to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        require(seen.len() <= 100000, "inventory_directory_limit")?;
        for e in fs::read_dir(&p).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let f = e.file_type().map_err(|e| e.to_string())?;
            huaidj_identity_cover::source_index::no_links(&e.path())?;
            if f.is_dir() {
                dirs.push(e.path());
            } else if f.is_file()
                && e.path()
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| {
                        matches!(
                            s.to_lowercase().as_str(),
                            "wav" | "flac" | "mp3" | "m4a" | "aac" | "ncm" | "aiff" | "aif" | "ogg" | "opus" | "wma" | "wv" | "caf" | "ape"
                        ) || huaidj_conversion_core::dj_unpack::is_encrypted_extension(s)
                    })
            {
                add(e.path(), &mut files)?;
            }
        }
    }
    Ok(files.into_values().collect())
}
pub fn run(q: &Request, tools_path: &Path, tools_sha: &str, out: &Path) -> Result<(i32, Value)> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    validate_owned_output(&cwd, out)?;
    require(!out.exists(), "inventory_output_exists")?;
    if let Some(m) = &q.cancel_marker {
        require(
            m.starts_with(&cwd) && !m.starts_with(out),
            "inventory_marker_scope",
        )?;
        huaidj_identity_cover::source_index::local_absolute(m)?;
    }
    let tools = ReadOnlyFile::open(tools_path)?;
    require(
        tools.fact()["sha256"] == tools_sha.to_lowercase(),
        "inventory_tools_sha",
    )?;
    let t = tools.json()?;
    let fp = Path::new(
        t["conversion_ffmpeg"]["path"]
            .as_str()
            .ok_or("inventory_ffmpeg_path")?,
    );
    let ff = ReadOnlyFile::open(fp)?;
    require(
        t["schema"] == "mixtape.audio-prepare-tools.v2"
            && ff.fact()["sha256"] == t["conversion_ffmpeg"]["sha256"]
            && ff.fact()["sha256"]
                == "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3",
        "inventory_untrusted_ffmpeg",
    )?;
    let files = enumerate(q)?;
    let _dirs = own_dirs(out.parent().ok_or("inventory_parent")?)?;
    fs::create_dir(out).map_err(|e| e.to_string())?;
    write(&out.join("request.json"), q)?;
    let mut objects = Vec::new();
    let mut errors = Vec::new();
    let mut cancelled = false;
    let mut object_bytes = 0usize;
    for p in &files {
        if q.cancel_marker.as_ref().is_some_and(|m| m.exists()) {
            cancelled = true;
            break;
        }
        let got = (|| -> Result<ObjectInput> {
            let pin = ReadOnlyFile::open(p)?;
            let before = pin.fact();
            let meta = fs::metadata(p).map_err(|e| e.to_string())?;
            let mtime_ns = meta
                .modified()
                .map_err(|e| e.to_string())?
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|d| u64::try_from(d.as_nanos()).ok());
            let (tags, assertions) = if p
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("ncm"))
            {
                let mut f = huaidj_identity_cover::source_index::read_lease(p)?;
                let n = huaidj_identity_cover::inspect_ncm(&mut f, meta.len())?;
                let mut tags = BTreeMap::new();
                for (k, v) in [
                    ("title", n.metadata.title),
                    ("album", n.metadata.album),
                    ("version", n.metadata.version),
                ] {
                    if let Some(v) = v {
                        tags.insert(k.to_owned(), v);
                    }
                }
                if !n.metadata.artists.is_empty() {
                    tags.insert("artist".into(), n.metadata.artists.join(" / "));
                }
                (
                    tags,
                    json!({"source":"NCM header metadata only","ncm_metadata_status":n.metadata_status,"cover_status":n.status,"netease_music_id":n.metadata.music_id,"decoded_codec":"not_read","audio_decode":"not_run"}),
                )
            } else if let Some(kind)=huaidj_conversion_core::dj_unpack::kind(p).map_err(|e|e.to_string())? {
                // Preview remains read-only: do not decrypt or invent codec/quality facts.
                (BTreeMap::new(),json!({"source":"encrypted_container_observation","container":kind,"decoded_codec":"not_read","audio_decode":"not_run"}))
            } else {
                (
                    huaidj_conversion_core::metadata::read(fp, p, true)
                        .map_err(|e| e.to_string())?,
                    json!({"source":"actual_local_file_tags","audio_decode":"not_run"}),
                )
            };
            require(
                tags.len() <= 256 && tags.values().all(|v| v.len() <= 65536),
                "inventory_tag_limit",
            )?;
            pin.check()?;
            Ok(ObjectInput {
                object_ref: format!("local-{}", hash(p.to_string_lossy().as_bytes())),
                source_namespace: "local_file_read".into(),
                canonical_file_path: p.to_string_lossy().into_owned(),
                expected_before: ExpectedBefore {
                    size: before["bytes"].as_u64(),
                    mtime_ns,
                    full_sha256: before["sha256"].as_str().map(str::to_owned),
                    file_identity: before["file_id"].as_str().map(str::to_owned),
                },
                historical_track_id: None,
                historical_uuid: None,
                file_tags: Observation::known(json!(tags)),
                library_protected: Protected::unknown(),
                source_assertions: assertions,
                quality_observation: Observation::unknown(),
                scanner_report_sha256: None,
                uncertainty: vec![
                    "RB identity/manual fields not observed".into(),
                    "quality and authenticity not established by metadata".into(),
                ],
            })
        })();
        match got {
            Ok(o) => {
                let n = serde_json::to_vec(&o).map_err(|e| e.to_string())?.len();
                if object_bytes + n > 24 * 1024 * 1024 {
                    errors.push(json!({"path":p,"error":"inventory_document_limit; select a smaller scope","state":"not_included"}));
                } else {
                    object_bytes += n;
                    objects.push(o);
                }
            }
            Err(e) => errors.push(json!({"path":p,"error":e,"state":"unreadable_or_rejected"})),
        }
        write(
            &out.join(format!("item-{}.json", objects.len() + errors.len() - 1)),
            &json!({"objects_processed":objects.len(),"errors":errors.len(),"last_path":p,"last_object":objects.last(),"last_error":errors.last()}),
        )?;
    }
    if q.cancel_marker.as_ref().is_some_and(|m| m.exists()) {
        cancelled = true;
    }
    let snapshot = SnapshotInput {
        schema: "mixtape.inventory-input.v1".into(),
        source_kind: SourceKind::LocalFileRead,
        observed_at: Some(format!(
            "unix_seconds:{}",
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_secs()
        )),
        version: Some("0.5.6-local-tags.1".into()),
        objects,
        placements: vec![],
        source_assertions: json!({"source_write":false,"rb_read":false,"private_audio_network":false,"explicit_sources":q.sources,"explicit_roots":q.roots,"tools_sha256":tools_sha,"conversion_ffmpeg_sha256":ff.fact()["sha256"]}),
    };
    let raw = serde_json::to_vec(&snapshot).map_err(|e| e.to_string())?;
    write(&out.join("snapshot.json"), &snapshot)?;
    let inventory = if snapshot.objects.is_empty() {
        None
    } else {
        Some(parse_snapshot(
            &raw,
            &hash(&raw),
            SourceKind::LocalFileRead,
        )?)
    };
    if let Some(i) = &inventory {
        write(&out.join("inventory.json"), i)?;
    }
    tools.check()?;
    ff.check()?;
    let code = if cancelled {
        5
    } else if errors.is_empty() && inventory.is_some() {
        0
    } else {
        4
    };
    let result = json!({"schema":"mixtape.local-inventory-result.v1","version":"0.5.6-local-tags.1","status":if cancelled{"cancelled"}else if code==0{"completed"}else{"partial_or_empty"},"exit_code":code,"inventory_path":inventory.as_ref().map(|_|out.join("inventory.json")),"inventory_document_sha256":inventory.as_ref().map(|i|hash(&serde_json::to_vec(i).unwrap())),"snapshot_sha256":hash(&raw),"objects":snapshot.objects.len(),"requested_files":files.len(),"errors":errors,"can_write":false,"source_write":false,"rb_write":false,"network":"not_run"});
    write(&out.join("result.json"), &result)?;
    Ok((code, result))
}
pub fn cli(args: &[String]) -> (i32, Value) {
    let work = (|| -> Result<(i32, Value)> {
        require(
            args.len() == 7 && args[6] == "--json",
            "inventory local ABS_REQUEST SHA ABS_TOOLS SHA ABS_NEW_DIR --json",
        )?;
        let req = ReadOnlyFile::open(Path::new(&args[1]))?;
        require(
            req.fact()["sha256"] == args[2].to_lowercase(),
            "inventory_request_sha",
        )?;
        let q: Request =
            serde_json::from_slice(&req.raw_limit(4 * 1024 * 1024)?).map_err(|e| e.to_string())?;
        let result = run(&q, Path::new(&args[3]), &args[4], Path::new(&args[5]))?;
        req.check()?;
        Ok(result)
    })();
    work.unwrap_or_else(|e| {
        (
            2,
            json!({"status":"rejected","error":e,"source_write":false,"rb_write":false}),
        )
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_scope_deduplicates_paths_without_merging_same_song_files() {
        let q = Request {
            schema: "mixtape.local-inventory-request.v1".into(),
            sources: vec![
                PathBuf::from(r"C:\one.wav"),
                PathBuf::from(r"C:\one.wav"),
                PathBuf::from(r"C:\other.wav"),
            ],
            roots: vec![],
            max_files: 100,
            cancel_marker: None,
        };
        assert_eq!(enumerate(&q).unwrap().len(), 2);
        let q = Request { max_files: 1, ..q };
        assert!(enumerate(&q).is_err());
    }
}
