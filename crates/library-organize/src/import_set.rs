//! Rekordbox import-set collection: verified prepared outputs become one import folder plus the
//! manifest the importer reads. Rust replacement for the audit-period Python helpers
//! `tools/collect_import_set.py` and `tools/embed_missing_covers.py`.
//!
//! Every input is a saved, SHA-bound document: each playlist names a completed batch run whose
//! result was verified by the shared batch workflow, and the manifest keeps the historical
//! `huaidj.rekordbox-import-manifest.v1` schema the importer already reads. Nothing outside the
//! declared manifest root is written; the original library, rekordbox and the source runs are
//! read-only. Cover completion writes a new copy first and publishes it only after the decoded
//! audio of the old and new file hash equal and the embedded picture hashes equal the retained
//! cover image.
use huaidj_audio_check_native::{run_process, ProcessPolicy};
use huaidj_audio_prepare::{own_dirs, ReadOnlyFile};
use huaidj_batch_workflow::{file_hash, save, verify_run};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

type Result<T> = std::result::Result<T, String>;
const REQUEST_SCHEMA: &str = "mixtape.import-set-request.v1";
const PLAN_SCHEMA: &str = "mixtape.import-set-plan.v1";
const MANIFEST_SCHEMA: &str = "huaidj.rekordbox-import-manifest.v1";
const STATUS_SCHEMA: &str = "mixtape.import-set-status.v1";
const TOOLS_SCHEMA: &str = "mixtape.audio-prepare-tools.v2";
/// The only media executables this command launches; same pins the health scanner accepts.
const PINNED_FFMPEG: &str = "05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740";
const PINNED_FFPROBE: &str = "51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b";
const MAX_DOCUMENT: u64 = 32 * 1024 * 1024;
/// `ReadOnlyFile::raw_limit` refuses anything above 32 MiB, which the manifest is far below.
const MAX_MANIFEST: u64 = MAX_DOCUMENT;
const MAX_PROBE_STDOUT: usize = 4 * 1024 * 1024;
const MAX_STREAMS: usize = 64;
const USAGE: &str = "usage: library import-set plan REQUEST SHA NEW_PLAN_DIR --json (NEW_PLAN_DIR must be a new directory inside the request's manifest_root; the plan also prints a read-only new/reuse precheck with basis=read_only_precheck, saved as reuse-precheck.json next to plan.json) | library import-set apply PLAN_DIR SHA --tools TOOLS --tools-sha256 SHA --json | library import-set status MANIFEST SHA --json";

fn require(v: bool, e: &str) -> Result<()> {
    if v {
        Ok(())
    } else {
        Err(e.into())
    }
}
fn s<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(|| format!("missing {k}"))
}
fn p(v: &Value, k: &str) -> Result<PathBuf> {
    Ok(PathBuf::from(s(v, k)?))
}
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
fn bound(path: &Path, sha: &str) -> Result<(ReadOnlyFile, Value)> {
    require(path.is_absolute(), "import_set_document_absolute")?;
    let pin = ReadOnlyFile::open(path)?;
    require(pin.fact()["sha256"] == sha.to_lowercase(), "import_set_document_sha")?;
    let v = serde_json::from_slice(&pin.raw_limit(MAX_DOCUMENT)?).map_err(|e| e.to_string())?;
    Ok((pin, v))
}
fn is_sha256(v: &str) -> bool {
    v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit())
}
fn part_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".import-set.part");
    target.with_file_name(name)
}
/// Ordinary single-component folder name; the target must never escape the manifest root.
fn safe_folder(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or_default().to_uppercase();
    !name.is_empty()
        && name.chars().count() <= 64
        && !name.starts_with(['.', ' '])
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c < ' ' || "<>:\"/\\|?*".contains(c))
        && !matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Playlist {
    name: String,
    source_run: PathBuf,
    result_sha256: String,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: String,
    manifest_root: PathBuf,
    playlists: Vec<Playlist>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cancel_marker: Option<PathBuf>,
}
#[derive(Deserialize)]
struct ToolPin {
    path: PathBuf,
    sha256: String,
}
#[derive(Deserialize)]
struct MediaTools {
    schema: String,
    scan_ffmpeg: ToolPin,
    scan_ffprobe: ToolPin,
}
struct PinnedTool {
    path: PathBuf,
    sha256: String,
}

fn check_request(q: &Request) -> Result<()> {
    require(q.schema == REQUEST_SCHEMA, "import_set_request_schema")?;
    require(
        !q.playlists.is_empty() && q.playlists.len() <= 32,
        "import_set_playlist_limit",
    )?;
    require(
        q.manifest_root.is_absolute() && q.manifest_root.parent().is_some(),
        "import_set_manifest_root",
    )?;
    let mut names = BTreeSet::new();
    for pl in &q.playlists {
        require(safe_folder(&pl.name), "import_set_playlist_name")?;
        require(
            names.insert(pl.name.to_lowercase()),
            "import_set_duplicate_playlist",
        )?;
        require(is_sha256(&pl.result_sha256), "import_set_result_sha")?;
        require(pl.source_run.is_absolute(), "import_set_source_run")?;
        let target = q.manifest_root.join(&pl.name);
        require(
            !target.starts_with(&pl.source_run) && !pl.source_run.starts_with(&target),
            "import_set_source_overlap",
        )?;
    }
    if let Some(m) = &q.cancel_marker {
        require(
            m.is_absolute() && m.starts_with(&q.manifest_root),
            "import_set_cancel_scope",
        )?;
        huaidj_identity_cover::source_index::no_links(m)?;
    }
    Ok(())
}

fn media_tools(path: &Path, sha: &str) -> Result<(MediaTools, PinnedTool, PinnedTool)> {
    let (pin, v) = bound(path, sha)?;
    let tools: MediaTools = serde_json::from_value(v).map_err(|e| e.to_string())?;
    require(tools.schema == TOOLS_SCHEMA, "import_set_tools_schema")?;
    require(
        tools.scan_ffmpeg.sha256.to_lowercase() == PINNED_FFMPEG
            && tools.scan_ffprobe.sha256.to_lowercase() == PINNED_FFPROBE
            && tools.scan_ffmpeg.path.is_absolute()
            && tools.scan_ffprobe.path.is_absolute()
            && tools.scan_ffmpeg.path.parent() == tools.scan_ffprobe.path.parent(),
        "untrusted_import_set_tools",
    )?;
    let mut held = Vec::new();
    for spec in [&tools.scan_ffmpeg, &tools.scan_ffprobe] {
        let file = ReadOnlyFile::open(&spec.path)?;
        require(
            file.fact()["sha256"] == spec.sha256.to_lowercase(),
            "import_set_tool_sha",
        )?;
        held.push(file);
    }
    pin.check()?;
    for f in &held {
        f.check()?;
    }
    drop(held);
    Ok((
        tools.clone_paths(),
        PinnedTool {
            path: tools.scan_ffmpeg.path.clone(),
            sha256: tools.scan_ffmpeg.sha256.to_lowercase(),
        },
        PinnedTool {
            path: tools.scan_ffprobe.path.clone(),
            sha256: tools.scan_ffprobe.sha256.to_lowercase(),
        },
    ))
}
impl MediaTools {
    fn clone_paths(&self) -> MediaTools {
        MediaTools {
            schema: self.schema.clone(),
            scan_ffmpeg: ToolPin {
                path: self.scan_ffmpeg.path.clone(),
                sha256: self.scan_ffmpeg.sha256.to_lowercase(),
            },
            scan_ffprobe: ToolPin {
                path: self.scan_ffprobe.path.clone(),
                sha256: self.scan_ffprobe.sha256.to_lowercase(),
            },
        }
    }
}

