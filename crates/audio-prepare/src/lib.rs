//! Owned synthetic audio workflow; real library/media writer remains unsupported.
pub mod health_scan;
mod metadata_backfill;
mod metadata_edit;
mod native_prepare;
mod prepare_apply;
pub mod quality;
pub mod quality_comment;
mod spectral;
use huaidj_identity_cover::source_index::{file_identity, local_absolute, no_links, read_lease};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Stdio,
};
const VERSION: &str = env!("CARGO_PKG_VERSION");
pub fn trusted_scanner_pair(
    exe_sha: &str,
    manifest_sha: &str,
) -> Result<(&'static str, &'static str, &'static str)> {
    native_prepare::trusted_scanner_pair(exe_sha, manifest_sha)
}
#[repr(C)]
struct WinInfo {
    fields: [u32; 13],
}
#[link(name = "kernel32")]
extern "system" {
    fn GetFileInformationByHandle(handle: *mut std::ffi::c_void, info: *mut WinInfo) -> i32;
}
fn ordinary(f: &File) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    let mut i = WinInfo { fields: [0; 13] };
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut i) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let m = f.metadata().map_err(|e| e.to_string())?;
    if !m.is_file()
        || m.file_attributes() & 0x400 != 0
        || i.fields[10] != 1
        || m.len() > 8 * 1024 * 1024 * 1024
    {
        return Err("ordinary_single_link_file_required".into());
    }
    Ok(())
}
type Result<T> = std::result::Result<T, String>;
#[derive(Debug)]
struct CliError {
    code: i32,
    detail: String,
}
impl CliError {
    fn invalid(detail: impl Into<String>) -> Self {
        Self {
            code: 2,
            detail: detail.into(),
        }
    }
}
impl From<String> for CliError {
    fn from(detail: String) -> Self {
        Self { code: 3, detail }
    }
}
impl From<&str> for CliError {
    fn from(detail: &str) -> Self {
        detail.to_owned().into()
    }
}
fn load_request<T: for<'a> Deserialize<'a>>(p: &Path) -> std::result::Result<T, CliError> {
    // Filesystem/dependency failures retain exit3; syntax/type/schema failures are exit2.
    let raw = bytes(p)?;
    serde_json::from_slice(&raw).map_err(|e| CliError::invalid(e.to_string()))
}
fn result_envelope(code: i32, mut value: Value) -> Value {
    value["schema"] = json!("mixtape.audio-prepare-result.v2");
    value["version"] = json!(VERSION);
    value["exit_code"] = json!(code);
    if value.get("cover").is_none() {
        value["cover"] = json!("not_run");
    }
    value["source_authenticity"] = json!("unknown");
    if value.get("items").is_none() {
        value["items"] = json!([]);
    }
    value["summary_zh"] = json!(match (code, value["status"].as_str()) {
        (0, _) => "转换输出已核验，本次完整音频检查通过。",
        (2, _) => "请求无效，未启动转换；请检查参数、JSON字段和任务范围。",
        (4, Some("needs_review")) => "音频准备已通过，封面候选仍需审阅；未写入媒体、数据库或 USB。",
        (4, Some("conflict")) => "输出目录已存在，任务未启动；原目录和结果未覆盖。",
        (4, _) => "部分输入通过；请查看逐项失败原因。",
        (5, _) => "任务取消；未检查项保留 not_run。",
        _ => "准备未完成；请查看结构化错误和子进程回执。",
    });
    value
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Debug)]
struct Plan {
    schema: String,
    sources: Vec<PathBuf>,
    preset: String,
    analyze_quality: bool,
    #[serde(default)]
    cover: Option<CoverOptions>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CoverOptions {
    scan_request: PathBuf,
    probe_prepared_wav: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tool {
    path: PathBuf,
    sha256: String,
    version: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tools {
    schema: String,
    converter: Tool,
    conversion_ffmpeg: Tool,
    scanner: Tool,
    scanner_manifest: Tool,
    scan_ffmpeg: Tool,
    scan_ffprobe: Tool,
}
/// Pure lexical validation only. No stat, media read, lease or authorization.
/// Runtime execution must still perform all no-links, pins and Lease checks.
pub fn validate_owned_output(owned: &Path, out: &Path) -> Result<()> {
    huaidj_conversion_outcome::validate_local_path(owned)?;
    huaidj_conversion_outcome::validate_local_path(out)?;
    if out == owned || !out.starts_with(owned) {
        return Err("out_must_be_inside_workdir".into());
    }
    Ok(())
}
fn validate_plan_parameters(plan: &Plan) -> Result<()> {
    if plan.schema != "mixtape.audio-prepare-request.v1"
        || plan.sources.is_empty()
        || plan.sources.len() > 256
        || !matches!(plan.preset.as_str(), "Original" | "Wav16" | "Flac")
    {
        return Err("invalid_plan".into());
    }
    Ok(())
}
fn validate_scope(plan: &Plan, owned: &Path, out: &Path) -> Result<()> {
    validate_plan_parameters(plan)?;
    validate_owned_output(owned, out)?;
    for source in &plan.sources {
        huaidj_conversion_outcome::validate_local_path(source)?;
        if !source.starts_with(owned) || source == owned || source.starts_with(out) {
            return Err("source_outside_owned_workdir".into());
        }
    }
    if let Some(c) = &plan.cover {
        huaidj_conversion_outcome::validate_local_path(&c.scan_request)?;
        if !c.scan_request.starts_with(owned) || c.scan_request.starts_with(out) {
            return Err("cover_manifest_outside_owned_workdir".into());
        }
    }
    Ok(())
}
/// Validate a strict existing Plan v1 request against explicit lexical scope.
/// A successful result is structurally valid and remains entirely unverified.
pub fn validate_plan_scope(raw: &[u8], owned: &Path, out: &Path) -> Result<()> {
    let plan: Plan = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    validate_scope(&plan, owned, out)
}
/// Metadata-only validation for the shared native request; opens no files.
pub fn validate_native_plan_scope(raw: &[u8], owned: &Path, out: &Path) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct NativePlan {
        schema: String,
        sources: Vec<PathBuf>,
        conversion: huaidj_conversion_core::native::Options,
    }
    let plan: NativePlan = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    if plan.schema != "mixtape.audio-prepare-request.v2"
        || plan.sources.is_empty()
        || plan.sources.len() > 256
    {
        return Err("invalid_native_plan".into());
    }
    plan.conversion.validate().map_err(|e| e.to_string())?;
    validate_owned_output(owned, out)?;
    for source in &plan.sources {
        huaidj_conversion_outcome::validate_local_path(source)?;
        if !source.starts_with(owned) || source == owned || source.starts_with(out) {
            return Err("source_outside_owned_workdir".into());
        }
    }
    Ok(())
}
fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn bytes(p: &Path) -> Result<Vec<u8>> {
    let f = read_lease(p)?;
    if f.metadata().map_err(|e| e.to_string())?.len() > 8 * 1024 * 1024 {
        return Err("document_limit".into());
    }
    let mut b = Vec::new();
    f.take(8 * 1024 * 1024 + 1)
        .read_to_end(&mut b)
        .map_err(|e| e.to_string())?;
    Ok(b)
}
fn load<T: for<'a> Deserialize<'a>>(p: &Path) -> Result<T> {
    serde_json::from_slice(&bytes(p)?).map_err(|e| e.to_string())
}
fn write(p: &Path, b: &[u8]) -> Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .map_err(|e| format!("create {}: {e}", p.display()))?;
    f.write_all(b)
        .and_then(|_| f.sync_all())
        .map_err(|e| e.to_string())
}
fn save(p: &Path, v: &Value) -> Result<()> {
    write(p, &serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?)
}
fn pin_dirs(p: &Path) -> Result<Vec<File>> {
    let mut dirs: Vec<_> = p.ancestors().collect();
    dirs.reverse();
    let mut pins = Vec::new();
    for d in dirs {
        let f = OpenOptions::new()
            .access_mode(0)
            .share_mode(1)
            .custom_flags(0x02200000)
            .open(d)
            .map_err(|e| format!("pin {}: {e}", d.display()))?;
        let m = f.metadata().map_err(|e| e.to_string())?;
        if !m.is_dir() || m.file_attributes() & 0x400 != 0 {
            return Err("reparse_directory".into());
        }
        pins.push(f);
    }
    Ok(pins)
}
struct Lease {
    file: File,
    _dirs: Vec<File>,
    fact: Value,
}
impl Lease {
    fn open(p: &Path) -> Result<Self> {
        huaidj_conversion_outcome::validate_local_path(p)?;
        local_absolute(p)?;
        let dirs = pin_dirs(p.parent().ok_or("parent_required")?)?;
        let file = read_lease(p)?;
        ordinary(&file)?;
        let fact = Self::fact(&file, p)?;
        Ok(Self {
            file,
            _dirs: dirs,
            fact,
        })
    }
    fn fact(f: &File, p: &Path) -> Result<Value> {
        let mut reader = f.try_clone().map_err(|e| e.to_string())?;
        reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let mut h = Sha256::new();
        let mut b = [0; 65536];
        loop {
            let n = reader.read(&mut b).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            h.update(&b[..n]);
        }
        Ok(
            json!({"path":p,"sha256":format!("{:x}",h.finalize()),"bytes":f.metadata().map_err(|e|e.to_string())?.len(),"file_id":file_identity(f)?}),
        )
    }
    fn check(&self) -> Result<()> {
        let p = Path::new(self.fact["path"].as_str().ok_or("path")?);
        if Self::fact(&self.file, p)? != self.fact {
            return Err("lease_content_changed".into());
        }
        let reopened = read_lease(p)?;
        if file_identity(&reopened)? != self.fact["file_id"].as_str().ok_or("identity")? {
            return Err("path_identity_changed".into());
        }
        Ok(())
    }
}
fn tool(t: &Tool) -> Result<Lease> {
    let l = Lease::open(&t.path)?;
    if l.fact["sha256"].as_str() != Some(&t.sha256.to_lowercase()) {
        return Err(format!("tool_sha_mismatch: {}", t.path.display()));
    }
    if let Some(v) = &t.version {
        let o = huaidj_conversion_core::subprocess::background(&t.path)
            .arg("-version")
            .output()
            .map_err(|e| e.to_string())?;
        if !o.status.success()
            || std::str::from_utf8(&o.stdout)
                .map_err(|e| e.to_string())?
                .lines()
                .next()
                != Some(v)
        {
            return Err("tool_version_mismatch".into());
        }
    }
    Ok(l)
}
fn capture(exe: &Path, args: &[String], root: &Path, label: &str) -> Result<(i32, PathBuf)> {
    let stdout = root.join(format!("{label}.stdout"));
    let stderr = root.join(format!("{label}.stderr"));
    let out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stdout)
        .map_err(|e| e.to_string())?;
    let err = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stderr)
        .map_err(|e| e.to_string())?;
    let status = huaidj_conversion_core::subprocess::background(exe)
        .args(args)
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .status()
        .map_err(|e| e.to_string())?;
    let code = status.code().ok_or("process_without_exit_code")?;
    save(
        &root.join(format!("{label}.process.json")),
        &json!({"executable":exe,"argv":args,"exit":code,"stdout_sha256":hash(&bytes(&stdout)?),"stderr_sha256":hash(&bytes(&stderr)?)}),
    )?;
    Ok((code, stdout))
}
fn cancelled(marker: Option<&Path>) -> Result<bool> {
    match marker {
        None => Ok(false),
        Some(p) => match fs::symlink_metadata(p) {
            Ok(m) if m.is_file() && m.file_attributes() & 0x400 == 0 => Ok(true),
            Ok(_) => Err("unsafe_cancel_marker".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("cancel_marker: {e}")),
        },
    }
}
fn scan_contract(
    job: &Value,
    report: &Value,
    outputs: &[Value],
    exit: i32,
    run: &Path,
) -> Result<()> {
    let expected = match exit {
        0 => "completed",
        4 => "partial",
        5 => "cancelled",
        3 => "failed",
        _ => return Err("scanner_process_error".into()),
    };
    if job["schema"] != "urn:mixtape:job-result:1"
        || job["status"] != expected
        || report["schema"] != "urn:mixtape:audio-check:report:1"
        || job["output_root"] != json!(run)
    {
        return Err("scan_schema_status_root".into());
    }
    for k in ["run_id", "request_sha256", "build", "package", "status"] {
        if job[k] != report[k] {
            return Err(format!("scan_report_mismatch: {k}"));
        }
    }
    if !matches!(
        job["build"]["version"].as_str(),
        Some("0.3.3-ai.1" | "0.3.4-aac.1" | "0.3.4-aac.2" | "0.3.4-aac.3" | "0.3.5-formats.2")
    ) || job["package"]["version"] != job["build"]["version"]
    {
        return Err("scanner_version".into());
    }
    let ji = job["items"].as_array().ok_or("scan_items")?;
    let ri = report["items"].as_array().ok_or("report_items")?;
    if ji.len() != outputs.len() || ri.len() != outputs.len() {
        return Err("scan_item_conservation".into());
    }
    for (i, (j, r)) in ji.iter().zip(ri).enumerate() {
        if j["input_id"] != format!("input-{i}")
            || r["input_id"] != j["input_id"]
            || r["path"] != outputs[i]["path"]
        {
            return Err("scan_input_binding".into());
        }
        for k in ["status", "observed_sha256", "observed_size_bytes", "error"] {
            if j[k] != r[k] {
                return Err("scan_item_report_disagreement".into());
            }
        }
        let s = j["status"].as_str().ok_or("scan_item_status")?;
        if !matches!(s, "success" | "failed" | "cancelled") {
            return Err("unknown_scan_status".into());
        }
        if s == "success"
            && (r["decode_integrity"] != "completed"
                || r["pcm_integrity"] != "completed"
                || r["source_authenticity"] != "unknown")
        {
            return Err("scan_success_scope".into());
        }
        if s == "success"
            && !matches!(
                r["facts"]["container"].as_str(),
                Some(
                    "wav"
                        | "flac"
                        | "mp3"
                        | "aac"
                        | "m4a"
                        | "aiff"
                        | "ogg"
                        | "asf"
                        | "wv"
                        | "caf"
                        | "ape"
                )
            )
        {
            return Err("scan_success_container_missing".into());
        }
        if s == "success"
            && matches!(
                r["facts"]["container"].as_str(),
                Some("aiff" | "ogg" | "asf" | "wv" | "caf" | "ape")
            )
            && job["build"]["version"] != "0.3.5-formats.2"
        {
            return Err("scan_extended_container_revision".into());
        }
        if s == "success" && matches!(r["facts"]["container"].as_str(), Some("aac" | "m4a")) {
            let kind = r["facts"]["container"].as_str().unwrap();
            let check = if kind == "aac" {
                "bounded_adts_frames"
            } else {
                "bounded_m4a_sample_extents"
            };
            let structure_kind = if kind == "aac" { "adts" } else { "m4a" };
            if !matches!(
                job["build"]["version"].as_str(),
                Some("0.3.4-aac.1" | "0.3.4-aac.2" | "0.3.4-aac.3" | "0.3.5-formats.2")
            ) || r["structural_check"] != check
                || r["aac_structure"]["status"] != "passed"
                || r["aac_structure"]["kind"] != structure_kind
                || r["aac_structure"]["profile"] != "LC"
            {
                return Err("scan_aac_structure_scope".into());
            }
        }
        if (s == "success" || !j["observed_sha256"].is_null())
            && (j["observed_sha256"] != outputs[i]["sha256"]
                || j["observed_size_bytes"] != outputs[i]["bytes"])
        {
            return Err("scan_output_sha_binding".into());
        }
    }
    let successes = ji.iter().filter(|v| v["status"] == "success").count();
    let failures = ji.iter().filter(|v| v["status"] == "failed").count();
    let cancels = ji.iter().filter(|v| v["status"] == "cancelled").count();
    if (expected == "completed" && successes != ji.len())
        || (expected == "partial" && (successes == 0 || failures == 0 || cancels != 0))
        || (expected == "failed" && (failures != ji.len()))
    {
        return Err("scan_status_conservation".into());
    }
    Ok(())
}

