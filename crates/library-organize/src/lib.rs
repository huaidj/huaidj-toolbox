//! SET organization of explicit task-owned synthetic prepared outputs.
mod effects;
pub mod import_set;
pub mod owned_outputs;
use huaidj_audio_prepare::{own_dirs, verify_prepared_run, OwnedDirs, OwnedFile, PreparedRun};
use huaidj_djset_plan_preview::{parse, safe, Kind, Preview};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
const VERSION: &str = "0.5.1-conversion.2";
#[derive(Debug)]
struct Failure {
    exit: i32,
    code: &'static str,
    detail: String,
}
type Result<T> = std::result::Result<T, Failure>;
fn fail(exit: i32, code: &'static str, detail: impl Into<String>) -> Failure {
    Failure {
        exit,
        code,
        detail: detail.into(),
    }
}
impl From<String> for Failure {
    fn from(s: String) -> Self {
        fail(3, "binding_or_io", s)
    }
}
fn safe_error(s: String) -> Failure {
    if s == "cancelled_by_marker" {
        fail(5, "cancelled", s)
    } else {
        fail(4, "safe_copy_refusal", s)
    }
}
fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn hex(s: &str) -> Result<()> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(fail(2, "sha_required", s));
    }
    Ok(())
}
fn pin(p: &Path, expected: &str) -> Result<OwnedFile> {
    hex(expected)?;
    let f = OwnedFile::open(p)?;
    if f.fact()["sha256"] != expected.to_lowercase() {
        return Err(fail(4, "input_sha_conflict", p.display().to_string()));
    }
    Ok(f)
}
fn typed<T: for<'a> Deserialize<'a>>(f: &OwnedFile) -> Result<T> {
    serde_json::from_slice(&f.raw()?).map_err(|e| fail(2, "invalid_request", e.to_string()))
}
fn write(p: &Path, b: &[u8]) -> Result<()> {
    let _d = own_dirs(p.parent().ok_or_else(|| fail(2, "parent_required", ""))?)?;
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .map_err(|e| fail(3, "output_io", e.to_string()))?;
    f.write_all(b)
        .map_err(|e| fail(3, "output_io", e.to_string()))?;
    f.sync_all()
        .map_err(|e| fail(3, "output_io", e.to_string()))
}
fn save(p: &Path, v: &impl Serialize) -> Result<()> {
    write(
        p,
        &serde_json::to_vec_pretty(v).map_err(|e| fail(3, "json_io", e.to_string()))?,
    )
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: String,
    scope: String,
    prepare_run: PathBuf,
    prepare_result_sha256: String,
    playlist_plan: PathBuf,
    playlist_sha256: String,
    file_plan: PathBuf,
    file_sha256: String,
    sandbox: PathBuf,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    schema: String,
    scope: String,
    sandbox: PathBuf,
    review_sha256: String,
    request_sha256: String,
}
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Binding {
    set: String,
    input_index: u64,
    original_source: String,
    prepared_sha256: String,
    prepared_bytes: u64,
    cache_path: PathBuf,
    cache_fact: Value,
    target: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    schema: String,
    request: Request,
    request_sha256: String,
    bindings: Vec<Binding>,
    safe_review_sha256: String,
    safe_plan_sha256: String,
    playlist_original_sha256: String,
    file_original_sha256: String,
    skipped_count: usize,
    prepared_cover_status: Value,
}
struct Inputs {
    playlist: Preview,
    files: Preview,
    raw_file: Value,
    _prepare: PreparedRun,
    _pins: Vec<OwnedFile>,
}
fn inputs(q: Request) -> Result<Inputs> {
    if q.schema != "mixtape.library-organize-request.v1" || q.scope != "synthetic_fixture_only" {
        return Err(fail(2, "scope_or_schema", "only synthetic_fixture_only"));
    }
    let _parents = own_dirs(
        q.sandbox
            .parent()
            .ok_or_else(|| fail(2, "sandbox_parent", ""))?,
    )?;
    if !q
        .sandbox
        .starts_with(std::env::current_dir().map_err(|e| e.to_string())?)
        || q.sandbox.starts_with(&q.prepare_run)
    {
        return Err(fail(
            2,
            "sandbox_scope",
            "outside workdir or nested prepare run",
        ));
    }
    let prepared = verify_prepared_run(&q.prepare_run, &q.prepare_result_sha256)?;
    let pl = pin(&q.playlist_plan, &q.playlist_sha256)?;
    let fl = pin(&q.file_plan, &q.file_sha256)?;
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    let day =
        chrono::DateTime::from_timestamp(i64::try_from(seconds).map_err(|e| e.to_string())?, 0)
            .ok_or_else(|| fail(3, "clock_range", ""))?
            .date_naive();
    let playlist = parse(&pl.raw()?, q.playlist_plan.display().to_string(), day)
        .map_err(|e| fail(2, "playlist_contract", e))?;
    let files = parse(&fl.raw()?, q.file_plan.display().to_string(), day)
        .map_err(|e| fail(2, "file_plan_contract", e))?;
    if playlist.kind != Kind::Playlist
        || files.kind != Kind::Files
        || playlist.recorded_mode != "dry-run"
        || files.recorded_mode != "dry-run"
    {
        return Err(fail(
            2,
            "plan_modes",
            "exact dry-run playlist and files required",
        ));
    }
    let selected: Vec<_> = playlist
        .rows
        .iter()
        .filter(|r| r.disposition == "选中")
        .collect();
    if selected.is_empty() || selected.len() > 512 || selected.len() != files.rows.len() {
        return Err(fail(
            4,
            "two_plan_count",
            "1..512 selected rows and exact action count",
        ));
    }
    for (a, b) in selected.iter().zip(&files.rows) {
        if a.set != b.set
            || a.input_index != b.input_index
            || safe::canonical_plan_path(&a.source)? != safe::canonical_plan_path(&b.source)?
            || a.status != b.status
            || (!a.track_id.is_empty() && !b.track_id.is_empty() && a.track_id != b.track_id)
        {
            return Err(fail(
                4,
                "two_plan_association",
                "set/index/source/status/track order differs",
            ));
        }
        let ready = prepared
            .ready
            .iter()
            .find(|o| ready_path_matches(o, &b.source))
            .ok_or_else(|| fail(4, "not_verified_ready", b.source.clone()))?;
        if ready["bytes"].as_u64().unwrap() > 2 * 1024 * 1024 * 1024 {
            return Err(fail(2, "source_limit", "2GiB"));
        }
    }
    let raw_file = fl.json()?;
    Ok(Inputs {
        playlist,
        files,
        raw_file,
        _prepare: prepared,
        _pins: vec![pl, fl],
    })
}
fn ready_path_matches(output: &Value, source: &str) -> bool {
    match (
        output["path"]
            .as_str()
            .and_then(|s| safe::canonical_plan_path(s).ok()),
        safe::canonical_plan_path(source).ok(),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}
fn cancelled(marker: Option<&Path>) -> Result<bool> {
    match marker {
        None => Ok(false),
        Some(p) => {
            let _d = own_dirs(p.parent().ok_or_else(|| fail(2, "marker_parent", ""))?)?;
            if !p.starts_with(std::env::current_dir().map_err(|e| e.to_string())?) {
                return Err(fail(2, "marker_scope", ""));
            }
            if p.exists() {
                let _f = OwnedFile::open(p)?;
                Ok(true)
            } else {
                Ok(false)
            }
        }
    }
}
fn check_cancel(marker: Option<&Path>) -> Result<()> {
    if cancelled(marker)? {
        Err(fail(5, "cancelled", "no automatic rollback"))
    } else {
        Ok(())
    }
}
fn plan(
    request_file: &Path,
    expected: &str,
    marker: Option<&Path>,
    effects: &mut effects::Effects,
) -> Result<Value> {
    let request_pin = pin(request_file, expected)?;
    let q: Request = typed(&request_pin)?;
    if let Some(m) = marker {
        if m.starts_with(&q.sandbox) {
            return Err(fail(2, "marker_scope", "marker outside sandbox required"));
        }
    }
    check_cancel(marker)?;
    if q.sandbox.exists() {
        return Err(fail(4, "sandbox_exists", q.sandbox.display().to_string()));
    }
    let data = inputs(q.clone())?;
    let targets: Vec<PathBuf> = data
        .files
        .rows
        .iter()
        .map(|r| PathBuf::from(&r.target))
        .collect();
    safe::validate_new_targets(&q.sandbox, &targets).map_err(safe_error)?;
    check_cancel(marker)?;
    effects.begin(&q.sandbox, true);
    safe::init(&q.sandbox, false).map_err(safe_error)?;
    let _dirs = own_dirs(&q.sandbox)?;
    write(&q.sandbox.join("control/request.json"), &request_pin.raw()?)?;
    write(
        &q.sandbox.join("control/playlist-original.json"),
        &data._pins[0].raw()?,
    )?;
    write(
        &q.sandbox.join("control/files-original.json"),
        &data._pins[1].raw()?,
    )?;
    let mut imports: BTreeMap<PathBuf, (PathBuf, Value)> = BTreeMap::new();
    let mut cache_pins = vec![];
    let mut bindings = vec![];
    for row in &data.files.rows {
        check_cancel(marker)?;
        let p = safe::canonical_plan_path(&row.source)?;
        if !imports.contains_key(&p) {
            let src = OwnedFile::open(&p)?;
            let dir = q
                .sandbox
                .join("input")
                .join(format!("{:04}", imports.len()));
            fs::create_dir(&dir).map_err(|e| e.to_string())?;
            let dest = dir.join(
                p.file_name()
                    .ok_or_else(|| fail(2, "source_filename", ""))?,
            );
            src.intake_copy(&dest)?;
            let cache = OwnedFile::open(&dest)?;
            imports.insert(p.clone(), (dest, cache.fact()));
            cache_pins.push(cache);
        }
        let (cache_path, fact) = imports.get(&p).unwrap();
        bindings.push(Binding {
            set: row.set.clone(),
            input_index: row.input_index,
            original_source: row.source.clone(),
            prepared_sha256: fact["sha256"].as_str().unwrap().into(),
            prepared_bytes: fact["bytes"].as_u64().unwrap(),
            cache_path: cache_path.clone(),
            cache_fact: fact.clone(),
            target: row.target.clone(),
        });
    }
    let mut safe_plan = data.raw_file.clone();
    for (action, b) in safe_plan["actions"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(&bindings)
    {
        action["source"] = json!(b.cache_path);
    }
    let safe_path = q.sandbox.join("file-organize-plan.json");
    save(&safe_path, &safe_plan)?;
    let safe_pin = OwnedFile::open(&safe_path)?;
    let result = safe::prepare(&q.sandbox, &safe_path).map_err(safe_error)?;
    let review = Review {
        schema: "mixtape.library-organize-review.v1".into(),
        request: q.clone(),
        request_sha256: expected.to_lowercase(),
        bindings,
        safe_review_sha256: result["review_sha256"].as_str().unwrap().into(),
        safe_plan_sha256: safe_pin.fact()["sha256"].as_str().unwrap().into(),
        playlist_original_sha256: q.playlist_sha256.clone(),
        file_original_sha256: q.file_sha256.clone(),
        skipped_count: data.playlist.skipped_count,
        prepared_cover_status: data._prepare.result["cover"].clone(),
    };
    let bytes = serde_json::to_vec_pretty(&review).map_err(|e| e.to_string())?;
    let path = q.sandbox.join("control/organize-review.json");
    write(&path, &bytes)?;
    for p in data._pins.iter().chain(cache_pins.iter()) {
        p.check()?;
    }
    let mut v = json!({"status":"review_required","sandbox":q.sandbox,"review":path,"review_sha256":hash(&bytes),"safe_review_sha256":review.safe_review_sha256,"request_sha256":expected,"action_count":review.bindings.len(),"skipped_count":review.skipped_count,"intake_copies":imports.len(),"published_set_copies":0,"bindings":review.bindings,"prepared_cover_status":review.prepared_cover_status});
    v["preview_hint"] =
        json!("library organize preview --sandbox ABS --review-sha SHA --out NEW_DIR --json");
    Ok(v)
}
struct Replay {
    review: Review,
    _inputs: Inputs,
    _pins: Vec<OwnedFile>,
    _dirs: OwnedDirs,
}
fn replay(sandbox: &Path, expected: &str) -> Result<Replay> {
    let dirs = own_dirs(sandbox)?;
    let review_pin = pin(&sandbox.join("control/organize-review.json"), expected)?;
    let r: Review = typed(&review_pin)?;
    if r.schema != "mixtape.library-organize-review.v1" || r.request.sandbox != sandbox {
        return Err(fail(4, "review_scope", ""));
    }
    let rq = pin(&sandbox.join("control/request.json"), &r.request_sha256)?;
    let q: Request = typed(&rq)?;
    if serde_json::to_value(&q).unwrap() != serde_json::to_value(&r.request).unwrap() {
        return Err(fail(4, "request_replay", ""));
    }
    let data = inputs(q)?;
    if r.bindings.len() != data.files.rows.len()
        || r.skipped_count != data.playlist.skipped_count
        || r.prepared_cover_status != data._prepare.result["cover"]
    {
        return Err(fail(4, "review_counts_or_cover", ""));
    }
    let mut pins = vec![review_pin, rq];
    pins.push(pin(
        &sandbox.join("control/playlist-original.json"),
        &r.request.playlist_sha256,
    )?);
    pins.push(pin(
        &sandbox.join("control/files-original.json"),
        &r.request.file_sha256,
    )?);
    if r.playlist_original_sha256 != r.request.playlist_sha256
        || r.file_original_sha256 != r.request.file_sha256
    {
        return Err(fail(4, "original_plan_hashes", ""));
    }
    let mut imports: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
    let mut safe_plan = data.raw_file.clone();
    for ((b, row), action) in r
        .bindings
        .iter()
        .zip(&data.files.rows)
        .zip(safe_plan["actions"].as_array_mut().unwrap())
    {
        let ordinal = imports.len();
        let source_path = safe::canonical_plan_path(&row.source)?;
        let cache = imports.entry(source_path.clone()).or_insert_with(|| {
            sandbox
                .join("input")
                .join(format!("{ordinal:04}"))
                .join(source_path.file_name().unwrap())
        });
        let src = data
            ._prepare
            .ready
            .iter()
            .find(|o| ready_path_matches(o, &row.source))
            .unwrap();
        if b.set != row.set
            || b.input_index != row.input_index
            || b.original_source != row.source
            || b.target != row.target
            || &b.cache_path != cache
            || json!(b.prepared_sha256) != src["sha256"]
            || json!(b.prepared_bytes) != src["bytes"]
        {
            return Err(fail(4, "binding_replay", ""));
        }
        let file = OwnedFile::open(cache)?;
        if file.fact() != b.cache_fact
            || file.fact()["sha256"] != src["sha256"]
            || file.fact()["bytes"] != src["bytes"]
        {
            return Err(fail(4, "cache_changed", ""));
        }
        action["source"] = json!(cache);
        pins.push(file);
    }
    let safe_plan_pin = pin(
        &sandbox.join("file-organize-plan.json"),
        &r.safe_plan_sha256,
    )?;
    if safe_plan_pin.json()? != safe_plan {
        return Err(fail(4, "safe_plan_replay", ""));
    }
    let safe_review_pin = pin(&sandbox.join("control/review.json"), &r.safe_review_sha256)?;
    let sr: safe::Review = typed(&safe_review_pin)?;
    if sr.original_plan_sha256 != r.safe_plan_sha256
        || sr.sandbox != sandbox.to_string_lossy()
        || sr.schema != "mixtape.sample-copy-review/1"
        || sr.actions.len() != r.bindings.len()
    {
        return Err(fail(4, "safe_review_binding", ""));
    }
    for (a, b) in sr.actions.iter().zip(&r.bindings) {
        if a.set != b.set
            || a.input_index != b.input_index
            || a.source != b.cache_path.to_string_lossy()
            || a.target != b.target
            || a.size != b.prepared_bytes
            || a.sha256 != b.prepared_sha256
        {
            return Err(fail(4, "safe_action_replay", ""));
        }
    }
    pins.extend([safe_plan_pin, safe_review_pin]);
    safe::status(sandbox, &r.safe_review_sha256).map_err(safe_error)?;
    Ok(Replay {
        review: r,
        _inputs: data,
        _pins: pins,
        _dirs: dirs,
    })
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn preview(
    sandbox: &Path,
    expected: &str,
    out: &Path,
    effects: &mut effects::Effects,
) -> Result<Value> {
    let live = replay(sandbox, expected)?;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    if !out.starts_with(&cwd) || out.starts_with(sandbox) {
        return Err(fail(2, "preview_scope", "new directory outside sandbox"));
    }
    let _parent = own_dirs(out.parent().ok_or_else(|| fail(2, "preview_parent", ""))?)?;
    if out.exists() {
        return Err(fail(4, "preview_exists", out.display().to_string()));
    }
    effects.begin(out, false);
    fs::create_dir(out).map_err(|e| e.to_string())?;
    let html=format!("<!doctype html><html lang=zh-CN><meta charset=utf-8><meta http-equiv=Content-Security-Policy content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\"><title>SET组织审阅</title><h1>SET组织候选</h1><p>仅synthetic_fixture_only自有沙箱；源缓存已创建，SET发布未由本预览执行；这不是批准真实库写入。封面不会写入。</p><p>组织review SHA <code>{}</code>；SafeCopy review SHA <code>{}</code></p><h2>原歌单顺序及跳过项</h2><pre>{}</pre><h2>原文件命名与冲突候选（文本比较不冒充FileID）</h2><pre>{}</pre><h2>已核验动作</h2><pre>{}</pre>",escape(expected),escape(&live.review.safe_review_sha256),escape(&live._inputs.playlist.text()),escape(&live._inputs.files.text()),escape(&serde_json::to_string_pretty(&live.review.bindings).unwrap()));
    write(&out.join("preview.html"), html.as_bytes())?;
    save(&out.join("candidates.json"), &live.review)?;
    Ok(
        json!({"status":"review_required","review_sha256":expected,"safe_review_sha256":live.review.safe_review_sha256,"output":out,"action_count":live.review.bindings.len(),"published_set_copies":0}),
    )
}
fn copy(
    sandbox: &Path,
    expected: &str,
    approval: &Path,
    approval_sha: &str,
    marker: Option<&Path>,
    effects: &mut effects::Effects,
) -> Result<(i32, Value)> {
    if let Some(m) = marker {
        if m.starts_with(sandbox) {
            return Err(fail(2, "marker_scope", "outside sandbox"));
        }
    }
    check_cancel(marker)?;
    let live = replay(sandbox, expected)?;
    let ap = pin(approval, approval_sha)?;
    let a: Approval = typed(&ap)?;
    if a.schema != "mixtape.library-organize-approval.v1"
        || a.scope != "synthetic_fixture_only"
        || a.sandbox != sandbox
        || a.review_sha256 != expected
        || a.request_sha256 != live.review.request_sha256
    {
        return Err(fail(
            4,
            "approval_binding",
            "synthetic fixture approval does not authorize real writes",
        ));
    }
    effects.begin(sandbox, true);
    let result = safe::apply_cancellable(
        sandbox,
        &live.review.safe_review_sha256,
        safe::Stop::None,
        || cancelled(marker).map_err(|e| e.detail),
    );
    match result {
        Ok(v) => Ok((
            0,
            json!({"status":"completed","review_sha256":expected,"safe_copy":v,"action_count":live.review.bindings.len(),"prepared_cover_status":live.review.prepared_cover_status}),
        )),
        Err(e) => {
            if e == "cancelled_by_marker" {
                let status =
                    safe::status(sandbox, &live.review.safe_review_sha256).map_err(safe_error)?;
                return Ok((
                    5,
                    json!({"status":"cancelled","review_sha256":expected,"safe_copy":status,"action_count":live.review.bindings.len(),"recovery":"owned_review_forward_resume_no_delete"}),
                ));
            }
            let error = safe_error(e);
            Err(error)
        }
    }
}
fn envelope(code: i32, mut v: Value) -> Value {
    v["schema"] = json!("mixtape.library-organize-result.v1");
    v["version"] = json!(VERSION);
    v["exit_code"] = json!(code);
    v["scope"] = json!("synthetic_fixture_only");
    v["source_authenticity"] = json!("unknown");
    v["real_library_db_usb"] = json!("not_run");
    v["network"] = json!("not_run");
    v["cover_write"] = json!("unsupported_backend");
    v["approval_authority"] = json!(
        "synthetic fixture declaration only; not verified human approval or real media permission"
    );
    v["summary_zh"] = json!(match code {
        0 => "自有合成任务的指定操作通过；请查看逐项受审复制/状态。",
        2 => "请求无效，未开始本次发布。",
        4 if v["status"] == "review_required" =>
            "SET顺序和目标计划已核验；自有input缓存已创建，需显式合成approval才发布SET副本。",
        4 => "计划、身份或目标冲突/拒绝；未覆盖已有目标，请查看精确原因。",
        5 => "任务协作取消；可能保留自己的input/stage或已发布副本，只支持受审前向恢复。",
        _ => "操作未完成；请查看输入绑定、IO或协议错误。",
    });
    v
}
pub fn cli(args: &[String]) -> (i32, Value) {
    if args.starts_with(&["library".into(), "import-set".into()]) {
        return import_set::cli(args);
    }
    if args == ["library", "capabilities", "--json"] {
        return (
            0,
            json!({"schema":"mixtape.library-capabilities.v1","version":VERSION,"commands":["library organize plan","library organize preview","library organize copy","library organize status","library import-set plan","library import-set apply","library import-set status"],"scope":"synthetic_fixture_only","backend":"SafeCopy0.2.1 shared library with cooperative cancel hook","request_schema":"mixtape.library-organize-request.v1","result_schema":"mixtape.library-organize-result.v1","real_db_usb":false,"cover_write":false,"ordering":"playlist records/action order and input_index unchanged","naming":"exact saved file-plan targets; no renaming heuristic","import_set":{"request_schema":"mixtape.import-set-request.v1","plan_schema":"mixtape.import-set-plan.v1","manifest_schema":"huaidj.rekordbox-import-manifest.v1","scope":"one import folder per playlist plus the manifest the importer reads; manifest root only","inputs":"SHA-bound completed batch runs (batch-result.json)","receipts":["full_batch_replay","sha_bound_outputs_untrusted_scanner_build"],"cover_embedding":"MP3 ID3 APIC only; audio must decode identically and the APIC must hash equal the retained cover","media_tools":"pinned scan ffmpeg/ffprobe only","plan_directory":"NEW_PLAN_DIR must be a new directory inside the manifest_root of the request","plan_reuse_precheck":"read-only new/reuse projection sharing the apply publish predicate; basis=read_only_precheck, saved as reuse-precheck.json beside plan.json","rekordbox_import":"NOT_RUN; the importer writes the library"}}),
        );
    }
    let mut effects = effects::Effects::default();
    let run = (|| -> Result<(i32, Value)> {
        if args.len() < 4 || args[..2] != ["library", "organize"] {
            return Err(fail(2, "invalid_command", ""));
        }
        let op = &args[2];
        let allowed = match op.as_str() {
            "plan" => vec!["--request", "--request-sha", "--cancel-marker"],
            "preview" => vec!["--sandbox", "--review-sha", "--out"],
            "copy" => vec![
                "--sandbox",
                "--review-sha",
                "--approval",
                "--approval-sha",
                "--cancel-marker",
            ],
            "status" => vec!["--sandbox", "--review-sha"],
            _ => return Err(fail(2, "invalid_command", op)),
        };
        let mut flags = BTreeMap::new();
        let mut seen = false;
        let mut i = 3;
        while i < args.len() {
            if args[i] == "--json" && !seen {
                seen = true;
                i += 1;
                continue;
            }
            if !allowed.contains(&args[i].as_str())
                || i + 1 >= args.len()
                || flags
                    .insert(args[i].as_str(), args[i + 1].as_str())
                    .is_some()
            {
                return Err(fail(2, "invalid_flags", &args[i]));
            }
            i += 2;
        }
        if !seen {
            return Err(fail(2, "json_required", ""));
        }
        let get = |s: &str| {
            flags
                .get(s)
                .copied()
                .ok_or_else(|| fail(2, "missing_flag", s))
        };
        let marker = flags.get("--cancel-marker").map(Path::new);
        match op.as_str() {
            "plan" => Ok((
                4,
                plan(
                    Path::new(get("--request")?),
                    get("--request-sha")?,
                    marker,
                    &mut effects,
                )?,
            )),
            "preview" => Ok((
                4,
                preview(
                    Path::new(get("--sandbox")?),
                    get("--review-sha")?,
                    Path::new(get("--out")?),
                    &mut effects,
                )?,
            )),
            "copy" => copy(
                Path::new(get("--sandbox")?),
                get("--review-sha")?,
                Path::new(get("--approval")?),
                get("--approval-sha")?,
                marker,
                &mut effects,
            ),
            "status" => {
                let live = replay(Path::new(get("--sandbox")?), get("--review-sha")?)?;
                let v = safe::status(
                    Path::new(get("--sandbox")?),
                    &live.review.safe_review_sha256,
                )
                .map_err(safe_error)?;
                Ok((
                    0,
                    json!({"status":"status_verified","review_sha256":get("--review-sha")?,"safe_copy":v}),
                ))
            }
            _ => unreachable!(),
        }
    })();
    let (code, mut value) = match run {
        Ok((c, v)) => (c, envelope(c, v)),
        Err(e) => (
            e.exit,
            envelope(
                e.exit,
                json!({"status":if e.exit==2{"invalid_request"}else if e.exit==5{"cancelled"}else if e.exit==4{"conflict"}else{"failed"},"error":{"code":e.code,"detail":e.detail}}),
            ),
        ),
    };
    value["side_effects"] = effects.finish(&value);
    (code, value)
}