/// Retained cover identity recorded in the saved cover check; a missing value stays unknown.
fn retained_image_sha(document: &Value, document_sha: &str) -> Result<Value> {
    let path = PathBuf::from(document.as_str().ok_or("import_set_cover_document")?);
    let (pin, v) = bound(&path, document_sha)?;
    let sha = v["local_artwork"]["retained"]["sha256"].clone();
    pin.check()?;
    match sha.as_str() {
        Some(x) if is_sha256(x) => Ok(json!(x.to_lowercase())),
        _ => Ok(Value::Null),
    }
}

/// How an already-observed target path classifies for publishing.
///
/// The plan-time read-only precheck and the apply-time publisher both go through
/// [`target_state`]; this is the only place the reuse decision lives, so the plan's
/// predicted new/reuse counts cannot drift from what `apply` actually does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetState {
    /// No target yet: apply copies the verified source (counted as new).
    New,
    /// Target bytes equal the source: apply reuses it without touching media.
    ReuseExact,
    /// A cover embed is planned with a retained image and the target differs: apply
    /// still verifies the decoded audio and the embedded picture before reusing.
    ReuseEmbedPending,
    /// Existing target differs and no reuse path applies: apply refuses the item.
    Conflict,
}
impl TargetState {
    fn as_str(self) -> &'static str {
        match self {
            TargetState::New => "new",
            TargetState::ReuseExact => "reuse_exact",
            TargetState::ReuseEmbedPending => "reuse_embed_pending",
            TargetState::Conflict => "conflict",
        }
    }
}

/// The single reuse predicate. `existing` is the target's observed SHA-256, or `None`
/// when the target does not exist. `apply` observes it through `ReadOnlyFile` (which
/// additionally enforces the ordinary single-link gate); the plan precheck observes the
/// same bytes through [`observe_target_sha`] and never writes anything.
fn target_state(item: &Value, existing: Option<&str>) -> TargetState {
    let want = item["source"]["sha256"].as_str().unwrap_or_default();
    let Some(observed) = existing else {
        return TargetState::New;
    };
    if observed == want {
        return TargetState::ReuseExact;
    }
    let action = item["cover"]["action"].as_str().unwrap_or_default();
    if action == "embed" && item["cover"]["retained_sha256"].is_string() {
        return TargetState::ReuseEmbedPending;
    }
    TargetState::Conflict
}

/// Read-only target observation for the plan precheck: the current bytes hash, or `None`
/// when the target does not exist yet. Media is never decoded and nothing is written.
fn observe_target_sha(target: &Path) -> Result<Option<String>> {
    match fs::metadata(target) {
        Ok(m) if m.is_file() => Ok(Some(file_hash(target)?)),
        _ => Ok(None),
    }
}

fn planned_item(r: &Value, target_dir: &Path, exit_code: Option<i64>) -> Result<Value> {
    let ordinal = r["ordinal"].as_u64().ok_or("import_set_ordinal")?;
    let output = &r["output"];
    let source = p(output, "path")?;
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("import_set_source_name")?;
    let target = target_dir.join(format!("{ordinal:03} {name}"));
    require(
        target.to_string_lossy().encode_utf16().count() < 240,
        "import_set_target_path_too_long",
    )?;
    let cover = &r["cover"];
    let state = s(cover, "state")?;
    let mut retained = Value::Null;
    let mut action = "keep";
    let mut reason = Value::Null;
    if state == "retained_only_missing_embedded" {
        retained = retained_image_sha(&cover["document"], s(cover, "sha256")?)?;
        // ID3 APIC embedding is an MP3 write; every other container needs its own protocol
        // (the audit-period helper was MP3-only for the same reason).
        if !retained.is_string() {
            action = "unavailable";
            reason = json!("no_recorded_retained_cover_image");
        } else if target
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("mp3"))
        {
            action = "embed";
        } else {
            action = "unavailable";
            reason = json!("cover_embedding_supported_for_mp3_only");
        }
    }
    Ok(json!({
        "ordinal": ordinal,
        "state": "planned",
        "exit_code": exit_code,
        "source": {"path": source, "sha256": output["sha256"], "bytes": output["bytes"]},
        "target": target,
        "cover": {
            "state": state,
            "document": cover["document"],
            "document_sha256": cover["sha256"],
            "retained_sha256": retained,
            "action": action,
            "unavailable_reason": reason,
        },
    }))
}

/// Batch receipt used for one playlist.
///
/// `verify_run` replays the whole saved protocol, but it also re-validates the scanner
/// build against the compiled whitelist. Historical runs made by an earlier build of the
/// same scanner version are not on that whitelist, so the strongest replay refuses them.
/// For those runs only the result document is bound by SHA and every recorded output plus
/// cover binding is re-derived from the files; the mode is recorded, never implied.
enum Receipt {
    FullReplay,
    ShaBoundOutputs(String),
}
impl Receipt {
    fn mode(&self) -> &'static str {
        match self {
            Receipt::FullReplay => "full_batch_replay",
            Receipt::ShaBoundOutputs(_) => "sha_bound_outputs_untrusted_scanner_build",
        }
    }
    fn note(&self, q: &Playlist) -> Result<Value> {
        Ok(match self {
            Receipt::FullReplay => json!({
                "mode": self.mode(),
                "result_sha256": q.result_sha256,
            }),
            Receipt::ShaBoundOutputs(tools) => json!({
                "mode": self.mode(),
                "reason": "scanner build of this run is not in the compiled trusted whitelist",
                "scanner_tools": tools,
                "result_sha256": q.result_sha256,
            }),
        })
    }
}

fn sha_bound_outputs(q: &Playlist) -> Result<(Value, Vec<Value>)> {
    let (pin, r) = bound(&q.source_run.join("batch-result.json"), &q.result_sha256)?;
    require(
        r["schema"] == "mixtape.batch-result.v1"
            && r["status"] == "completed"
            && r["source_write"] == false
            && r["rb_write"] == false
            && r["library_write"] == false
            && p(&r, "run")? == q.source_run,
        "import_set_batch_result_contract",
    )?;
    let mut ready = Vec::new();
    for row in r["items"].as_array().ok_or("import_set_batch_items")? {
        let ordinal = row["ordinal"].as_u64().ok_or("import_set_ordinal")?;
        if row["ready"].is_null() {
            continue;
        }
        let fact = row["ready"].clone();
        let output = p(&fact, "path")?;
        let out = ReadOnlyFile::open(&output)?;
        require(
            out.fact()["sha256"] == fact["sha256"] && out.fact()["bytes"] == fact["bytes"],
            "import_set_batch_output_drift",
        )?;
        let (cover_pin, cover) = bound(
            &p(&row["cover"], "document")?,
            s(&row["cover"], "sha256")?,
        )?;
        require(
            cover["output_fact"] == fact && cover["state"] == row["cover"]["state"],
            "import_set_cover_binding",
        )?;
        let observed = huaidj_conversion_core::native::inspect_local_artwork(&output)
            .map_err(|e| e.to_string())?;
        require(
            observed == cover["local_artwork"],
            "import_set_cover_observation_drift",
        )?;
        out.check()?;
        cover_pin.check()?;
        ready.push(json!({
            "ordinal": ordinal,
            "object_ref": row["object_ref"],
            "source": row["source"],
            "output": fact,
            "cover": row["cover"],
        }));
    }
    pin.check()?;
    Ok((r, ready))
}

