//! Fixed-document historical observations; no media path dereference or identity promotion.
use crate::{hash, health_view, read_inventory, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path};
const LIMIT: usize = 4 * 1024 * 1024;
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JsonRef {
    pub path: String,
    pub sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    schema: String,
    observations: Vec<Observation>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    object_ref: String,
    scan_input_id: String,
    role: String,
    documents: Documents,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Documents {
    conversion_request: JsonRef,
    prepare_request: JsonRef,
    prepare_tools: JsonRef,
    input_binding: JsonRef,
    native_outcome: JsonRef,
    prepare_result: JsonRef,
    job_request: JsonRef,
    job_result: JsonRef,
    report: JsonRef,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    schema: String,
    sources: Vec<String>,
    conversion: Conversion,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "PascalCase")]
struct ConversionRequest {
    request_id: String,
    source_path: String,
    preset: String,
    sample_rate: Option<u32>,
    device: Option<serde_json::Value>,
    name_input: Option<serde_json::Value>,
    output_name_override: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Conversion {
    backend: String,
    preset: String,
    sample_rate: Option<u32>,
    cover_policy: String,
    analyze_quality: bool,
    device: Option<Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fact {
    bytes: u64,
    file_id: String,
    path: String,
    sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    request_sha256: String,
    tools_config_sha256: String,
    sources: Vec<Fact>,
    tools: Vec<Fact>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tool {
    path: String,
    sha256: String,
    version: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tools {
    schema: String,
    conversion_ffmpeg: Tool,
    scanner: Tool,
    scanner_manifest: Tool,
    scan_ffmpeg: Tool,
    scan_ffprobe: Tool,
}
#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Identity {
    version: String,
    sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    input_id: String,
    path: String,
    expected_sha256: Option<String>,
    expected_size_bytes: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobRequest {
    schema: String,
    run_id: String,
    capability_id: String,
    build: Identity,
    package: Identity,
    inputs: Vec<Input>,
    output_root: String,
    options: Value,
    cancel_signal: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    relative_path: String,
    sha256: String,
    size_bytes: u64,
    source_input_ids: Vec<String>,
}
#[derive(Deserialize)]
struct JobResult {
    schema: String,
    run_id: String,
    capability_id: String,
    request_sha256: String,
    build: Identity,
    package: Identity,
    output_root: String,
    status: String,
    artifacts: Vec<Artifact>,
    errors: Vec<Value>,
}
#[derive(Deserialize)]
struct Native {
    schema: String,
    backend: String,
    status: String,
    source: String,
    source_sha256: Option<String>,
    output: Output,
    plan: Value,
    metadata: Value,
    cover: Value,
    processes: Vec<Process>,
    error: Option<String>,
    set_ready: bool,
}
#[derive(Deserialize)]
struct Output {
    path: String,
    sha256: String,
    bytes: u64,
    full_decode: String,
    facts_match_request: bool,
    probe: Value,
    #[serde(default)]
    original_byte_equal: bool,
}
#[derive(Deserialize)]
struct Process {
    executable: String,
    exit_code: i32,
    reaped: bool,
    terminated: bool,
    argv: Vec<String>,
}
#[derive(Deserialize)]
struct PrepareResult {
    schema: String,
    backend: String,
    status: String,
    exit_code: i32,
    version: String,
    source_authenticity: String,
    input_after: Vec<Fact>,
    output_leases: Vec<Fact>,
    items: Vec<Value>,
    conversion: Value,
    scan: Value,
    scan_report: Value,
    error: Option<Value>,
}
#[derive(Deserialize)]
struct Report {
    schema: String,
    run_id: String,
    request_sha256: String,
    build: Identity,
    package: Identity,
    status: String,
    source_authenticity: Option<String>,
    spectrum: String,
    items: Vec<ScanItem>,
}
#[derive(Deserialize)]
struct ScanItem {
    input_id: String,
    path: String,
    status: String,
    observed_sha256: String,
    observed_size_bytes: u64,
    source_authenticity: String,
    decode_integrity: String,
    pcm_integrity: String,
    structural_check: String,
    error: Option<Value>,
    facts: Facts,
    pcm_facts: Pcm,
}
#[derive(Deserialize)]
struct Facts {
    container: String,
    source_authenticity: String,
    streams: Vec<Stream>,
}
#[derive(Deserialize)]
struct Stream {
    codec: String,
    sample_rate_hz: u64,
    channels: u64,
}
#[derive(Deserialize)]
struct Pcm {
    sample_frames: u64,
    samples: u64,
    sample_rate_hz: u64,
    channels: u64,
    clipped_samples: u64,
    sample_peak_linear: f64,
    rms_dbfs: Option<f64>,
    rms_linear: f64,
    peak_dbfs: Option<f64>,
    silent: bool,
    decoded_seconds: f64,
    max_samples: u64,
}
#[derive(Deserialize)]
struct NativeAudio {
    codec_name: String,
    sample_rate: String,
    channels: u64,
    duration_ts: u64,
    time_base: String,
}
fn finite_close(a: f64, b: f64) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-7 * b.abs().max(1.0)
}
fn db_consistent(linear: f64, db: Option<f64>) -> bool {
    if linear == 0.0 { db.is_none() }
    else { db.is_some_and(|d| finite_close(d, 20.0 * linear.log10())) }
}
fn require(ok: bool, why: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(why.into())
    }
}
fn typed<T: for<'a> Deserialize<'a>>(raw: &[u8]) -> Result<T> {
    require(raw.len() <= LIMIT, "document_limit")?;
    serde_json::from_slice(raw).map_err(|e| format!("typed_document:{e}"))
}
fn verified(raw: &[u8], expected: &str) -> Result<()> {
    require(
        expected.len() == 64
            && expected.bytes().all(|b| b.is_ascii_hexdigit())
            && hash(raw) == expected.to_ascii_lowercase(),
        "external_document_SHA",
    )
}
fn value(raw: &[u8]) -> Result<Value> {
    typed(raw)
}
fn known_keys(v: &Value, allowed: &[&str]) -> Result<()> {
    require(
        v.as_object()
            .is_some_and(|o| o.keys().all(|k| allowed.contains(&k.as_str()))),
        "unknown_evidence_fields",
    )
}
fn load(d: &JsonRef, reader: &mut impl FnMut(&JsonRef) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    safe_json_path(Path::new(&d.path))?;
    let b = reader(d)?;
    verified(&b, &d.sha256)?;
    require(b.len() <= LIMIT, "document_limit")?;
    Ok(b)
}
/// Lexical file role checks happen before any open. Only ordinary C: JSON files.
pub fn safe_json_path(p: &Path) -> Result<()> {
    use std::path::{Component, Prefix};
    let text = p.to_str().ok_or("Unicode_JSON_path")?;
    require(
        matches!(text.as_bytes().get(..3), Some([b'C' | b'c', b':', b'\\' | b'/']))
            && text.get(3..).ok_or("C_JSON_only")?
                .split(['\\', '/'])
                .all(|s| !s.is_empty() && s != "." && s != ".."),
        "canonical_JSON_components",
    )?;
    require(
        p.is_absolute() && p.extension().and_then(|x| x.to_str()) == Some("json"),
        "explicit_absolute_JSON_required",
    )?;
    for c in p.components() {
        match c {
            Component::Prefix(x) => {
                require(matches!(x.kind(), Prefix::Disk(b'C' | b'c')), "C_JSON_only")?
            }
            Component::RootDir => (),
            Component::Normal(s) => {
                let s = s.to_str().ok_or("Unicode_JSON_path")?;
                let stem = s.split('.').next().unwrap().to_ascii_uppercase();
                require(
                    !s.ends_with(['.', ' '])
                        && !s.contains([':', '*', '?', '"', '<', '>', '|', '\0'])
                        && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                        && !((stem.starts_with("COM") || stem.starts_with("LPT"))
                            && stem.len() == 4
                            && matches!(stem.as_bytes()[3], b'1'..=b'9')),
                    "unsafe_JSON_path",
                )?;
            }
            _ => return Err("relative_JSON_path".into()),
        }
    }
    Ok(())
}
/// Read only the explicitly selected JSON file; all ancestors pinned and links rejected.
pub fn read_json(p: &Path) -> Result<Vec<u8>> {
    use std::os::windows::io::AsRawHandle;
    use std::{
        fs::OpenOptions,
        io::Read,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };
    safe_json_path(p)?;
    let mut pins = Vec::new();
    let mut parents: Vec<_> = p.parent().ok_or("JSON_parent")?.ancestors().collect();
    parents.reverse();
    for parent in parents {
        let f = OpenOptions::new()
            .access_mode(0)
            .share_mode(1)
            .custom_flags(0x02200000)
            .open(parent)
            .map_err(|e| format!("JSON_ancestor:{e}"))?;
        let m = f.metadata().map_err(|e| e.to_string())?;
        require(
            m.is_dir() && m.file_attributes() & 0x400 == 0,
            "JSON_ancestor_link",
        )?;
        pins.push(f);
    }
    let f = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x00200000)
        .open(p)
        .map_err(|e| e.to_string())?;
    let m = f.metadata().map_err(|e| e.to_string())?;
    require(
        m.is_file() && m.file_attributes() & 0x400 == 0 && m.len() <= LIMIT as u64,
        "ordinary_bounded_JSON_required",
    )?;
    #[repr(C)]
    struct Info {
        fields: [u32; 13],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(h: *mut std::ffi::c_void, i: *mut Info) -> i32;
    }
    let mut i = Info { fields: [0; 13] };
    require(
        unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut i) } != 0 && i.fields[10] == 1,
        "single_link_JSON_required",
    )?;
    let mut b = Vec::new();
    f.take(LIMIT as u64 + 1)
        .read_to_end(&mut b)
        .map_err(|e| e.to_string())?;
    require(b.len() <= LIMIT, "document_limit")?;
    Ok(b)
}
pub fn evaluate(
    raw: &[u8],
    inventory_sha: &str,
    index_raw: &[u8],
    index_sha: &str,
    mut reader: impl FnMut(&JsonRef) -> Result<Vec<u8>>,
) -> Result<Value> {
    verified(raw, inventory_sha)?;
    verified(index_raw, index_sha)?;
    let inventory = read_inventory(raw)?;
    let index: Index = typed(index_raw)?;
    require(
        index.schema == "mixtape.inventory-health-evidence-index.v1"
            && !index.observations.is_empty()
            && index.observations.len() <= 3,
        "index_schema_count",
    )?;
    let mut reports = BTreeSet::new();
    let mut runs = BTreeSet::new();
    let mut tuples = BTreeSet::new();
    let mut observations = Vec::new();
    for obs in &index.observations {
        require(
            matches!(obs.role.as_str(), "original_exact_bytes" | "derivative"),
            "observation_role",
        )?;
        let object = inventory
            .objects
            .iter()
            .find(|o| o.input.object_ref == obs.object_ref)
            .ok_or("unknown_object_ref")?;
        let d = &obs.documents;
        require(
            reports.insert(d.report.sha256.to_ascii_lowercase())
                && tuples.insert((
                    obs.object_ref.clone(),
                    obs.scan_input_id.clone(),
                    d.report.sha256.to_ascii_lowercase(),
                )),
            "duplicate_observation_report",
        )?;
        let conversion_raw = load(&d.conversion_request, &mut reader)?;
        let pr_raw = load(&d.prepare_request, &mut reader)?;
        let tools_raw = load(&d.prepare_tools, &mut reader)?;
        let binding_raw = load(&d.input_binding, &mut reader)?;
        let native_raw = load(&d.native_outcome, &mut reader)?;
        let prepared_raw = load(&d.prepare_result, &mut reader)?;
        let job_raw = load(&d.job_request, &mut reader)?;
        let result_raw = load(&d.job_result, &mut reader)?;
        let report_raw = load(&d.report, &mut reader)?;
        let report_doc = value(&report_raw)?;
        known_keys(
            &report_doc,
            &[
                "schema",
                "run_id",
                "request_sha256",
                "build",
                "package",
                "status",
                "supported_containers",
                "tools_manifest_sha256",
                "decoded_stream_policy",
                "decode_scope",
                "decoder_error_detection",
                "flac_checksum_scope",
                "mp3_frame_integrity",
                "media_input_scope",
                "output_outer_ancestor_boundary",
                "pcm_quality_statistics",
                "spectrum",
                "items",
                "source_authenticity",
                "observed_at",
                "snapshot_saved_at",
            ],
        )?;
        for item in report_doc["items"].as_array().ok_or("typed_report_items")? {
            known_keys(
                item,
                &[
                    "aac_structure",
                    "container_consistency",
                    "decode_integrity",
                    "decoded_seconds",
                    "error",
                    "facts",
                    "flac_frame_crc",
                    "input_id",
                    "mp3_frame_integrity",
                    "mp3_frames",
                    "observed_sha256",
                    "observed_size_bytes",
                    "path",
                    "pcm_audio_stream_index",
                    "pcm_facts",
                    "pcm_integrity",
                    "physical_file_identity",
                    "source_authenticity",
                    "status",
                    "structural_check",
                ],
            )?;
        }
        let plan: Plan = typed(&pr_raw)?;
        let tools: Tools = typed(&tools_raw)?;
        let binding: Binding = typed(&binding_raw)?;
        let native: Native = typed(&native_raw)?;
        let prepared: PrepareResult = typed(&prepared_raw)?;
        let job: JobRequest = typed(&job_raw)?;
        let result: JobResult = typed(&result_raw)?;
        let report: Report = typed(&report_raw)?;
        require(
            plan.schema == "mixtape.audio-prepare-request.v2"
                && plan.sources.len() == 1
                && plan.conversion.backend == "native_shared"
                && matches!(
                    plan.conversion.preset.as_str(),
                    "Original" | "Wav16" | "Flac"
                )
                && matches!(plan.conversion.sample_rate, None | Some(44100 | 48000))
                && plan.conversion.cover_policy == "preserve"
                && !plan.conversion.analyze_quality
                && plan.conversion.device.is_none(),
            "historical_plan_contract",
        )?;
        require(
            binding.sources.len() == 1
                && binding.request_sha256 == hash(&pr_raw)
                && binding.tools_config_sha256 == hash(&tools_raw),
            "Plan_input_tools_binding",
        )?;
        let source = &binding.sources[0];
        let expected = &object.input.expected_before;
        require(
            !source.file_id.is_empty()
                && source.path == plan.sources[0]
                && expected.full_sha256.as_ref() == Some(&source.sha256)
                && expected.size == Some(source.bytes),
            "original_object_Plan_source_SHA_size",
        )?;
        require(
            native.schema == "mixtape.native-conversion-outcome.v1"
                && native.backend == "native_shared"
                && native.status == "success"
                && native.error.is_none()
                && !native.set_ready
                && native.source == source.path
                && native.source_sha256.as_ref() == Some(&source.sha256)
                && native.plan["SourcePath"] == source.path
                && native.plan["Schema"] == "mixtape.conversion-plan.v1"
                && native.plan["RequestedPreset"] == plan.conversion.preset
                && native.plan["EffectivePreset"] == plan.conversion.preset
                && native.plan["RequestSha256"] == hash(&conversion_raw),
            "native_source_Plan_contract",
        )?;
        let conversion_request: ConversionRequest = typed(&conversion_raw)?;
        require(
            conversion_request.source_path == source.path
                && conversion_request.preset == plan.conversion.preset
                && json!(conversion_request.request_id) == native.plan["RequestId"]
                && conversion_request.sample_rate == plan.conversion.sample_rate
                && conversion_request.device.is_none()
                && conversion_request.name_input.is_none()
                && conversion_request.output_name_override.is_none(),
            "conversion_request_Plan_binding",
        )?;
        require(
            native.output.full_decode == "passed" && native.output.facts_match_request,
            "native_output_verified_at_run",
        )?;
        let classification = if obs.role == "original_exact_bytes" {
            require(
                plan.conversion.preset == "Original"
                    && native.output.original_byte_equal
                    && native.output.sha256 == source.sha256
                    && native.output.bytes == source.bytes,
                "Original_exactbytes_role_mismatch",
            )?;
            "historical_original_exact"
        } else {
            require(
                matches!(plan.conversion.preset.as_str(), "Wav16" | "Flac"),
                "derivative_preset_role_mismatch",
            )?;
            "historical_derivative"
        };
        require(
            prepared.schema == "mixtape.audio-prepare-result.v3"
                && prepared.backend == "native_shared"
                && prepared.version == "0.5.1-conversion.2"
                && prepared.status == "completed"
                && prepared.exit_code == 0
                && prepared.error.is_none()
                && prepared.source_authenticity == "unknown"
                && prepared.items.len() == 1
                && prepared.input_after.len() == 1
                && prepared.output_leases.len() == 1,
            "prepare_completed_contract",
        )?;
        let after = &prepared.input_after[0];
        let output = &prepared.output_leases[0];
        require(
            after.path == source.path
                && after.sha256 == source.sha256
                && after.bytes == source.bytes
                && after.file_id == source.file_id
                && output.path == native.output.path
                && output.sha256 == native.output.sha256
                && output.bytes == native.output.bytes
                && !output.file_id.is_empty(),
            "prepare_lease_before_after",
        )?;
        require(
            prepared.items[0]["conversion"] == value(&native_raw)?
                && prepared.items[0]["source"] == source.path
                && prepared.scan_report == value(&report_raw)?,
            "prepare_embedded_native_report",
        )?;
        let outcomes = prepared.conversion["outcome_files"]
            .as_array()
            .ok_or("prepare_outcome_files")?;
        require(
            outcomes.len() == 1 && outcomes[0]["sha256"] == hash(&native_raw),
            "native_outcome_external_internal_SHA",
        )?;
        require(
            job.schema == "urn:mixtape:job-request:1"
                && result.schema == "urn:mixtape:job-result:1"
                && report.schema == "urn:mixtape:audio-check:report:1"
                && job.capability_id == "audio.full-decode"
                && result.capability_id == job.capability_id
                && job.inputs.len() == 1
                && result.status == "completed"
                && report.status == "completed"
                && result.errors.is_empty(),
            "scanner_completed_schema",
        )?;
        require(
            !job.run_id.is_empty()
                && job.run_id == result.run_id
                && job.run_id == report.run_id
                && runs.insert(job.run_id.clone())
                && result.request_sha256 == hash(&job_raw)
                && report.request_sha256 == hash(&job_raw)
                && job.output_root == result.output_root,
            "scan_run_request_context",
        )?;
        let (scanner_sha, manifest_sha, scanner_version)=huaidj_audio_prepare::trusted_scanner_pair(&tools.scanner.sha256,&tools.scanner_manifest.sha256)?;
        require(matches!(scanner_version,"0.3.4-aac.2"|"0.3.4-aac.3"|"0.3.5-formats.2"),"health_evidence_scanner_revision")?;
        require(
            job.build == result.build
                && job.build == report.build
                && job.package == result.package
                && job.package == report.package
                && job.build.version == scanner_version
                && job.package.version == scanner_version,
            "scan_build_package_context",
        )?;
        let fixed = [
            (
                &tools.conversion_ffmpeg,
                "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3",
            ),
            (
                &tools.scanner,
                scanner_sha,
            ),
            (
                &tools.scanner_manifest,
                manifest_sha,
            ),
            (
                &tools.scan_ffmpeg,
                "05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740",
            ),
            (
                &tools.scan_ffprobe,
                "51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b",
            ),
        ];
        require(
            tools.schema == "mixtape.audio-prepare-tools.v2"
                && binding.tools.len() == fixed.len()
                && job.build.sha256 == tools.scanner.sha256
                && job.package.sha256 == tools.scanner_manifest.sha256,
            "fixed_scanner_tools_binding",
        )?;
        for ((tool, sha), fact) in fixed.iter().zip(&binding.tools) {
            require(
                tool.sha256 == *sha
                    && tool.path == fact.path
                    && tool.sha256 == fact.sha256
                    && fact.bytes > 0
                    && !fact.file_id.is_empty(),
                "tool_lease_identity",
            )?;
            let _ = &tool.version;
        }
        require(
            native.processes.iter().all(|p| {
                p.exit_code == 0
                    && p.reaped
                    && !p.terminated
                    && (p.executable == tools.conversion_ffmpeg.path
                        || p.executable == tools.scan_ffprobe.path)
                    && !p.argv.is_empty()
            }) && !native.processes.is_empty(),
            "native_completed_processes",
        )?;
        require(
            prepared.scan["schema"] == result.schema
                && prepared.scan["run_id"] == job.run_id
                && prepared.scan["status"] == "completed"
                && prepared.scan["request_sha256"] == hash(&job_raw)
                && prepared.scan["build"] == value(&result_raw)?["build"]
                && prepared.scan["package"] == value(&result_raw)?["package"]
                && prepared.scan["artifacts"] == value(&result_raw)?["artifacts"],
            "prepare_job_result_binding",
        )?;
        let j = &job.inputs[0];
        require(
            j.input_id == obs.scan_input_id
                && j.path == native.output.path
                && j.expected_sha256
                    .as_ref()
                    .is_none_or(|h| h == &output.sha256)
                && j.expected_size_bytes.is_none_or(|n| n == output.bytes)
                && report.items.len() == 1,
            "scan_selected_input",
        )?;
        require(
            Path::new(&job.output_root).parent()
                == Path::new(&output.path).parent().and_then(Path::parent)
                && Path::new(&job.cancel_signal).parent() == Some(Path::new(&job.output_root))
                && job.options["timeout_seconds"].as_u64().is_some(),
            "scan_owned_run_context",
        )?;
        let npath = outcomes[0]["path"].as_str().ok_or("native_record_path")?;
        require(
            Path::new(npath).parent() == Path::new(&job.output_root).parent()
                && Path::new(npath).file_name() == Path::new(&d.native_outcome.path).file_name(),
            "native_record_run_context",
        )?;
        let item = &report.items[0];
        require(
            item.input_id == obs.scan_input_id
                && item.path == output.path
                && item.observed_sha256 == output.sha256
                && item.observed_size_bytes == output.bytes
                && item.status == "success"
                && item.error.is_none()
                && item.decode_integrity == "completed"
                && item.pcm_integrity == "completed"
                && item.source_authenticity == "unknown"
                && item.facts.source_authenticity == "unknown"
                && report
                    .source_authenticity
                    .as_deref()
                    .is_none_or(|s| s == "unknown")
                && report.spectrum == "not_checked",
            "report_observed_output_binding",
        )?;
        let expected_container = if plan.conversion.preset == "Flac" {
            "flac"
        } else {
            "wav"
        };
        require(
            item.facts.container == expected_container
                && item.facts.streams.len() == 1
                && native.output.probe["format"]["format_name"] == expected_container
                && ((expected_container == "wav"
                    && item.structural_check == "bounded_riff_lengths")
                    || (expected_container == "flac" && item.structural_check == "not_riff")),
            "actual_container_preset_binding",
        )?;
        let stream = &item.facts.streams[0];
        let pcm = &item.pcm_facts;
        // Integer PCM WAV uses u32 rates/u16 channels; FLAC uses a 20-bit
        // rate capped at 655350 and at most eight channels. Both normalized
        // integer codecs have sample magnitudes and RMS in [0,1].
        let (max_rate, max_channels) = if stream.codec == "flac" {
            (655350, 8)
        } else { (u32::MAX as u64, u16::MAX as u64) };
        require(
            matches!(stream.codec.as_str(), "pcm_s16le" | "flac")
                && stream.codec == if expected_container == "flac" { "flac" } else { "pcm_s16le" }
                && (1..=max_rate).contains(&pcm.sample_rate_hz)
                && (1..=max_channels).contains(&pcm.channels)
                && stream.sample_rate_hz == pcm.sample_rate_hz
                && stream.channels == pcm.channels
                && pcm.sample_frames > 0
                && pcm.samples == pcm.sample_frames.checked_mul(pcm.channels).ok_or("PCM_count_overflow")?
                && pcm.samples <= pcm.max_samples && pcm.max_samples > 0
                && pcm.clipped_samples <= pcm.samples
                && pcm.sample_peak_linear.is_finite() && (0.0..=1.0).contains(&pcm.sample_peak_linear)
                && pcm.rms_linear.is_finite() && (0.0..=pcm.sample_peak_linear).contains(&pcm.rms_linear)
                && db_consistent(pcm.sample_peak_linear, pcm.peak_dbfs)
                && db_consistent(pcm.rms_linear, pcm.rms_dbfs)
                && pcm.silent == (pcm.sample_peak_linear == 0.0)
                && (pcm.clipped_samples > 0) == (pcm.sample_peak_linear == 1.0)
                && (pcm.rms_linear > 0.0) == (pcm.sample_peak_linear > 0.0)
                && pcm.rms_linear + 1e-7 >= pcm.sample_peak_linear / (pcm.samples as f64).sqrt()
                && pcm.rms_linear + 1e-7 >= (pcm.clipped_samples as f64 / pcm.samples as f64).sqrt()
                && finite_close(pcm.decoded_seconds, pcm.sample_frames as f64 / pcm.sample_rate_hz as f64),
            "typed_PCM_facts",
        )?;
        let probe_streams = native.output.probe["streams"].as_array().ok_or("native_probe_streams")?;
        let audio: Vec<_> = probe_streams.iter().filter(|s| s["codec_type"] == "audio").collect();
        require(audio.len() == 1, "native_probe_audio_count")?;
        let measured: NativeAudio = serde_json::from_value(audio[0].clone()).map_err(|_| "native_probe_audio_schema")?;
        let rate = measured.sample_rate.parse::<u64>().map_err(|_| "native_probe_rate")?;
        let (numerator, denominator) = measured.time_base.split_once('/').ok_or("native_probe_time_base")?;
        let num = numerator.parse::<u64>().map_err(|_| "native_probe_time_base")?;
        let den = denominator.parse::<u64>().map_err(|_| "native_probe_time_base")?;
        require(num > 0 && den > 0, "native_probe_time_base")?;
        let frame_numerator = (measured.duration_ts as u128).checked_mul(num as u128)
            .and_then(|n| n.checked_mul(rate as u128)).ok_or("native_probe_frame_overflow")?;
        require(
            measured.codec_name == stream.codec && rate == pcm.sample_rate_hz
                && measured.channels == pcm.channels
                && frame_numerator % den as u128 == 0
                && frame_numerator / den as u128 == pcm.sample_frames as u128,
            "native_probe_PCM_agreement",
        )?;
        require(
            native.metadata["unexpected_loss"] == json!([])
                && native.metadata["comparison"]["missing"] == json!({})
                && native.metadata["comparison"]["changed"] == json!({})
                && native.cover["source_original"]["sha256"]
                    == native.cover["output_embedded"]["sha256"],
            "retained_metadata_cover_contract",
        )?;
        require(result.artifacts.len() == 2, "scanner_artifact_count")?;
        let report_artifacts: Vec<_> = result
            .artifacts
            .iter()
            .filter(|a| a.relative_path == "report.json")
            .collect();
        require(
            report_artifacts.len() == 1
                && report_artifacts[0].sha256 == hash(&report_raw)
                && report_artifacts[0].size_bytes == report_raw.len() as u64
                && report_artifacts[0].source_input_ids == vec![obs.scan_input_id.clone()],
            "report_artifact_SHA_size_input",
        )?;
        let report_value = value(&report_raw)?;
        let prepared_value = value(&prepared_raw)?;
        require(
            prepared.items[0]["audio_integrity"] == report_value["items"][0],
            "prepare_item_audio_binding",
        )?;
        let observed = report_value
            .get("observed_at")
            .cloned()
            .unwrap_or(Value::Null);
        require(
            observed.is_null() || observed.is_string(),
            "typed_explicit_observed_at",
        )?;
        for document in [&prepared_value, &value(&job_raw)?, &value(&result_raw)?] {
            if let Some(time) = document.get("observed_at") {
                require(time == &observed, "bound_observed_time_context")?;
            }
        }
        observations.push(json!({"object_ref":obs.object_ref,"scan_input_id":obs.scan_input_id,"classification":classification,"role":obs.role,"preset":plan.conversion.preset,"observed_at":observed,"snapshot_saved_at":report_value.get("snapshot_saved_at").cloned().unwrap_or(Value::Null),"time_state":if observed.is_null(){"unknown"}else{"explicit_bound_historical_value"},"current_freshness":"unknown","current_source_CAS":"not_run","scanner_report_sha256":hash(&report_raw),"inventory_source_sha256":source.sha256,"historical_owned_source":source.path,"historical_scanned_output":output.path,"historical_output_sha256":output.sha256,"historical_output_bytes":output.bytes,"scanner_observation":report_value["items"][0],"document_bindings":value(&serde_json::to_vec(&json!({"conversion_request":d.conversion_request.path,"conversion_request_sha256":hash(&conversion_raw),"prepare_request":d.prepare_request.path,"prepare_request_sha256":hash(&pr_raw),"input_binding":d.input_binding.path,"input_binding_sha256":hash(&binding_raw),"native_outcome":d.native_outcome.path,"native_outcome_sha256":hash(&native_raw),"prepare_result":d.prepare_result.path,"prepare_result_sha256":hash(&prepared_raw),"job_request":d.job_request.path,"job_request_sha256":hash(&job_raw),"job_result":d.job_result.path,"job_result_sha256":hash(&result_raw),"report":d.report.path,"report_sha256":hash(&report_raw),"prepare_tools":d.prepare_tools.path,"prepare_tools_sha256":hash(&tools_raw)})).map_err(|e|e.to_string())?)?,"source_authenticity":"unknown","quality_upgrade":false,"PCM_identity":"not_asserted_by_adapter","current_RB_identity_verified":false,"can_write":false}));
    }
    Ok(
        json!({"schema":"mixtape.inventory-health-evidence.v1","adapter_version":crate::cli::ADAPTER_VERSION,"module_version":crate::VERSION,"status":"historical_observations_only","inventory_document_sha256":hash(raw),"index_document_sha256":hash(index_raw),"inventory_sha256":inventory.inventory_sha256,"inventory":inventory,"health_view":health_view(&inventory,None)?,"observations":observations,"current_source_CAS":"not_run","can_write":false,"execution_authorized":false,"payment":false,"download":false,"network":"not_run","source_authenticity":"unknown","media_read":false,"jobs":[],"overall_complete":false}),
    )
}