fn execute(
    plan: &Plan,
    tools: &Tools,
    root: &Path,
    marker: Option<&Path>,
    source_leases: &[Lease],
) -> Result<(i32, Value)> {
    let mut items:Vec<Value>=plan.sources.iter().map(|p|json!({"source":p,"conversion":"not_run","audio_integrity":"not_run","cover":"not_run","source_authenticity":"unknown"})).collect();
    if cancelled(marker)? {
        for x in &mut items {
            x["conversion"] = json!("cancelled");
        }
        return Ok((
            5,
            json!({"status":"cancelled","items":items,"conversion":null,"scan":null}),
        ));
    }
    let output = root.join("converted");
    let mut entries = Vec::new();
    for (i, p) in plan.sources.iter().enumerate() {
        let req = root.join(format!("item-{i}.json"));
        save(
            &req,
            &json!({"RequestId":hash(format!("{}:{i}",root.display()).as_bytes())[..32],"SourcePath":p,"OutputDirectory":output,"RelativeDirectory":"","PreserveFolders":false,"Preset":plan.preset,"SampleRate":null,"Device":null,"OutputNameOverride":null,"FetchMissingCover":false,"AnalyzeQuality":plan.analyze_quality,"KeyFile":null,"Database":null}),
        )?;
        entries.push(json!({"RequestPath":req,"RequestSha256":hash(&bytes(&req)?)}));
    }
    let req = root.join("batch.json");
    save(
        &req,
        &json!({"BatchId":hash(root.to_string_lossy().as_bytes())[..32],"OutputDirectory":output,"Items":entries}),
    )?;
    let req_hash = hash(&bytes(&req)?);
    let mut request_pins = Vec::new();
    for i in 0..plan.sources.len() {
        request_pins.push(Lease::open(&root.join(format!("item-{i}.json")))?);
    }
    request_pins.push(Lease::open(&req)?);
    let mut args = vec![
        "conversion".into(),
        "batch".into(),
        "--request".into(),
        req.display().to_string(),
        "--workspace".into(),
        root.join("conversion-run").display().to_string(),
        "--ffmpeg".into(),
        tools.conversion_ffmpeg.path.display().to_string(),
    ];
    if let Some(m) = marker {
        args.extend(["--cancel-marker".into(), m.display().to_string()]);
    }
    let (exit, captured) = capture(&tools.converter.path, &args, root, "conversion")?;
    let _capture_pin = Lease::open(&captured)?;
    let owned_root = std::env::current_dir().map_err(|e| e.to_string())?;
    let conversion = huaidj_conversion_outcome::evaluate(
        &owned_root,
        &req,
        &req_hash,
        &captured,
        "batch",
        exit,
    )?;
    save(&root.join("conversion-outcome.json"), &conversion)?;
    for l in source_leases {
        l.check()?;
    }
    let converted = conversion["items"].as_array().ok_or("conversion_items")?;
    for (i, c) in converted.iter().enumerate() {
        items[i]["conversion"] = c.clone();
    }
    for x in items.iter_mut().skip(converted.len()) {
        x["conversion"] = json!("cancelled_not_processed");
    }
    let mut unique = Vec::new();
    for o in conversion["verified_outputs"].as_array().ok_or("outputs")? {
        if !unique.iter().any(|v: &Value| v["path"] == o["path"]) {
            unique.push(o.clone());
        }
    }
    let outputs = unique.as_slice();
    let leases: Vec<Lease> = outputs
        .iter()
        .map(|o| {
            let l = Lease::open(Path::new(o["path"].as_str().ok_or("output_path")?))?;
            if l.fact["sha256"] != o["sha256"] || l.fact["bytes"] != o["bytes"] {
                return Err("output_changed_before_scan".into());
            }
            Ok(l)
        })
        .collect::<Result<_>>()?;
    let output_facts: Vec<Value> = leases.iter().map(|l| l.fact.clone()).collect();
    let mut scan = Value::Null;
    let mut report = Value::Null;
    if !outputs.is_empty() && conversion["outcome"] != "cancelled" && !cancelled(marker)? {
        let list = root.join("scan-list.json");
        save(
            &list,
            &json!(outputs
                .iter()
                .map(|o| o["path"].clone())
                .collect::<Vec<_>>()),
        )?;
        let run = root.join("scan-run");
        let mut args = vec![
            "--scan-audio".into(),
            list.display().to_string(),
            run.display().to_string(),
            "--tools-dir".into(),
            tools
                .scan_ffmpeg
                .path
                .parent()
                .ok_or("tools_parent")?
                .display()
                .to_string(),
            "--manifest".into(),
            tools.scanner_manifest.path.display().to_string(),
            "--json".into(),
        ];
        if let Some(m) = marker {
            args.extend(["--cancel-marker".into(), m.display().to_string()]);
        }
        let (exit, stdout) = capture(&tools.scanner.path, &args, root, "scan")?;
        let _scan_capture_pin = Lease::open(&stdout)?;
        let _scan_artifact_pins = [
            Lease::open(&run.join("report.json"))?,
            Lease::open(&run.join("report.html"))?,
            Lease::open(&run.join("job_request.json"))?,
        ];
        scan = load(&stdout)?;
        let job_bytes = bytes(&run.join("job_request.json"))?;
        let job_request: Value = serde_json::from_slice(&job_bytes).map_err(|e| e.to_string())?;
        if scan["request_sha256"] != hash(&job_bytes)
            || scan["build"]["sha256"] != tools.scanner.sha256.to_lowercase()
            || scan["package"]["sha256"] != tools.scanner_manifest.sha256.to_lowercase()
            || job_request["schema"] != "urn:mixtape:job-request:1"
            || job_request["output_root"] != json!(&run)
            || job_request["inputs"].as_array().map(|a| a.len()) != Some(outputs.len())
        {
            return Err("scan_job_binding".into());
        }
        for (i, o) in outputs.iter().enumerate() {
            if job_request["inputs"][i]["path"] != o["path"]
                || job_request["inputs"][i]["input_id"] != format!("input-{i}")
            {
                return Err("scan_job_input_binding".into());
            }
        }
        let artifacts = scan["artifacts"].as_array().ok_or("scan_artifacts")?;
        if artifacts.len() != 2 {
            return Err("artifact_count".into());
        }
        for name in ["report.json", "report.html"] {
            let a: Vec<_> = artifacts
                .iter()
                .filter(|a| a["relative_path"] == name)
                .collect();
            if a.len() != 1 {
                return Err("artifact_names".into());
            }
            if a[0]["source_input_ids"]
                != json!((0..outputs.len())
                    .map(|i| format!("input-{i}"))
                    .collect::<Vec<_>>())
            {
                return Err("artifact_input_binding".into());
            }
            let b = bytes(&run.join(name))?;
            if a[0]["sha256"] != hash(&b) || a[0]["size_bytes"] != b.len() as u64 {
                return Err("artifact_sha_size".into());
            }
        }
        report = load(&run.join("report.json"))?;
        scan_contract(&scan, &report, outputs, exit, &run)?;
        for (i, c) in converted.iter().enumerate() {
            if matches!(c["Status"].as_str(), Some("成功" | "已存在")) {
                let at = outputs
                    .iter()
                    .position(|o| o["path"] == c["OutputPath"])
                    .ok_or("scan_mapping")?;
                items[i]["audio_integrity"] = report["items"][at].clone();
            }
        }
    }
    for l in source_leases.iter().chain(leases.iter()) {
        l.check()?;
    }
    let ready = items
        .iter()
        .filter(|x| x["audio_integrity"]["status"] == "success")
        .count();
    let cover_result = if ready > 0 && !cancelled(marker)? {
        let successful: Vec<Value> = output_facts
            .iter()
            .filter(|o| {
                report["items"].as_array().is_some_and(|xs| {
                    xs.iter()
                        .any(|x| x["path"] == o["path"] && x["status"] == "success")
                })
            })
            .cloned()
            .collect();
        prepare_covers(plan, root, &successful, marker).unwrap_or_else(|detail| json!({"status":"failed","error":{"code":"cover_protocol_or_io","detail":detail},"scope":"new_task_outputs_only","current_db_verified":false,"write_eligible":false,"changed_count":0,"network":"not_run"}))
    } else {
        json!({"status":"not_run"})
    };
    for l in source_leases.iter().chain(leases.iter()) {
        l.check()?;
    }
    for item in &mut items {
        if item["audio_integrity"]["status"] == "success" && cover_result["status"] != "not_run" {
            item["cover"] = cover_result["decisions"]
                .as_array()
                .and_then(|ds| {
                    ds.iter()
                        .find(|d| d["protected_track"]["path"] == item["conversion"]["OutputPath"])
                })
                .map(|d| json!({"status":d["status"],"decision":d}))
                .unwrap_or_else(|| json!({"status":cover_result["status"]}));
        }
    }
    let (code, status) = if conversion["outcome"] == "cancelled"
        || scan["status"] == "cancelled"
        || cover_result["status"] == "cancelled"
        || cancelled(marker)?
    {
        (5, "cancelled")
    } else if cover_result["status"] == "failed" {
        (3, "failed")
    } else if ready == items.len()
        && matches!(
            cover_result["status"].as_str(),
            Some("needs_review" | "unresolved")
        )
    {
        (4, "needs_review")
    } else if ready == items.len() {
        (0, "completed")
    } else if ready > 0 {
        (4, "partial")
    } else {
        (3, "failed")
    };
    Ok((
        code,
        json!({"status":status,"items":items,"conversion":conversion,"scan":scan,"scan_report":report,"output_leases":output_facts,"cover":cover_result["status"],"cover_result":cover_result}),
    ))
}
fn prepare_covers(
    plan: &Plan,
    root: &Path,
    outputs: &[Value],
    marker: Option<&Path>,
) -> Result<Value> {
    let Some(options) = &plan.cover else {
        return Ok(json!({"status":"not_run"}));
    };
    let stage = root.join("cover");
    fs::create_dir(&stage).map_err(|e| e.to_string())?;
    let mut request: huaidj_identity_cover::source_index::ScanRequest =
        load(&options.scan_request)?;
    request.cancel_file = marker.map(|p| p.display().to_string());
    save(
        &stage.join("request.json"),
        &serde_json::to_value(&request).map_err(|e| e.to_string())?,
    )?;
    let tracks: Vec<huaidj_identity_cover::ExistingTrack> = outputs
        .iter()
        .enumerate()
        .map(|(i, o)| huaidj_identity_cover::ExistingTrack {
            track_id: format!("prepared-output-{i}"),
            uuid: format!("task-output-{i}"),
            path: o["path"].as_str().unwrap().to_owned(),
            file_identity: o["file_id"].as_str().map(str::to_owned),
            file_sha256: o["sha256"].as_str().map(str::to_owned),
            ..Default::default()
        })
        .collect();
    save(
        &stage.join("snapshot.json"),
        &json!({"schema":"mixtape.library-snapshot.v1","provenance":"synthetic","app_version":null,"schema_hash":null,"tracks":tracks,"lineage":[]}),
    )?;
    let mut evidence = json!({"status":"unresolved","scope":"new_task_outputs_only","snapshot_provenance":"synthetic","current_db_verified":false,"source_authenticity":"unknown","write_eligible":false,"changed_count":0,"network":"not_run","stages":[],"artifacts":[]});
    let invoke = |op: &str, options: Vec<(&str, PathBuf)>| {
        let mut args = vec!["covers".into(), "recover".into(), op.into()];
        for (flag, p) in options {
            args.extend([flag.into(), p.display().to_string()]);
        }
        if let Some(m) = marker {
            args.extend(["--cancel-file".into(), m.display().to_string()]);
        }

        huaidj_cover_workflow::cli(args)
    };
    let (scan_exit, scan) = invoke(
        "scan",
        vec![
            ("--request", stage.join("request.json")),
            ("--out", stage.join("scan")),
        ],
    );
    evidence["stages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"command":"scan","exit_code":scan_exit,"result":scan}));
    if scan_exit != 0 {
        evidence["status"] = json!(if scan_exit == 130 {
            "cancelled"
        } else {
            "failed"
        });
        return Ok(evidence);
    }
    let mut options_args = vec![
        ("--scan", stage.join("scan/scan.json")),
        ("--library-snapshot", stage.join("snapshot.json")),
        ("--out", stage.join("plan")),
    ];
    let entries: Vec<Value> = tracks
        .iter()
        .filter(|t| {
            Path::new(&t.path)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
        })
        .map(|t| json!({"track_id":t.track_id,"path":t.path}))
        .collect();
    evidence["target_probe_opt_in"] = json!(options.probe_prepared_wav);
    evidence["target_probe_format"] = json!("classic_pcm_riff_wav_only");
    if options.probe_prepared_wav && !entries.is_empty() {
        save(
            &stage.join("target-request.json"),
            &json!({"schema":"mixtape.target-probe-request.v1","roots":[root.join("converted")],"entries":entries,"max_files":256,"max_file_bytes":8589934592_u64,"page_size":32,"full_file_hash_opt_in":true,"cancel_file":null}),
        )?;
        options_args.push(("--target-probe-request", stage.join("target-request.json")));
    }
    let (plan_exit, result) = invoke("plan", options_args);
    evidence["stages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"command":"plan","exit_code":plan_exit,"result":result}));
    if !matches!(plan_exit, 0 | 2) {
        evidence["status"] = json!(if plan_exit == 130 {
            "cancelled"
        } else {
            "failed"
        });
        return Ok(evidence);
    }
    let recovery: Value = load(&stage.join("plan/plan.json"))?;
    evidence["decisions"] = recovery["decisions"].clone();
    evidence["review_count"] = recovery["review_count"].clone();
    evidence["unresolved_count"] = recovery["unresolved_count"].clone();
    evidence["target_observed_count"] = json!(recovery["target_observations"]
        .as_array()
        .map_or(0, Vec::len));
    let (preview_exit, preview) = invoke(
        "preview",
        vec![
            ("--plan", stage.join("plan/plan.json")),
            ("--out", stage.join("review")),
        ],
    );
    evidence["stages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"command":"preview","exit_code":preview_exit,"result":preview}));
    evidence["status"] = json!(if preview_exit == 130 {
        "cancelled"
    } else if !matches!(preview_exit, 0 | 2) {
        "failed"
    } else if recovery["review_count"].as_u64().unwrap_or(0) > 0 {
        "needs_review"
    } else {
        "unresolved"
    });
    for relative in [
        "scan/scan.json",
        "snapshot.json",
        "plan/plan.json",
        "review/preview.html",
        "review/candidates.json",
    ] {
        let p = stage.join(relative);
        if p.exists() {
            let b = bytes(&p)?;
            evidence["artifacts"]
                .as_array_mut()
                .unwrap()
                .push(json!({"path":p,"sha256":hash(&b),"bytes":b.len()}));
        }
    }
    Ok(evidence)
}
pub fn cli(args: &[String]) -> (i32, Value) {
    if args.first().map(String::as_str) == Some("audio")
        && matches!(args.get(1).map(String::as_str), Some("edit-plan" | "edit"))
    {
        return metadata_edit::cli(args);
    }
    if args.first().map(String::as_str) == Some("audio")
        && matches!(
            args.get(1).map(String::as_str),
            Some("backfill-suggest" | "backfill-apply")
        )
    {
        return metadata_backfill::cli(args);
    }
    if args.first().map(String::as_str) == Some("audio")
        && args.get(1).map(String::as_str) == Some("quality-comment")
    {
        return quality_comment::cli(args);
    }
    if args.starts_with(&["health".into(), "scan".into()]) {
        return health_scan::cli(args);
    }
    if args.starts_with(&["health".into(), "verify".into()]) {
        return health_scan::verify_cli(args);
    }
    if args.starts_with(&["audio".into(), "apply-plan".into()]) {
        return prepare_apply::apply(args);
    }
    if args.starts_with(&["audio".into(), "status".into()]) {
        return prepare_apply::status(args);
    }
    if args.starts_with(&["audio".into(), "prepare".into()]) {
        if let Some(pair) = args.windows(2).find(|p| p[0] == "--request") {
            if load::<Value>(Path::new(&pair[1]))
                .is_ok_and(|v| v["schema"] == "mixtape.audio-prepare-request.v2")
            {
                return native_prepare::cli(args);
            }
        }
    }
    if args == ["--version", "--json"] {
        return (
            0,
            json!({"schema":"mixtape.prepare-version.v1","version":VERSION}),
        );
    }
    if args == ["audio", "capabilities", "--json"] {
        let (code, mut value) = (
            0,
            json!({"schema":"mixtape.prepare-audio-capabilities.v1","version":VERSION,"command":"audio prepare --request ABS_JSON --tools ABS_TOOLS_JSON --out NEW_DIR [--cancel-marker ABS_PATH] --json","owned_workdir":{"request_and_tools":"the request JSON and the tools JSON must both live under the process working directory","sources":"every source path must live under the process working directory (user files are staged there first; guided prepare stages automatically)","output":"--out must be a new child directory of the process working directory","rejections":["path_outside_owned_workdir_or_inside_run","out_must_be_new_owned_child"]},"native_shared":{"request_schema":"mixtape.audio-prepare-request.v2","result_schema":"mixtape.audio-prepare-result.v3","tools_schema":"mixtape.audio-prepare-tools.v2","presets":["Original","Wav16","Wav24","Flac","Mp3","M4a","Aac","Aiff16","Ogg","Opus","Wma","Wavpack","Caf"],"inputs":["WAV","FLAC","MP3","M4A","AAC","AIF","AIFF","OGG","OPUS","WMA","WV","CAF","APE","NCM"],"sample_rates":[null,44100,48000],"cover_policy":["preserve","require"],"analyze_quality":false,"device":null,"core_stage_timeout_seconds":30,"scanner_supported_containers":["wav","flac","mp3","aac","m4a","aiff","ogg","asf","wv","caf","ape"],"scanner_version":"0.3.5-formats.2","scanner_aac_scope":"AAC-LC single audio track 44100/48000 mono/stereo; ADTS unprotected single raw block or nonfragmented M4A sample tables; optional attached artwork","aac_m4a_set_ready":true,"set_ready_condition":"fixed scanner pair, strict full decode and complete PCM; AAC retains independent structure checks; additional containers require 0.3.5-formats.2; old0.3.3 remains limited to wav/flac/mp3","original":"ordinary exact source bytes; NCM exact decoded original bytes","cover_write_scope":"new_task_outputs_only","unsupported":["devices","quality","network","real_library_cover_apply"]},"presets":["Original","Wav16","Flac"],"request_schema":"mixtape.audio-prepare-request.v1","result_schema":"mixtape.audio-prepare-result.v2","result_schema_file":"schemas/audio-prepare-result.v2.schema.json","all_prepare_terminal_results_use_envelope":true,"invalid_request_scope":"CLI/options, JSON syntax/type/unknown/duplicate/missing fields, schema/preset/count/path syntax/scope; exit2","failure_scope":"IO/unsafe-file/lease/protocol/dependency; exit3","exits":{"0":"completed","2":"invalid_request","3":"failed/protocol/dependency","4":"partial/conflict/needs_review","5":"cancelled"},"cover":"local_ncm_scan_plan_review","optional_cover":{"scan_request":"absolute owned scan JSON","probe_prepared_wav":"explicit boolean full SHA opt-in; classic PCM RIFF WAV only"},"real_library_writer":false,"source_authenticity":"unknown"}),
        );
        value["backfill"] = json!({"suggest_command":"audio backfill-suggest REQUEST SHA --json","apply_command":"audio backfill-apply PLAN SHA --json","request_schema":"mixtape.audio-backfill-request.v1","report_schema":"mixtape.audio-backfill-report.v1","plan_schema":"mixtape.audio-backfill-plan.v1","result_schema":"mixtape.audio-backfill-apply-result.v1","suggest":"read_only; only missing fields; duration from existing detection evidence (never re-decoded); non-UTF-8 tags are never silently replaced (B4-03); filename only raises a low-confidence title","writable_fields":["title","artist","album","genre","year"],"duration":"display_only_from_detection_evidence","apply":"reviewed accepted values must equal the saved report; new owned copy only; source_write:false; rb_write:false"});
        value["owned_execution_bridge"] = json!({"version":"0.5.4-prepare-apply.1","apply_command":"audio apply-plan --plan ABS_JSON --plan-sha256 SHA --request ABS_JSON --request-sha256 SHA --tools ABS_JSON --tools-sha256 SHA --out NEW_DIR --json","status_command":"audio status --run ABS_DIR --result-sha256 SHA --json","request_schema":"mixtape.prepare-owned-execution-request.v1","result_schema":"mixtape.prepare-apply-result.v1","max_sources":1,"presets":["Original","Wav16","Wav24","Flac","Mp3","M4a","Aac","Aiff16","Ogg","Opus","Wma","Wavpack","Caf"],"metadata_plan_permissions_promoted":false,"rb_write":false,"library_write":false});
        value["quality_comment"] = quality_comment::capabilities();
        return (code, value);
    }
    let result = (|| -> std::result::Result<(i32, Value), CliError> {
        if args.len() < 3 || args[..2] != ["audio", "prepare"] {
            return Err(CliError::invalid("invalid_command"));
        }
        let mut flags = BTreeMap::new();
        let mut json_seen = false;
        let mut i = 2;
        while i < args.len() {
            if args[i] == "--json" && !json_seen {
                json_seen = true;
                i += 1;
                continue;
            }
            if !matches!(
                args[i].as_str(),
                "--request" | "--tools" | "--out" | "--cancel-marker"
            ) || i + 1 >= args.len()
                || flags
                    .insert(args[i].as_str(), args[i + 1].as_str())
                    .is_some()
            {
                return Err(CliError::invalid("invalid_options"));
            }
            i += 2;
        }
        if !json_seen {
            return Err(CliError::invalid("json_required"));
        }
        let get = |k| {
            flags
                .get(k)
                .copied()
                .ok_or_else(|| CliError::invalid(format!("missing {k}")))
        };
        let req = Path::new(get("--request")?);
        let tools_path = Path::new(get("--tools")?);
        let out_path = Path::new(get("--out")?);
        huaidj_conversion_outcome::validate_local_path(out_path).map_err(CliError::invalid)?;
        let out = local_absolute(out_path)?;
        huaidj_conversion_outcome::validate_local_path(req).map_err(CliError::invalid)?;
        huaidj_conversion_outcome::validate_local_path(tools_path).map_err(CliError::invalid)?;
        let _request_pin = Lease::open(req)?;
        let _tools_config_pin = Lease::open(tools_path)?;
        let plan: Plan = load_request(req)?;
        validate_plan_parameters(&plan).map_err(CliError::invalid)?;
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        validate_scope(&plan, &cwd, &out).map_err(CliError::invalid)?;
        if out.exists() {
            return Ok((
                4,
                json!({"status":"conflict","error":{"code":"output_exists","detail":out},"items":[]}),
            ));
        }
        let _out_dirs = pin_dirs(out.parent().ok_or("out_parent")?)?;
        no_links(&cwd)?;
        let marker = flags.get("--cancel-marker").map(Path::new);
        if let Some(m) = marker {
            huaidj_conversion_outcome::validate_local_path(m).map_err(CliError::invalid)?;
            local_absolute(m)?;
            if !m.starts_with(&cwd) || m.starts_with(&out) {
                return Err(CliError::invalid("marker_must_be_in_workdir_outside_run"));
            }
            no_links(m.parent().ok_or("marker_parent")?)?;
            cancelled(Some(m))?;
        }
        let mut source_leases = Vec::new();
        for p in &plan.sources {
            huaidj_conversion_outcome::validate_local_path(p).map_err(CliError::invalid)?;
            local_absolute(p)?;
            if !p.starts_with(&cwd) || p.starts_with(&out) {
                return Err(CliError::invalid("source_outside_owned_workdir"));
            }
            source_leases.push(Lease::open(p)?);
        }
        // Explicit local cover manifests cannot escape this owned workspace.
        let mut cover_pins = Vec::new();
        let mut cover_dirs = Vec::new();
        if let Some(c) = &plan.cover {
            huaidj_conversion_outcome::validate_local_path(&c.scan_request)
                .map_err(CliError::invalid)?;
            if !c.scan_request.starts_with(&cwd) || c.scan_request.starts_with(&out) {
                return Err(CliError::invalid("cover_manifest_outside_owned_workdir"));
            }
            cover_dirs.extend(pin_dirs(
                c.scan_request.parent().ok_or("cover_manifest_parent")?,
            )?);
            cover_pins.push(Lease::open(&c.scan_request)?.file);
            let q: huaidj_identity_cover::source_index::ScanRequest =
                load_request(&c.scan_request)?;
            if q.schema != "mixtape.recover-request.v1"
                || q.max_files == 0
                || q.max_files > 256
                || q.files.len() > q.max_files
                || q.roots.is_empty()
                || q.roots.len() > 32
                || q.page_size == 0
                || q.page_size > 1000
                || q.max_file_bytes == 0
                || q.max_file_bytes > 8589934592
                || q.cancel_file.is_some()
            {
                return Err(CliError::invalid("cover_request_schema_scope_or_cancel"));
            }
            for r in &q.roots {
                let p = Path::new(r);
                huaidj_conversion_outcome::validate_local_path(p).map_err(CliError::invalid)?;
                if !p.starts_with(&cwd) || p.starts_with(&out) {
                    return Err(CliError::invalid("cover_root_outside_owned_workdir"));
                }
                cover_dirs.extend(pin_dirs(p)?);
            }
            for entry in &q.files {
                let p = Path::new(&entry.path);
                huaidj_conversion_outcome::validate_local_path(p).map_err(CliError::invalid)?;
                if !p.starts_with(&cwd) || p.starts_with(&out) {
                    return Err(CliError::invalid("cover_source_outside_owned_workdir"));
                }
                cover_dirs.extend(pin_dirs(p.parent().ok_or("cover_parent")?)?);
                let file = read_lease(p)?;
                ordinary(&file)?;
                cover_pins.push(file);
            }
        }
        let tools: Tools = load_request(tools_path)?;
        if tools.schema != "mixtape.audio-prepare-tools.v1"
            || tools.scan_ffmpeg.path.parent() != tools.scan_ffprobe.path.parent()
        {
            return Err(CliError::invalid("tools_schema_directory"));
        }
        for (t, expected) in [
            (
                &tools.converter,
                "10aeeb87a320c0f6d390131c86bab9b229f4f40435b88e93e8c6e67c3b89436a",
            ),
            (
                &tools.conversion_ffmpeg,
                "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3",
            ),
            (
                &tools.scanner,
                "59511b5b0ff4b2bc733f7742f908aee7ca6c5e30ca46ac50621b13fda607d358",
            ),
            (
                &tools.scan_ffmpeg,
                "05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740",
            ),
            (
                &tools.scan_ffprobe,
                "51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b",
            ),
        ] {
            if t.sha256.to_lowercase() != expected {
                return Err("untrusted_tool_identity".into());
            }
        }
        let tool_pins = [
            tool(&tools.converter)?,
            tool(&tools.conversion_ffmpeg)?,
            tool(&tools.scanner)?,
            tool(&tools.scanner_manifest)?,
            tool(&tools.scan_ffmpeg)?,
            tool(&tools.scan_ffprobe)?,
        ];
        let manifest: Value = load(&tools.scanner_manifest.path)?;
        if manifest["schema"] != "urn:mixtape:audio-check:package:1"
            || manifest["version"] != "0.3.3-ai.1"
            || manifest["exe_sha256"] != tool_pins[2].fact["sha256"]
            || manifest["exe_size_bytes"] != tool_pins[2].fact["bytes"]
        {
            return Err("scanner_manifest_mismatch".into());
        }
        fs::create_dir(&out).map_err(|e| e.to_string())?;
        let _run_dirs = pin_dirs(&out)?;
        let request_bytes = bytes(req)?;
        save(
            &out.join("input-binding.json"),
            &json!({"request_sha256":hash(&request_bytes),"tools_config_sha256":hash(&bytes(tools_path)?),"sources":source_leases.iter().map(|l|l.fact.clone()).collect::<Vec<_>>(),"tools":tool_pins.iter().map(|l|l.fact.clone()).collect::<Vec<_>>()}),
        )?;
        let (code, mut v) = match execute(&plan, &tools, &out, marker, &source_leases) {
            Ok(v) => v,
            Err(e) => (
                3,
                json!({"status":"failed","error":{"code":"workflow_protocol_or_io","detail":e},"items":plan.sources.iter().map(|p|json!({"source":p,"conversion":"unverified","audio_integrity":"not_run","cover":"not_run","source_authenticity":"unknown"})).collect::<Vec<_>>()}),
            ),
        };
        // Keep an already verified conversion axis when a later scanner stage fails.
        if v.get("error").is_some() && out.join("conversion-outcome.json").exists() {
            let previous: Value = load(&out.join("conversion-outcome.json"))?;
            if let Some(converted) = previous["items"].as_array() {
                for (i, c) in converted.iter().enumerate() {
                    v["items"][i]["conversion"] = c.clone();
                }
                for x in v["items"]
                    .as_array_mut()
                    .ok_or("items")?
                    .iter_mut()
                    .skip(converted.len())
                {
                    x["conversion"] = json!("cancelled_not_processed");
                }
            }
            v["conversion"] = previous;
        }
        for l in tool_pins.iter().chain(source_leases.iter()) {
            l.check()?;
        }
        v["input_after"] = json!(source_leases
            .iter()
            .map(|l| Lease::fact(&l.file, Path::new(l.fact["path"].as_str().unwrap())))
            .collect::<Result<Vec<_>>>()?);
        v = result_envelope(code, v);
        save(&out.join("prepare-result.json"), &v)?;
        Ok((code, v))
    })();
    match result {
        Ok((code, value)) => (code, result_envelope(code, value)),
        Err(e) => {
            let status = if e.code == 2 {
                "invalid_request"
            } else {
                "failed"
            };
            let error_code = if e.code == 2 {
                "invalid_request"
            } else {
                "preflight_or_io"
            };
            (
                e.code,
                result_envelope(
                    e.code,
                    json!({"status":status,"error":{"code":error_code,"detail":e.detail},"items":[]}),
                ),
            )
        }
    }
}

/// A caller-owned ordinary file, full bytes/SHA/FileID and ancestors pinned.
pub struct OwnedFile {
    inner: Lease,
}
/// Ordinary read-only source/tool pin, without granting caller-owned output rights.
pub struct ReadOnlyFile(OwnedFile);
/// Reuse the ordinary-file gate for a caller's read-only, no-follow shared handle.
/// This checks single-link/type/size only; it grants no output ownership.
pub fn validate_ordinary_read_handle(file: &File) -> Result<()> {
    ordinary(file)
}
impl ReadOnlyFile {
    pub fn open(p: &Path) -> Result<Self> {
        Ok(Self(OwnedFile {
            inner: Lease::open(p)?,
        }))
    }
}
impl std::ops::Deref for ReadOnlyFile {
    type Target = OwnedFile;
    fn deref(&self) -> &OwnedFile {
        &self.0
    }
}
impl OwnedFile {
    pub fn open(p: &Path) -> Result<Self> {
        huaidj_conversion_outcome::validate_local_path(p)?;
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        if !p.starts_with(&cwd) {
            return Err("owned_workdir_required".into());
        }
        Ok(Self {
            inner: Lease::open(p)?,
        })
    }
    pub fn fact(&self) -> Value {
        self.inner.fact.clone()
    }
    pub fn json(&self) -> Result<Value> {
        load(Path::new(self.inner.fact["path"].as_str().unwrap()))
    }
    pub fn raw(&self) -> Result<Vec<u8>> {
        bytes(Path::new(self.inner.fact["path"].as_str().unwrap()))
    }
    pub fn raw_limit(&self, limit: u64) -> Result<Vec<u8>> {
        if limit > 32 * 1024 * 1024 {
            return Err("document_limit".into());
        }
        self.read_bounded_document(limit)
    }
    /// Large scanner aggregate only; ordinary request documents stay capped at 32 MiB.
    pub fn scan_aggregate_bytes(&self) -> Result<Vec<u8>> {
        self.read_bounded_document(128 * 1024 * 1024)
    }
    /// Protected full-library snapshots and plans can exceed ordinary requests.
    /// Keep their separate 128 MiB bound and the same SHA/FileID/no-follow gate;
    /// raw_limit remains capped at 32 MiB for ordinary request documents.
    pub fn organization_document_bytes(&self) -> Result<Vec<u8>> {
        self.read_bounded_document(128 * 1024 * 1024)
    }
    fn read_bounded_document(&self, limit: u64) -> Result<Vec<u8>> {
        if self.inner.fact["bytes"].as_u64().unwrap_or(u64::MAX) > limit {
            return Err("document_limit".into());
        }
        let mut f = self.inner.file.try_clone().map_err(|e| e.to_string())?;
        f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let mut raw = Vec::new();
        f.take(limit + 1)
            .read_to_end(&mut raw)
            .map_err(|e| e.to_string())?;
        if raw.len() as u64 > limit || json!(hash(&raw)) != self.inner.fact["sha256"] {
            return Err("document_hash_or_limit".into());
        }
        self.inner.check()?;
        Ok(raw)
    }
    pub fn check(&self) -> Result<()> {
        self.inner.check()
    }
    pub fn intake_copy(&self, p: &Path) -> Result<()> {
        if self.inner.fact["bytes"].as_u64().unwrap() > 2 * 1024 * 1024 * 1024 {
            return Err("intake_limit_2GiB".into());
        }
        let _parents = pin_dirs(p.parent().ok_or("intake_parent")?)?;
        let mut src = self.inner.file.try_clone().map_err(|e| e.to_string())?;
        src.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(1)
            .open(p)
            .map_err(|e| e.to_string())?;
        std::io::copy(&mut src, &mut out).map_err(|e| e.to_string())?;
        out.sync_all().map_err(|e| e.to_string())?;
        drop(out);
        let new = Lease::open(p)?;
        if new.fact["sha256"] != self.inner.fact["sha256"]
            || new.fact["bytes"] != self.inner.fact["bytes"]
        {
            return Err("intake_hash".into());
        }
        self.check()
    }
}
pub struct OwnedDirs {
    _pins: Vec<File>,
}
/// New SHA-bound requests explicitly declare their work root. Preserve the legacy cwd API.
pub fn declared_owned_dirs(owned: &Path, dir: &Path) -> Result<OwnedDirs> {
    huaidj_conversion_outcome::validate_local_path(owned)?;
    huaidj_conversion_outcome::validate_local_path(dir)?;
    if dir != owned && !dir.starts_with(owned) {
        return Err("directory_outside_declared_workdir".into());
    }
    Ok(OwnedDirs {
        _pins: pin_dirs(dir)?,
    })
}
#[cfg(test)]
mod declared_workdir_tests {
    use super::*;
    #[test]
    fn explicit_work_root_does_not_authorize_other_directories() {
        assert!(matches!(
            declared_owned_dirs(Path::new("C:\\ExplicitWork"), Path::new("C:\\OtherWork")),
            Err(e) if e == "directory_outside_declared_workdir"
        ));
    }
}
pub fn own_dirs(p: &Path) -> Result<OwnedDirs> {
    huaidj_conversion_outcome::validate_local_path(p)?;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    if !p.starts_with(&cwd) {
        return Err("owned_workdir_required".into());
    }
    Ok(OwnedDirs {
        _pins: pin_dirs(p)?,
    })
}
pub struct PreparedRun {
    pub ready: Vec<Value>,
    pub result: Value,
    _files: Vec<OwnedFile>,
    _dirs: OwnedDirs,
}
/// Replays the saved converter/scanner protocols; caller supplies trusted result SHA.
pub fn verify_prepared_run(root: &Path, expected: &str) -> Result<PreparedRun> {
    if expected.len() != 64 || !expected.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("expected_result_sha".into());
    }
    let dirs = own_dirs(root)?;
    let result_pin = OwnedFile::open(&root.join("prepare-result.json"))?;
    if result_pin.fact()["sha256"] != expected.to_lowercase() {
        return Err("prepare_result_sha_mismatch".into());
    }
    let result = result_pin.json()?;
    if result["schema"] == "mixtape.audio-prepare-result.v3" {
        return native_prepare::verify(root, result, vec![result_pin], dirs);
    }
    if result["schema"] != "mixtape.audio-prepare-result.v2"
        || !matches!(
            result["version"].as_str(),
            Some(
                "0.3.0-prepare.1"
                    | "0.4.0-library.1"
                    | "0.4.1-library.1"
                    | "0.5.0-conversion.1"
                    | "0.5.1-conversion.1"
                    | "0.5.1-conversion.2"
                    | VERSION
            )
        )
    {
        return Err("prepare_result_contract".into());
    }
    let mut pins = vec![result_pin];
    let binding_pin = OwnedFile::open(&root.join("input-binding.json"))?;
    let binding = binding_pin.json()?;
    pins.push(binding_pin);
    for f in binding["sources"].as_array().ok_or("source_bindings")? {
        let p = OwnedFile::open(Path::new(f["path"].as_str().ok_or("source_path")?))?;
        if p.fact() != *f {
            return Err("prepare_source_changed".into());
        }
        pins.push(p);
    }
    let batch_pin = OwnedFile::open(&root.join("batch.json"))?;
    let conv_process_pin = OwnedFile::open(&root.join("conversion.process.json"))?;
    let cp = conv_process_pin.json()?;
    let exit = cp["exit"].as_i64().ok_or("conversion_exit")? as i32;
    let capture_pin = OwnedFile::open(&root.join("conversion.stdout"))?;
    if capture_pin.fact()["sha256"] != cp["stdout_sha256"] {
        return Err("conversion_capture_changed".into());
    }
    let converted = huaidj_conversion_outcome::evaluate(
        &std::env::current_dir().map_err(|e| e.to_string())?,
        &root.join("batch.json"),
        batch_pin.fact()["sha256"].as_str().unwrap(),
        &root.join("conversion.stdout"),
        "batch",
        exit,
    )?;
    if converted != result["conversion"] {
        return Err("conversion_result_replay".into());
    }
    pins.extend([batch_pin, conv_process_pin, capture_pin]);
    let outputs = converted["verified_outputs"]
        .as_array()
        .ok_or("verified_outputs")?;
    let unique: Vec<Value> = outputs.iter().fold(Vec::new(), |mut a, o| {
        if !a.iter().any(|x| x["path"] == o["path"]) {
            a.push(o.clone())
        }
        a
    });
    if unique.is_empty() {
        return Ok(PreparedRun {
            ready: vec![],
            result,
            _files: pins,
            _dirs: dirs,
        });
    }
    let scan_capture = OwnedFile::open(&root.join("scan.stdout"))?;
    let job = scan_capture.json()?;
    let scan_process = OwnedFile::open(&root.join("scan.process.json"))?;
    let sp = scan_process.json()?;
    let report_pin = OwnedFile::open(&root.join("scan-run/report.json"))?;
    let report = report_pin.json()?;
    let request_pin = OwnedFile::open(&root.join("scan-run/job_request.json"))?;
    let scan_request = request_pin.json()?;
    if result["scan"] != job
        || result["scan_report"] != report
        || scan_capture.fact()["sha256"] != sp["stdout_sha256"]
        || request_pin.fact()["sha256"] != job["request_sha256"]
        || job["build"]["sha256"]
            != "59511b5b0ff4b2bc733f7742f908aee7ca6c5e30ca46ac50621b13fda607d358"
        || job["package"]["sha256"]
            != "4d7ee8be65a67e5c5177246461290003cdc7c5dfd5895db7f7df9b991f4d44cb"
    {
        return Err("scanner_replay_binding".into());
    }
    scan_contract(
        &job,
        &report,
        &unique,
        sp["exit"].as_i64().ok_or("scan_exit")? as i32,
        &root.join("scan-run"),
    )?;
    if scan_request["inputs"].as_array().map(Vec::len) != Some(unique.len()) {
        return Err("scan_request_count".into());
    }
    for (i, o) in unique.iter().enumerate() {
        if scan_request["inputs"][i]["path"] != o["path"]
            || scan_request["inputs"][i]["input_id"] != format!("input-{i}")
        {
            return Err("scan_request_path".into());
        }
    }
    for a in job["artifacts"].as_array().ok_or("scan_artifacts")? {
        let name = a["relative_path"].as_str().ok_or("artifact_name")?;
        if !matches!(name, "report.json" | "report.html") {
            return Err("artifact_name".into());
        }
        let p = OwnedFile::open(&root.join("scan-run").join(name))?;
        if p.fact()["sha256"] != a["sha256"] || p.fact()["bytes"] != a["size_bytes"] {
            return Err("artifact_changed".into());
        }
        pins.push(p);
    }
    pins.extend([scan_capture, scan_process, report_pin, request_pin]);
    let mut ready = vec![];
    for o in &unique {
        let p = OwnedFile::open(Path::new(o["path"].as_str().ok_or("output_path")?))?;
        if p.fact()["sha256"] != o["sha256"] || p.fact()["bytes"] != o["bytes"] {
            return Err("prepared_output_changed".into());
        }
        let observed = result["output_leases"]
            .as_array()
            .ok_or("prepared_output_leases")?
            .iter()
            .find(|f| f["path"] == o["path"])
            .ok_or("prepared_output_lease")?;
        if p.fact() != *observed {
            return Err("prepared_output_identity_changed".into());
        }
        let at = report["items"]
            .as_array()
            .ok_or("scan_items")?
            .iter()
            .position(|x| x["path"] == o["path"])
            .ok_or("scan_output")?;
        if report["items"][at]["status"] == "success" {
            if !result["items"]
                .as_array()
                .ok_or("prepare_items")?
                .iter()
                .any(|x| {
                    x["conversion"]["OutputPath"] == o["path"]
                        && x["audio_integrity"] == report["items"][at]
                })
            {
                return Err("ready_item_replay".into());
            }
            ready.push(p.fact());
        }
        pins.push(p);
    }
    for p in &pins {
        p.check()?;
    }
    Ok(PreparedRun {
        ready,
        result,
        _files: pins,
        _dirs: dirs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pure_request() -> Value {
        json!({"schema":"mixtape.audio-prepare-request.v1","sources":[r"C:\owned\source.wav"],"preset":"Original","analyze_quality":false})
    }
    fn pure_check(v: &Value) -> Result<()> {
        validate_plan_scope(
            &serde_json::to_vec(v).unwrap(),
            Path::new(r"C:\owned"),
            Path::new(r"C:\owned\out"),
        )
    }
    #[test]
    fn pure_plan_schema_preset_count_guards() {
        let v = pure_request();
        assert!(pure_check(&v).is_ok());
        for (k, val) in [
            ("schema", json!("bad")),
            ("preset", json!("bad")),
            ("sources", json!([])),
            ("sources", json!(vec![r"C:\owned\source.wav"; 257])),
        ] {
            let mut x = v.clone();
            x[k] = val;
            assert!(pure_check(&x).is_err());
        }
    }
    #[test]
    fn pure_plan_scope_guards_without_files() {
        let v = pure_request();
        for p in [
            r"C:\outside\a.wav",
            r"C:\owned\out\a.wav",
            r"C:\owned\..\a.wav",
            r"C:\owned\NUL.wav",
        ] {
            let mut x = v.clone();
            x["sources"] = json!([p]);
            assert!(pure_check(&x).is_err());
        }
    }
    #[test]
    fn pure_plan_strict_options_and_cover_scope() {
        let mut v = pure_request();
        v["analyze_quality"] = json!("true");
        assert!(pure_check(&v).is_err());
        v = pure_request();
        v["execution_authorized"] = json!(true);
        assert!(pure_check(&v).is_err());
        v = pure_request();
        v["cover"] = json!({"scan_request":r"C:\outside\cover.json","probe_prepared_wav":false});
        assert!(pure_check(&v).is_err());
    }
    #[test]
    fn review_preserves_successful_audio_and_distinct_exit_semantics() {
        let v = result_envelope(
            4,
            json!({"status":"needs_review","cover":"needs_review","items":[{"audio_integrity":{"status":"success"}}]}),
        );
        assert_eq!(v["exit_code"], 4);
        assert_eq!(v["status"], "needs_review");
        assert_eq!(v["cover"], "needs_review");
        assert_eq!(v["items"][0]["audio_integrity"]["status"], "success");
        assert_eq!(v["source_authenticity"], "unknown");
    }
    #[test]
    fn cover_options_require_explicit_opt_in_and_reject_unknown_fields() {
        let mut v = json!({"schema":"mixtape.audio-prepare-request.v1","sources":["C:\\owned\\a.wav"],"preset":"Original","analyze_quality":false,"cover":{"scan_request":"C:\\owned\\cover.json","probe_prepared_wav":false}});
        let plan: Plan = serde_json::from_value(v.clone()).unwrap();
        assert!(!plan.cover.unwrap().probe_prepared_wav);
        v["cover"]
            .as_object_mut()
            .unwrap()
            .remove("probe_prepared_wav");
        assert!(serde_json::from_value::<Plan>(v.clone()).is_err());
        v["cover"]["probe_prepared_wav"] = json!(true);
        v["cover"]["apply"] = json!(true);
        assert!(serde_json::from_value::<Plan>(v).is_err());
    }
    fn assert_envelope(code: i32, v: &Value) {
        assert_eq!(v["schema"], "mixtape.audio-prepare-result.v2");
        assert_eq!(v["version"], VERSION);
        assert_eq!(v["exit_code"], code);
        assert_eq!(v["cover"], "not_run");
        assert_eq!(v["source_authenticity"], "unknown");
        assert!(v["items"].is_array());
        assert!(!v["summary_zh"].as_str().unwrap().is_empty());
    }
    #[test]
    fn all_terminal_states_use_one_envelope() {
        for (code, status) in [
            (0, "completed"),
            (2, "invalid_request"),
            (3, "failed"),
            (4, "partial"),
            (4, "conflict"),
            (5, "cancelled"),
        ] {
            let v = result_envelope(code, json!({"status":status,"items":[]}));
            assert_envelope(code, &v);
            assert_eq!(v["status"], status);
            if status == "conflict" {
                assert!(v["summary_zh"].as_str().unwrap().contains("未覆盖"));
            }
        }
    }
    #[test]
    fn error_classification_is_explicit_not_string_prefix() {
        let io = CliError::from("missing source file".to_owned());
        assert_eq!(io.code, 3);
        let validation = CliError::invalid("unknown field");
        assert_eq!(validation.code, 2);
        let (code, v) = cli(&["audio".into(), "prepare".into(), "--json".into()]);
        assert_eq!(code, 2);
        assert_envelope(code, &v);
        assert_eq!(v["status"], "invalid_request");
    }
    #[test]
    fn typed_request_deserialization_errors_are_invalid() {
        let root = std::env::temp_dir().join(format!("t2-json-errors-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let p = root.join("request.json");
        for raw in [
            "{",
            "{}",
            r#"{"schema":"one","schema":"two"}"#,
            r#"{"unexpected":true}"#,
            r#"{"schema":1}"#,
        ] {
            fs::write(&p, raw).unwrap();
            assert_eq!(load_request::<Plan>(&p).unwrap_err().code, 2);
        }
        fs::remove_file(&p).unwrap();
        assert_eq!(load_request::<Plan>(&p).unwrap_err().code, 3);
        fs::remove_dir(&root).unwrap();
    }
    fn fixture() -> (Value, Value, Vec<Value>, PathBuf) {
        let run = PathBuf::from("C:\\owned\\scan");
        let output = json!({"path":"C:\\owned\\output.wav","sha256":"a".repeat(64),"bytes":44});
        let item = json!({"input_id":"input-0","status":"success","observed_sha256":output["sha256"],"observed_size_bytes":44,"error":null});
        let job = json!({"schema":"urn:mixtape:job-result:1","status":"completed","run_id":"one","request_sha256":"b".repeat(64),"build":{"version":"0.3.3-ai.1"},"package":{"version":"0.3.3-ai.1"},"output_root":run,"items":[item]});
        let mut report = job.clone();
        report["schema"] = json!("urn:mixtape:audio-check:report:1");
        report["items"][0]["path"] = output["path"].clone();
        report["items"][0]["decode_integrity"] = json!("completed");
        report["items"][0]["pcm_integrity"] = json!("completed");
        report["items"][0]["source_authenticity"] = json!("unknown");
        report["items"][0]["facts"] = json!({"container":"wav"});
        (job, report, vec![output], run)
    }
    #[test]
    fn completed_requires_full_evidence() {
        let (j, r, o, p) = fixture();
        assert!(scan_contract(&j, &r, &o, 0, &p).is_ok());
    }
    #[test]
    fn completed_requires_actual_container_facts() {
        let (j, mut r, o, p) = fixture();
        r["items"][0]["facts"] = Value::Null;
        assert!(scan_contract(&j, &r, &o, 0, &p).is_err());
    }
    #[test]
    fn aac_m4a_requires_exact_new_structure_evidence() {
        for (container, kind, structural) in [
            ("aac", "adts", "bounded_adts_frames"),
            ("m4a", "m4a", "bounded_m4a_sample_extents"),
        ] {
            let (mut j, mut r, o, p) = fixture();
            j["build"]["version"] = json!("0.3.4-aac.1");
            j["package"]["version"] = json!("0.3.4-aac.1");
            r["build"] = j["build"].clone();
            r["package"] = j["package"].clone();
            r["items"][0]["facts"] = json!({"container":container});
            r["items"][0]["structural_check"] = json!(structural);
            r["items"][0]["aac_structure"] = json!({"kind":kind,"status":"passed","profile":"LC"});
            assert!(scan_contract(&j, &r, &o, 0, &p).is_ok());
            for (field, wrong) in [("kind", "wrong"), ("status", "failed"), ("profile", "HE")] {
                let mut bad = r.clone();
                bad["items"][0]["aac_structure"][field] = json!(wrong);
                assert!(scan_contract(&j, &bad, &o, 0, &p).is_err());
            }
            j["build"]["version"] = json!("0.3.3-ai.1");
            j["package"]["version"] = json!("0.3.3-ai.1");
            r["build"] = j["build"].clone();
            r["package"] = j["package"].clone();
            assert!(scan_contract(&j, &r, &o, 0, &p).is_err());
        }
    }
    #[test]
    fn scanner_exit_is_not_business_status() {
        let (j, r, o, p) = fixture();
        assert!(scan_contract(&j, &r, &o, 4, &p).is_err());
    }
    #[test]
    fn report_field_tampering_rejected() {
        for k in ["run_id", "request_sha256", "status"] {
            let (j, mut r, o, p) = fixture();
            r[k] = json!("tampered");
            assert!(scan_contract(&j, &r, &o, 0, &p).is_err());
        }
    }
    #[test]
    fn output_sha_size_path_binding() {
        for k in ["sha256", "bytes", "path"] {
            let (j, r, mut o, p) = fixture();
            o[0][k] = json!("tampered");
            assert!(scan_contract(&j, &r, &o, 0, &p).is_err());
        }
    }
    #[test]
    fn missing_or_duplicate_items_rejected() {
        let (j, r, mut o, p) = fixture();
        o.push(o[0].clone());
        assert!(scan_contract(&j, &r, &o, 0, &p).is_err());
    }
    #[test]
    fn unknown_and_contradictory_success_rejected() {
        for s in ["unknown", "failed", "cancelled"] {
            let (mut j, mut r, o, p) = fixture();
            j["items"][0]["status"] = json!(s);
            r["items"][0]["status"] = json!(s);
            assert!(scan_contract(&j, &r, &o, 0, &p).is_err());
        }
    }
    #[test]
    fn decode_or_pcm_failed_cannot_be_ready() {
        for k in ["decode_integrity", "pcm_integrity", "source_authenticity"] {
            let (j, mut r, o, p) = fixture();
            r["items"][0][k] = json!("failed");
            assert!(scan_contract(&j, &r, &o, 0, &p).is_err());
        }
    }
    #[test]
    fn unsafe_paths_rejected_before_processing() {
        for p in [
            "C:\\owned\\x.wav:ads",
            "C:\\owned\\NUL.wav",
            "C:\\owned\\x. ",
            "C:\\owned\\..\\x.wav",
        ] {
            assert!(Lease::open(Path::new(p)).is_err());
        }
    }
    #[test]
    fn structured_discovery_and_invalid_options() {
        assert_eq!(
            cli(&["audio".into(), "capabilities".into(), "--json".into()]).0,
            0
        );
        assert_eq!(
            cli(&["audio".into(), "prepare".into(), "--unknown".into()]).0,
            2
        );
    }
    #[test]
    fn live_lease_blocks_writes_and_preserves_identity() {
        let root = std::env::temp_dir().join(format!("t2-lease-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let p = root.join("source.wav");
        fs::write(&p, b"owned").unwrap();
        let lease = Lease::open(&p).unwrap();
        assert!(OpenOptions::new().write(true).open(&p).is_err());
        assert!(lease.check().is_ok());
        drop(lease);
        fs::write(&p, b"new").unwrap();
        fs::remove_file(&p).unwrap();
        fs::remove_dir(&root).unwrap();
    }
    #[test]
    fn hardlink_source_rejected() {
        let root = std::env::temp_dir().join(format!("t2-links-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let p = root.join("source.wav");
        let alias = root.join("alias.wav");
        fs::write(&p, b"owned").unwrap();
        fs::hard_link(&p, &alias).unwrap();
        assert!(Lease::open(&p).is_err());
        fs::remove_file(&alias).unwrap();
        fs::remove_file(&p).unwrap();
        fs::remove_dir(&root).unwrap();
    }
}