fn playlist_receipt(q: &Playlist) -> Result<(Value, Vec<Value>, Receipt)> {
    match verify_run(&q.source_run, &q.result_sha256) {
        Ok(b) => Ok((b.result.clone(), b.ready.clone(), Receipt::FullReplay)),
        Err(e) if e == "untrusted_scanner_manifest_pair" => {
            let (tools_sha, scanner_sha) = match ReadOnlyFile::open(&q.source_run.join("tools.json"))
            {
                Ok(p) => {
                    let v = serde_json::from_slice::<Value>(&p.raw_limit(64 * 1024)?)
                        .map_err(|e| e.to_string())?;
                    (
                        p.fact()["sha256"].clone(),
                        v["scanner"]["sha256"].clone(),
                    )
                }
                Err(_) => (Value::Null, Value::Null),
            };
            let (result, ready) = sha_bound_outputs(q)?;
            Ok((
                result,
                ready,
                Receipt::ShaBoundOutputs(
                    json!({"tools_sha256": tools_sha, "scanner_sha256": scanner_sha}).to_string(),
                ),
            ))
        }
        Err(e) => Err(e),
    }
}

/// Deterministic plan: replayed by `apply` before any write, so a stale or edited plan is refused.
fn build_plan(q: &Request) -> Result<Value> {
    check_request(q)?;
    let mut playlists = Vec::new();
    let mut items_total = 0usize;
    let mut embeds = 0usize;
    for pl in &q.playlists {
        let (result, ready_rows, receipt) = playlist_receipt(pl)?;
        let target_dir = q.manifest_root.join(&pl.name);
        let exits: BTreeMap<u64, i64> = result["items"]
            .as_array()
            .ok_or("import_set_batch_items")?
            .iter()
            .filter_map(|row| Some((row["ordinal"].as_u64()?, row["exit_code"].as_i64()?)))
            .collect();
        let ready: BTreeMap<u64, &Value> = ready_rows
            .iter()
            .filter_map(|r| r["ordinal"].as_u64().map(|o| (o, r)))
            .collect();
        let mut items = Vec::new();
        for row in result["items"].as_array().ok_or("import_set_batch_items")? {
            let ordinal = row["ordinal"].as_u64().ok_or("import_set_ordinal")?;
            match ready.get(&ordinal) {
                Some(r) => {
                    let item = planned_item(r, &target_dir, exits.get(&ordinal).copied())?;
                    if item["cover"]["action"] == "embed" {
                        embeds += 1;
                    }
                    items.push(item);
                }
                None => items.push(json!({
                    "ordinal": ordinal,
                    "state": "no_output",
                    "exit_code": row["exit_code"],
                    "error": row["error"],
                })),
            }
        }
        items_total += items.len();
        playlists.push(json!({
            "name": pl.name,
            "source_run": pl.source_run,
            "result_sha256": pl.result_sha256,
            "receipt": receipt.note(pl)?,
            "target_dir": target_dir,
            "count": items.len(),
            "items": items,
        }));
    }
    Ok(json!({
        "schema": PLAN_SCHEMA,
        "request": q,
        "playlists": playlists,
        "item_count": items_total,
        "cover_embeds_planned": embeds,
        "source_write": false,
        "rb_write": false,
        "library_write": false,
    }))
}

fn cancelled(marker: &Option<PathBuf>) -> Result<bool> {
    if let Some(m) = marker {
        huaidj_identity_cover::source_index::no_links(m)?;
        if m.exists() {
            ReadOnlyFile::open(m)?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Read-only plan-time projection of the apply publish decision (Q24/M7).
///
/// Every planned item is classified with the same [`target_state`] predicate `apply` uses,
/// so the predicted new-vs-reuse counts cannot be a second interpretation. What the
/// precheck deliberately skips is media work: `reuse_embed_pending` items still get their
/// decoded-audio and embedded-picture verification inside `apply`, and a target that only
/// the apply-time ordinary/single-link gate would refuse is reported here by its bytes.
/// Nothing is written and no database is touched; the full result is saved as
/// `reuse-precheck.json` beside `plan.json`.
fn reuse_precheck(plan: &Value) -> Result<Value> {
    let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut playlists = Vec::new();
    for pl in plan["playlists"].as_array().ok_or("import_set_playlists")? {
        let mut rows = Vec::new();
        let mut pl_counts: BTreeMap<&'static str, u64> = BTreeMap::new();
        for item in pl["items"].as_array().ok_or("import_set_items")? {
            if item["state"] != "planned" {
                continue;
            }
            let target = p(item, "target")?;
            let observed = observe_target_sha(&target)?;
            let state = target_state(item, observed.as_deref());
            *counts.entry(state.as_str()).or_insert(0) += 1;
            *pl_counts.entry(state.as_str()).or_insert(0) += 1;
            rows.push(json!({
                "ordinal": item["ordinal"],
                "target": target,
                "state": state.as_str(),
                "observed_sha256": observed,
            }));
        }
        playlists.push(json!({
            "name": pl["name"],
            "target_dir": pl["target_dir"],
            "counts": pl_counts,
            "items": rows,
        }));
    }
    let get = |k: &str| counts.get(k).copied().unwrap_or(0);
    Ok(json!({
        "schema": "mixtape.import-set-reuse-precheck.v1",
        "basis": "read_only_precheck",
        "note": "只读预判：new=apply 将复制，reuse=apply 将复用（reuse_embed_pending 的音频解码与图片复核仍在 apply），conflict=apply 会拒绝。计数与 apply 的发布判据共用同一函数。",
        "new": get("new"),
        "reuse": get("reuse_exact") + get("reuse_embed_pending"),
        "reuse_exact": get("reuse_exact"),
        "reuse_embed_pending": get("reuse_embed_pending"),
        "conflict": get("conflict"),
        "media_decode": false,
        "copy_started": false,
        "source_write": false,
        "rb_write": false,
        "library_write": false,
        "playlists": playlists,
    }))
}

fn plan(req: &Path, sha: &str, dir: &Path) -> Result<(i32, Value)> {
    let (pin, v) = bound(req, sha)?;
    let q: Request = serde_json::from_value(v).map_err(|e| e.to_string())?;
    check_request(&q)?;
    let root = &q.manifest_root;
    require(root.is_dir(), "import_set_manifest_root_missing")?;
    std::env::set_current_dir(root).map_err(|e| e.to_string())?;
    let _root = own_dirs(root)?;
    require(
        dir.is_absolute()
            && dir.starts_with(root)
            && dir != root
            && !dir.starts_with(&q.playlists[0].source_run),
        "import_set_plan_scope",
    )?;
    require(!dir.exists(), "import_set_plan_dir_exists")?;
    let _parent = own_dirs(dir.parent().ok_or("import_set_plan_parent")?)?;
    let plan = build_plan(&q)?;
    let precheck = reuse_precheck(&plan)?;
    fs::create_dir(dir).map_err(|e| e.to_string())?;
    save(&dir.join("plan.json"), &plan)?;
    let precheck_path = dir.join("reuse-precheck.json");
    save(&precheck_path, &precheck)?;
    pin.check()?;
    Ok((
        0,
        json!({
            "status": "planned",
            "exit_code": 0,
            "plan": dir.join("plan.json"),
            "plan_sha256": file_hash(&dir.join("plan.json"))?,
            "item_count": plan["item_count"],
            "cover_embeds_planned": plan["cover_embeds_planned"],
            "playlists": plan["playlists"].as_array().map(|a| a.iter().map(|x| json!({"name": x["name"], "count": x["count"], "target_dir": x["target_dir"]})).collect::<Vec<_>>()),
            "reuse_precheck": {
                "basis": "read_only_precheck",
                "document": precheck_path,
                "document_sha256": file_hash(&precheck_path)?,
                "new": precheck["new"],
                "reuse": precheck["reuse"],
                "reuse_exact": precheck["reuse_exact"],
                "reuse_embed_pending": precheck["reuse_embed_pending"],
                "conflict": precheck["conflict"],
                "playlists": precheck["playlists"].as_array().map(|a| a.iter().map(|x| json!({"name": x["name"], "counts": x["counts"]})).collect::<Vec<_>>()),
            },
            "media_read": true,
            "media_decode": false,
            "copy_started": false,
            "source_write": false,
            "rb_write": false,
            "library_write": false,
            "next_step": "复核计划与只读复用预判（basis=read_only_precheck）后用同一份 plan.json 的 SHA 执行 apply",
        }),
    ))
}

fn write_new(p: &Path, raw: &[u8]) -> Result<u64> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .map_err(|e| e.to_string())?;
    f.write_all(raw).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    Ok(raw.len() as u64)
}

fn run_tool(
    exe: &Path,
    args: &[String],
    timeout_s: u64,
    output_limit: usize,
    cancel: &Option<PathBuf>,
) -> Result<Vec<u8>> {
    let out = run_process(
        exe,
        args,
        ProcessPolicy {
            timeout: Duration::from_secs(timeout_s),
            output_limit,
        },
        || cancel.as_ref().is_some_and(|m| m.exists()),
    )
    .map_err(|e| e.to_string())?;
    require(
        out.exit_code == 0,
        &format!("import_set_media_tool_exit_{}", out.exit_code),
    )?;
    Ok(out.stdout)
}

fn arg(v: &str) -> String {
    v.to_owned()
}

fn pcm_sha(
    ffmpeg: &Path,
    file: &Path,
    dir: &Path,
    tag: &str,
    cancel: &Option<PathBuf>,
) -> Result<String> {
    let out = dir.join(format!("pcm-{tag}.s16le"));
    if out.exists() {
        fs::remove_file(&out).map_err(|e| e.to_string())?;
    }
    let args: Vec<String> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        file.display().to_string(),
        "-map".into(),
        "0:a:0".into(),
        "-f".into(),
        "s16le".into(),
        out.display().to_string(),
    ];
    run_tool(ffmpeg, &args, 1800, 1024 * 1024, cancel)?;
    let got = file_hash(&out)?;
    fs::remove_file(&out).map_err(|e| e.to_string())?;
    Ok(got)
}

fn attached_picture_sha(
    ffmpeg: &Path,
    file: &Path,
    dir: &Path,
    tag: &str,
    cancel: &Option<PathBuf>,
) -> Result<Option<String>> {
    // ffmpeg picks the muxer from the extension: a known image extension is required even
    // though the copied bytes are the original picture (PNG stays PNG, only hashed).
    let out = dir.join(format!("apic-{tag}.jpg"));
    if out.exists() {
        fs::remove_file(&out).map_err(|e| e.to_string())?;
    }
    let args: Vec<String> = vec![
        arg("-hide_banner"),
        arg("-nostdin"),
        arg("-v"),
        arg("error"),
        arg("-y"),
        arg("-i"),
        file.display().to_string(),
        arg("-map"),
        arg("0:v:0"),
        arg("-c"),
        arg("copy"),
        out.display().to_string(),
    ];
    match run_tool(ffmpeg, &args, 300, 1024 * 1024, cancel) {
        Ok(_) => {}
        Err(e) if e.contains("media_tool_exit") => return Ok(None),
        Err(e) => return Err(e),
    }
    if !out.exists() {
        return Ok(None);
    }
    let got = file_hash(&out)?;
    fs::remove_file(&out).map_err(|e| e.to_string())?;
    Ok(Some(got))
}

fn num(v: &Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_i64().unwrap_or(0)),
        Value::String(s) => json!(s.parse::<i64>().unwrap_or(0)),
        _ => json!(0),
    }
}
fn real(v: &Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => json!(s.parse::<f64>().unwrap_or(0.0)),
        _ => json!(0.0),
    }
}
/// Same fact shape the audit-period ffprobe pass recorded, so old and new manifests compare.
fn facts_from_probe(d: &Value) -> Value {
    let streams = d["streams"].as_array().cloned().unwrap_or_default();
    let audio = streams
        .iter()
        .find(|s| s["codec_type"] == "audio")
        .cloned()
        .unwrap_or(Value::Null);
    let picture = streams.iter().find(|s| {
        s["codec_type"] == "video" && s["disposition"]["attached_pic"].as_i64() == Some(1)
    });
    let mut tags = Map::new();
    for source in [&d["format"]["tags"], &audio["tags"]] {
        for (k, v) in source.as_object().into_iter().flatten() {
            tags.insert(k.to_lowercase(), v.clone());
        }
    }
    let tag = |k: &str| tags.get(k).cloned().unwrap_or(Value::Null);
    let bits = if audio["bits_per_raw_sample"].is_null() {
        &audio["bits_per_sample"]
    } else {
        &audio["bits_per_raw_sample"]
    };
    json!({
        "format_name": d["format"]["format_name"],
        "codec": audio["codec_name"],
        "sample_rate": num(&audio["sample_rate"]),
        "bits": num(bits),
        "channels": num(&audio["channels"]),
        "bit_rate": if !audio["bit_rate"].is_null() { num(&audio["bit_rate"]) } else { num(&d["format"]["bit_rate"]) },
        "duration_s": if !d["format"]["duration"].is_null() { real(&d["format"]["duration"]) } else { real(&audio["duration"]) },
        "title": tag("title"),
        "artist": tag("artist"),
        "album": tag("album"),
        "genre": tag("genre"),
        "date": if tags.contains_key("date") { tag("date") } else { tag("year") },
        "track": tag("track"),
        "embedded_picture": picture.map(|p| json!({"codec": p["codec_name"], "bytes": num(&p["extradata_size"])})),
    })
}

fn probe_facts(ffprobe: &Path, file: &Path, cancel: &Option<PathBuf>) -> Result<Value> {
    let args: Vec<String> = vec![
        arg("-hide_banner"),
        arg("-v"),
        arg("error"),
        arg("-print_format"),
        arg("json"),
        arg("-show_format"),
        arg("-show_streams"),
        file.display().to_string(),
    ];
    let raw = run_tool(ffprobe, &args, 300, MAX_PROBE_STDOUT, cancel)?;
    let d: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    require(
        d["streams"].as_array().is_some_and(|a| a.len() <= MAX_STREAMS),
        "import_set_probe_streams",
    )?;
    Ok(facts_from_probe(&d))
}

fn format_of(target: &Path) -> String {
    match target
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
    {
        Some(e) if e == "wav" => "wav".into(),
        Some(e) => e,
        None => "unknown".into(),
    }
}

fn copy_verified(source: &Path, target: &Path, want_sha: &str) -> Result<()> {
    let pin = ReadOnlyFile::open(source)?;
    require(
        pin.fact()["sha256"] == want_sha.to_lowercase(),
        "import_set_source_drift",
    )?;
    let part = part_path(target);
    if part.exists() {
        fs::remove_file(&part).map_err(|e| e.to_string())?;
    }
    fs::copy(source, &part).map_err(|e| e.to_string())?;
    require(
        file_hash(&part)? == want_sha.to_lowercase(),
        "import_set_copy_mismatch",
    )?;
    fs::rename(&part, target).map_err(|e| e.to_string())?;
    require(
        file_hash(target)? == want_sha.to_lowercase(),
        "import_set_copy_readback",
    )?;
    pin.check()?;
    Ok(())
}

struct Ctx<'a> {
    tools: &'a MediaTools,
    stage: &'a Path,
    cancel: &'a Option<PathBuf>,
}

fn stage_dir(ctx: &Ctx, ordinal: u64) -> Result<PathBuf> {
    let dir = ctx.stage.join(format!("item-{ordinal:03}"));
    if !dir.exists() {
        fs::create_dir(&dir).map_err(|e| e.to_string())?;
    }
    Ok(dir)
}

/// Embed the retained cover into a new copy, prove the audio did not change, publish only then.
fn embed_cover(
    ctx: &Ctx,
    target: &Path,
    source_audio: &Path,
    ordinal: u64,
    retained: &str,
    source_sha: &str,
) -> Result<Value> {
    let dir = stage_dir(ctx, ordinal)?;
    require(
        target
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("mp3")),
        "import_set_cover_embed_mp3_only",
    )?;
    let placeholder = dir.join("audio.mp3");
    // The retained-artwork link is verified against the destination audio bytes, so the
    // destination must exist: stage a copy of the already verified target beside the image.
    fs::copy(target, &placeholder).map_err(|e| e.to_string())?;
    let art = huaidj_conversion_core::native::copy_retained_artwork(source_audio, &placeholder)
        .map_err(|e| e.to_string())?;
    require(!art.is_null(), "import_set_cover_unavailable")?;
    let picture = PathBuf::from(art["picture"].as_str().ok_or("import_set_cover_picture")?);
    let picture_sha = s(&art, "picture_sha256")?;
    require(
        picture_sha.eq_ignore_ascii_case(retained),
        "import_set_cover_drift",
    )?;
    let before_pcm = pcm_sha(&ctx.tools.scan_ffmpeg.path, target, &dir, "before", ctx.cancel)?;
    let embedded = dir.join(format!("{ordinal:03}.embedded.mp3"));
    if embedded.exists() {
        fs::remove_file(&embedded).map_err(|e| e.to_string())?;
    }
    let args: Vec<String> = vec![
        arg("-hide_banner"),
        arg("-nostdin"),
        arg("-v"),
        arg("error"),
        arg("-y"),
        arg("-i"),
        target.display().to_string(),
        arg("-i"),
        picture.display().to_string(),
        arg("-map"),
        arg("0:a:0"),
        arg("-map"),
        arg("1:v:0"),
        arg("-c:a"),
        arg("copy"),
        arg("-c:v"),
        arg("copy"),
        arg("-id3v2_version"),
        arg("3"),
        arg("-metadata:s:v"),
        arg("title=Album cover"),
        arg("-metadata:s:v"),
        arg("comment=Cover (front)"),
        arg("-disposition:v:0"),
        arg("attached_pic"),
        arg("-map_metadata"),
        arg("0"),
        arg("-f"),
        arg("mp3"),
        embedded.display().to_string(),
    ];
    run_tool(
        &ctx.tools.scan_ffmpeg.path,
        &args,
        900,
        1024 * 1024,
        ctx.cancel,
    )?;
    let after_pcm = pcm_sha(
        &ctx.tools.scan_ffmpeg.path,
        &embedded,
        &dir,
        "after",
        ctx.cancel,
    )?;
    require(before_pcm == after_pcm, "import_set_embed_audio_changed")?;
    let apic = attached_picture_sha(
        &ctx.tools.scan_ffmpeg.path,
        &embedded,
        &dir,
        "embedded",
        ctx.cancel,
    )?
    .ok_or("import_set_embed_picture_missing")?;
    require(
        apic.eq_ignore_ascii_case(retained),
        "import_set_embed_cover_mismatch",
    )?;
    let probe = probe_facts(&ctx.tools.scan_ffprobe.path, &embedded, ctx.cancel)?;
    require(
        !probe["embedded_picture"].is_null(),
        "import_set_embed_picture_missing",
    )?;
    // The target was created by this plan's own copy step; the verified embedding replaces it.
    fs::remove_file(target).map_err(|e| e.to_string())?;
    fs::rename(&embedded, target).map_err(|e| e.to_string())?;
    let fact = ReadOnlyFile::open(target)?.fact();
    let link = format!("{}.cover.json", source_audio.display());
    let _ = fs::remove_dir_all(&dir);
    Ok(json!({
        "state": "embedded_verified",
        "cover_source": link,
        "cover_source_kind": "portable_artwork_link",
        "cover_sha256": picture_sha,
        "source_audio_sha256": source_sha,
        "pcm_sha256_unchanged": true,
        "apic_sha256_matches": true,
        "embedded_output_sha256": fact["sha256"],
    }))
}

fn publish_item(ctx: &Ctx, item: &Value) -> Result<(Value, bool)> {
    let ordinal = item["ordinal"].as_u64().ok_or("import_set_ordinal")?;
    let source = p(&item["source"], "path")?;
    let target = p(item, "target")?;
    let want_sha = s(&item["source"], "sha256")?;
    let action = s(&item["cover"], "action")?;
    let retained = item["cover"]["retained_sha256"].clone();
    let mut cover_action = if action == "embed" { "embed" } else { action };
    let mut cover_fixed = Value::Null;
    let mut reused = false;
    // Same observation the plan precheck projects: the target's current bytes. The open
    // also enforces the ordinary single-link gate that the read-only precheck skips.
    let existing = if target.exists() {
        Some(
            ReadOnlyFile::open(&target)?.fact()["sha256"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    } else {
        None
    };
    match target_state(item, existing.as_deref()) {
        TargetState::New => copy_verified(&source, &target, want_sha)?,
        TargetState::ReuseExact => reused = true,
        TargetState::ReuseEmbedPending => {
            // A previous apply already published this item (embedded bytes differ on purpose):
            // accept it only if the audio decodes identically and the picture matches.
            let dir = stage_dir(ctx, ordinal)?;
            let source_pcm = pcm_sha(
                &ctx.tools.scan_ffmpeg.path,
                &source,
                &dir,
                "source",
                ctx.cancel,
            )?;
            let target_pcm = pcm_sha(&ctx.tools.scan_ffmpeg.path, &target, &dir, "target", ctx.cancel)?;
            require(
                source_pcm == target_pcm,
                "import_set_existing_target_audio_differs",
            )?;
            let apic = attached_picture_sha(
                &ctx.tools.scan_ffmpeg.path,
                &target,
                &dir,
                "existing",
                ctx.cancel,
            )?
            .ok_or("import_set_existing_target_cover_missing")?;
            require(
                apic.eq_ignore_ascii_case(retained.as_str().unwrap_or_default()),
                "import_set_existing_target_cover_differs",
            )?;
            let _ = fs::remove_dir_all(&dir);
            reused = true;
            cover_action = "already_embedded";
        }
        TargetState::Conflict => return Err("import_set_target_conflict".into()),
    }
    let mut facts = probe_facts(&ctx.tools.scan_ffprobe.path, &target, ctx.cancel)?;
    if cover_action == "embed" {
        if facts["embedded_picture"].is_null() {
            cover_fixed = embed_cover(
                ctx,
                &target,
                &source,
                ordinal,
                retained.as_str().unwrap_or_default(),
                want_sha,
            )?;
            facts = probe_facts(&ctx.tools.scan_ffprobe.path, &target, ctx.cancel)?;
        } else {
            cover_action = "already_embedded";
        }
    }
    let fact = ReadOnlyFile::open(&target)?.fact();
    let mut row = json!({
        "ordinal": ordinal,
        "state": "copied_verified",
        "source": item["source"]["path"],
        "target": target,
        "bytes": fact["bytes"],
        "sha256": fact["sha256"],
        "cover_state": item["cover"]["state"],
        "cover_document": item["cover"]["document"],
        "cover_action": cover_action,
        "exit_code": item["exit_code"],
        "reused": reused,
        "facts": facts,
        "format": format_of(&target),
    });
    if !cover_fixed.is_null() {
        row["cover_fixed"] = cover_fixed;
    }
    Ok((row, reused))
}

fn apply(
    plan_file: &Path,
    sha: &str,
    tools_path: &Path,
    tools_sha: &str,
) -> Result<(i32, Value)> {
    let (pin, v) = bound(plan_file, sha)?;
    require(v["schema"] == PLAN_SCHEMA, "import_set_plan_schema")?;
    let q: Request = serde_json::from_value(v["request"].clone()).map_err(|e| e.to_string())?;
    check_request(&q)?;
    let root = &q.manifest_root;
    require(root.is_dir(), "import_set_manifest_root_missing")?;
    let expected = build_plan(&q)?;
    require(expected == v, "import_set_plan_replay")?;
    std::env::set_current_dir(root).map_err(|e| e.to_string())?;
    let _root = own_dirs(root)?;
    let (tools, ffmpeg, ffprobe) = media_tools(tools_path, tools_sha)?;
    require(
        ffmpeg.path == tools.scan_ffmpeg.path && ffprobe.path == tools.scan_ffprobe.path,
        "import_set_tools_binding",
    )?;
    let plan_dir = plan_file.parent().ok_or("import_set_plan_parent")?;
    require(plan_dir.starts_with(root), "import_set_plan_scope")?;
    let stage = plan_dir.join("stage");
    if !stage.exists() {
        fs::create_dir(&stage).map_err(|e| e.to_string())?;
    }
    let _stage = own_dirs(&stage)?;
    let cancel = q.cancel_marker.clone();
    let mut playlists = Vec::new();
    let mut fixed = 0usize;
    let mut cover_failed = 0usize;
    let mut reused_items = 0usize;
    let mut published = 0usize;
    let mut stopped = false;
    for pl in v["playlists"].as_array().ok_or("import_set_playlists")? {
        let name = s(pl, "name")?;
        let target_dir = p(pl, "target_dir")?;
        require(
            target_dir.starts_with(root) && target_dir != *root,
            "import_set_target_scope",
        )?;
        if !target_dir.exists() {
            let _parent = own_dirs(target_dir.parent().ok_or("import_set_target_parent")?)?;
            fs::create_dir(&target_dir).map_err(|e| e.to_string())?;
        }
        let _targets = own_dirs(&target_dir)?;
        let mut rows = Vec::new();
        for item in pl["items"].as_array().ok_or("import_set_items")? {
            if stopped {
                break;
            }
            if cancelled(&cancel)? {
                stopped = true;
                break;
            }
            if item["state"] == "no_output" {
                rows.push(json!({
                    "ordinal": item["ordinal"],
                    "state": "no_output",
                    "error": item["error"],
                    "exit_code": item["exit_code"],
                }));
                continue;
            }
            match publish_item(&Ctx {
                tools: &tools,
                stage: &stage,
                cancel: &cancel,
            }, item)
            {
                Ok((row, reused)) => {
                    if !row["cover_fixed"].is_null() {
                        fixed += 1;
                    }
                    if row["cover_action"] == "unavailable" {
                        cover_failed += 1;
                    }
                    if reused {
                        reused_items += 1;
                    } else {
                        published += 1;
                    }
                    rows.push(row);
                }
                Err(e) => {
                    cover_failed += usize::from(action_needs_cover(item));
                    rows.push(json!({
                        "ordinal": item["ordinal"],
                        "state": if e == "import_set_target_conflict" { "target_conflict" } else { "failed" },
                        "error": e,
                        "source": item["source"]["path"],
                        "target": item["target"],
                        "cover_state": item["cover"]["state"],
                        "cover_document": item["cover"]["document"],
                        "exit_code": item["exit_code"],
                    }));
                }
            }
        }
        playlists.push(json!({
            "name": name,
            "source_run": pl["source_run"],
            "receipt": pl["receipt"],
            "target_dir": target_dir,
            "count": rows.len(),
            "items": rows,
        }));
        if stopped {
            break;
        }
    }
    let bad = playlists
        .iter()
        .flat_map(|pl| pl["items"].as_array().map(|a| a.to_vec()).unwrap_or_default())
        .filter(|row| row["state"] != "copied_verified")
        .count();
    let (status, code) = if stopped {
        ("cancelled", 5)
    } else if bad > 0 || cover_failed > 0 {
        ("partial", 4)
    } else {
        ("completed", 0)
    };
    let manifest_path = root.join("import-manifest.json");
    let manifest = json!({
        "schema": MANIFEST_SCHEMA,
        "generated_unix": unix_now(),
        "status": status,
        "exit_code": code,
        "plan": plan_file,
        "plan_sha256": sha.to_lowercase(),
        "media_tools": {
            "scan_ffmpeg": ffmpeg.sha256,
            "scan_ffprobe": ffprobe.sha256,
        },
        "playlists": playlists,
        "cover_completion": {"fixed": fixed, "failed": cover_failed},
        "ambiguous_or_failed_items": bad,
        "source_write": false,
        "rb_write": false,
        "library_write": false,
        "rekordbox_import": "NOT_RUN",
    });
    let mut manifest_sha = Value::Null;
    let mut manifest_reused = false;
    let mut superseded = Value::Null;
    if code != 5 {
        if manifest_path.exists() {
            let existing: Value =
                serde_json::from_slice(&ReadOnlyFile::open(&manifest_path)?.raw_limit(MAX_MANIFEST)?)
                    .map_err(|e| e.to_string())?;
            require(existing["schema"] == MANIFEST_SCHEMA, "import_set_manifest_schema")?;
            let same = existing["playlists"] == manifest["playlists"]
                && existing["cover_completion"] == manifest["cover_completion"];
            if same {
                manifest_reused = true;
            } else {
                // A finished manifest is never silently replaced; an incomplete run's
                // manifest is kept beside the replacement, because re-running is why it
                // was reported as incomplete.
                require(
                    existing["status"] != "completed",
                    "import_set_manifest_conflict",
                )?;
                let kept = root.join(format!("import-manifest.superseded-{}.json", unix_now()));
                fs::rename(&manifest_path, &kept).map_err(|e| e.to_string())?;
                superseded = json!({"kept": kept, "sha256": file_hash(&kept)?, "status": existing["status"], "exit_code": existing["exit_code"]});
            }
        }
        if !manifest_reused {
            let raw = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
            write_new(&manifest_path, &raw)?;
        }
        manifest_sha = json!(file_hash(&manifest_path)?);
        for pl in &playlists {
            for row in pl["items"].as_array().ok_or("import_set_rows")? {
                if let Some(t) = row["target"].as_str() {
                    ReadOnlyFile::open(Path::new(t))?.check()?;
                }
            }
        }
    }
    pin.check()?;
    Ok((
        code,
        json!({
            "status": status,
            "exit_code": code,
            "manifest": if code == 5 { Value::Null } else { json!(manifest_path) },
            "manifest_sha256": manifest_sha,
            "manifest_reused": manifest_reused,
            "superseded_manifest": superseded,
            "plan_sha256": sha.to_lowercase(),
            "item_count": playlists.iter().map(|pl| pl["count"].as_u64().unwrap_or(0)).sum::<u64>(),
            "published": published,
            "reused": reused_items,
            "ambiguous_or_failed_items": bad,
            "cover_completion": {"fixed": fixed, "failed": cover_failed},
            "playlists": playlists.iter().map(|pl| json!({"name": pl["name"], "count": pl["count"], "target_dir": pl["target_dir"]})).collect::<Vec<_>>(),
            "media_read": true,
            "copy_started": true,
            "source_write": false,
            "rb_write": false,
            "library_write": false,
            "rekordbox_import": "NOT_RUN",
            "next_step": if code == 5 { "重新执行 apply（已完成的条目按 SHA 复用）" } else { "运行 library import-set status 复核清单，再由入库器写入 rekordbox" },
        }),
    ))
}

fn action_needs_cover(item: &Value) -> bool {
    item["cover"]["action"] == "embed" || item["cover"]["action"] == "unavailable"
}

fn status(manifest: &Path, sha: &str) -> Result<(i32, Value)> {
    let (pin, v) = bound(manifest, sha)?;
    require(v["schema"] == MANIFEST_SCHEMA, "import_set_manifest_schema")?;
    let mut rows = Vec::new();
    let mut verified = 0usize;
    let mut drifted = 0usize;
    for pl in v["playlists"].as_array().ok_or("import_set_playlists")? {
        for item in pl["items"].as_array().ok_or("import_set_items")? {
            let ordinal = item["ordinal"].clone();
            let state = item["state"].as_str().unwrap_or("unknown");
            if state != "copied_verified" {
                drifted += 1;
                rows.push(json!({"ordinal": ordinal, "state": state, "error": item["error"]}));
                continue;
            }
            let target = p(item, "target")?;
            let want = s(item, "sha256")?.to_owned();
            let want_bytes = item["bytes"].clone();
            match ReadOnlyFile::open(&target) {
                Ok(f) => {
                    let fact = f.fact();
                    if fact["sha256"] == want && fact["bytes"] == want_bytes {
                        verified += 1;
                    } else {
                        drifted += 1;
                        rows.push(json!({"ordinal": ordinal, "state": "drifted", "target": target, "recorded_sha256": want, "observed_sha256": fact["sha256"]}));
                    }
                }
                Err(e) => {
                    drifted += 1;
                    rows.push(json!({"ordinal": ordinal, "state": "missing_or_unreadable", "target": target, "error": e}));
                }
            }
        }
    }
    pin.check()?;
    Ok((
        if drifted == 0 { 0 } else { 4 },
        json!({
            "schema": STATUS_SCHEMA,
            "status": if drifted == 0 { "verified" } else { "drifted" },
            "exit_code": if drifted == 0 { 0 } else { 4 },
            "manifest_sha256": sha.to_lowercase(),
            "verified": verified,
            "drifted": drifted,
            "rows": rows,
            "media_read": true,
            "source_write": false,
            "rb_write": false,
            "library_write": false,
        }),
    ))
}

pub fn cli(args: &[String]) -> (i32, Value) {
    let result = (|| -> Result<(i32, Value)> {
        require(
            args.last().map(String::as_str) == Some("--json"),
            "json_required",
        )?;
        match args.get(2).map(String::as_str) {
            Some("plan") if args.len() == 7 => {
                plan(Path::new(&args[3]), &args[4], Path::new(&args[5]))
            }
            Some("apply") if args.len() == 10 && args[5] == "--tools" && args[7] == "--tools-sha256" => {
                apply(
                    Path::new(&args[3]),
                    &args[4],
                    Path::new(&args[6]),
                    &args[8],
                )
            }
            Some("status") if args.len() == 6 => {
                status(Path::new(&args[3]), &args[4])
            }
            _ => Err(USAGE.into()),
        }
    })();
    match result {
        Ok((code, v)) => (
            v["exit_code"].as_i64().map(|c| c as i32).unwrap_or(code),
            v,
        ),
        Err(e) => (
            2,
            json!({"status":"rejected","error":e,"source_write":false,"rb_write":false,"library_write":false}),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Request {
        Request {
            schema: REQUEST_SCHEMA.into(),
            manifest_root: PathBuf::from("D:/Import"),
            playlists: vec![Playlist {
                name: "Downtempo-97".into(),
                source_run: PathBuf::from("F:/Runs/Downtempo-97-r9/prepared"),
                result_sha256: "a".repeat(64),
            }],
            cancel_marker: None,
        }
    }

    #[test]
    fn request_scope_rejects_escaping_or_duplicate_playlists() {
        let mut q = request();
        assert!(check_request(&q).is_ok());
        q.playlists[0].name = "..\\escape".into();
        assert_eq!(check_request(&q), Err("import_set_playlist_name".into()));
        q.playlists[0].name = "CON".into();
        assert_eq!(check_request(&q), Err("import_set_playlist_name".into()));
        q.playlists[0].name = "OK".into();
        q.playlists.push(Playlist {
            name: "ok".into(),
            source_run: PathBuf::from("F:/Runs/other"),
            result_sha256: "b".repeat(64),
        });
        assert_eq!(
            check_request(&q),
            Err("import_set_duplicate_playlist".into())
        );
    }

    #[test]
    fn request_scope_rejects_source_overlap_and_bad_sha() {
        let mut q = request();
        q.playlists[0].result_sha256 = "zz".into();
        assert_eq!(check_request(&q), Err("import_set_result_sha".into()));
        let mut q = request();
        q.playlists[0].source_run = PathBuf::from("D:/Import/Downtempo-97/prepared");
        assert_eq!(check_request(&q), Err("import_set_source_overlap".into()));
        let mut q = request();
        q.cancel_marker = Some(PathBuf::from("C:/elsewhere/cancel.json"));
        assert_eq!(check_request(&q), Err("import_set_cancel_scope".into()));
        let mut q = request();
        q.cancel_marker = Some(PathBuf::from("D:/Import/cancel.json"));
        assert!(check_request(&q).is_ok());
    }

    #[test]
    fn part_file_never_replaces_the_final_target() {
        let t = PathBuf::from("D:/Import/Downtempo-97/000 a b.mp3");
        assert_eq!(
            part_path(&t),
            PathBuf::from("D:/Import/Downtempo-97/000 a b.mp3.import-set.part")
        );
        assert_ne!(part_path(&t), t);
    }

    #[test]
    fn folder_names_are_ordinary_single_components() {
        assert!(safe_folder("Downtempo-97"));
        assert!(safe_folder("中文-47"));
        assert!(!safe_folder("中文/47"));
        assert!(!safe_folder("a:b"));
        assert!(!safe_folder(".hidden"));
        assert!(!safe_folder("trail."));
        assert!(!safe_folder(""));
        assert!(!safe_folder("NUL"));
    }

    #[test]
    fn probe_facts_keep_the_historical_manifest_shape() {
        let d = json!({
            "format": {"format_name": "mp3", "duration": "261.064830", "bit_rate": "320000", "tags": {"ARTIST": "Beatrice M."}},
            "streams": [
                {"codec_type": "audio", "codec_name": "mp3", "sample_rate": "44100", "channels": 2,
                 "bits_per_sample": 0, "bit_rate": "320000", "tags": {"title": "Calibre"}},
                {"codec_type": "video", "codec_name": "mjpeg", "disposition": {"attached_pic": 1}, "extradata_size": 342488}
            ]
        });
        let f = facts_from_probe(&d);
        assert_eq!(f["format_name"], "mp3");
        assert_eq!(f["codec"], "mp3");
        assert_eq!(f["sample_rate"], 44100);
        assert_eq!(f["bits"], 0);
        assert_eq!(f["channels"], 2);
        assert_eq!(f["duration_s"], 261.064830);
        assert_eq!(f["title"], "Calibre");
        assert_eq!(f["artist"], "Beatrice M.");
        assert_eq!(f["embedded_picture"]["codec"], "mjpeg");
        assert_eq!(f["embedded_picture"]["bytes"], 342488);
    }

    #[test]
    fn probe_facts_leave_missing_values_null_not_invented() {
        let d = json!({
            "format": {"format_name": "wav"},
            "streams": [{"codec_type": "audio", "codec_name": "pcm_s24le", "bits_per_raw_sample": "24"}]
        });
        let f = facts_from_probe(&d);
        assert_eq!(f["bits"], 24);
        assert_eq!(f["sample_rate"], 0);
        assert_eq!(f["duration_s"], 0.0);
        assert!(f["title"].is_null());
        assert!(f["embedded_picture"].is_null());
    }

    #[test]
    fn formats_follow_the_extension() {
        assert_eq!(format_of(Path::new("a/b/000 x.WAV")), "wav");
        assert_eq!(format_of(Path::new("a/b/000 x.mp3")), "mp3");
    }

    #[test]
    fn target_state_is_the_single_reuse_predicate() {
        let item = json!({
            "source": {"sha256": "a".repeat(64)},
            "cover": {"action": "keep", "retained_sha256": Value::Null},
        });
        assert_eq!(target_state(&item, None), TargetState::New);
        assert_eq!(
            target_state(&item, Some(&"a".repeat(64))),
            TargetState::ReuseExact
        );
        assert_eq!(
            target_state(&item, Some(&"b".repeat(64))),
            TargetState::Conflict
        );
        let mut embed = item.clone();
        embed["cover"]["action"] = json!("embed");
        embed["cover"]["retained_sha256"] = json!("c".repeat(64));
        assert_eq!(
            target_state(&embed, Some(&"b".repeat(64))),
            TargetState::ReuseEmbedPending
        );
        // An embed action without a recorded retained image stays a hard conflict.
        embed["cover"]["retained_sha256"] = Value::Null;
        assert_eq!(
            target_state(&embed, Some(&"b".repeat(64))),
            TargetState::Conflict
        );
    }

    #[test]
    fn reuse_precheck_counts_share_the_apply_predicate() {
        let root = std::env::temp_dir().join(format!(
            "q24-reuse-precheck-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let target_dir = root.join("Downtempo-97");
        fs::create_dir_all(&target_dir).unwrap();
        let exact = target_dir.join("001 exact.mp3");
        fs::write(&exact, b"same bytes").unwrap();
        let want = file_hash(&exact).unwrap();
        let differs = target_dir.join("002 conflict.mp3");
        fs::write(&differs, b"other bytes").unwrap();
        let pending = target_dir.join("003 pending.mp3");
        fs::write(&pending, b"other bytes").unwrap();
        let item = |ordinal: u64, target: &Path, action: &str, retained: Value| {
            json!({
                "ordinal": ordinal,
                "state": "planned",
                "source": {"sha256": want},
                "target": target,
                "cover": {"action": action, "retained_sha256": retained},
            })
        };
        let plan = json!({
            "playlists": [{
                "name": "Downtempo-97",
                "target_dir": target_dir,
                "items": [
                    item(0, &target_dir.join("000 new.mp3"), "keep", Value::Null),
                    item(1, &exact, "keep", Value::Null),
                    item(2, &differs, "keep", Value::Null),
                    item(3, &pending, "embed", json!("c".repeat(64))),
                    json!({"ordinal": 4, "state": "no_output", "exit_code": 1, "error": "x"}),
                ],
            }],
        });
        let pc = reuse_precheck(&plan).unwrap();
        assert_eq!(pc["basis"], "read_only_precheck");
        assert_eq!(pc["new"], 1);
        assert_eq!(pc["reuse"], 2);
        assert_eq!(pc["reuse_exact"], 1);
        assert_eq!(pc["reuse_embed_pending"], 1);
        assert_eq!(pc["conflict"], 1);
        assert_eq!(pc["media_decode"], false);
        assert_eq!(pc["copy_started"], false);
        assert_eq!(pc["source_write"], false);
        assert_eq!(pc["library_write"], false);
        assert_eq!(pc["playlists"][0]["counts"]["new"], 1);
        assert_eq!(pc["playlists"][0]["counts"]["reuse_embed_pending"], 1);
        let states: Vec<_> = pc["playlists"][0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["state"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            states,
            vec!["new", "reuse_exact", "conflict", "reuse_embed_pending"]
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
