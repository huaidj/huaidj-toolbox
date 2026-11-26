use super::*;
use std::process::Command;
use huaidj_conversion_core::native::{Options, Outcome};
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: String,
    sources: Vec<PathBuf>,
    conversion: Options,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NativeTools {
    pub(super) schema: String,
    pub(super) conversion_ffmpeg: Tool,
    pub(super) scanner: Tool,
    pub(super) scanner_manifest: Tool,
    pub(super) scan_ffmpeg: Tool,
    pub(super) scan_ffprobe: Tool,
}
pub(super) fn scanner_identity(tools: &NativeTools) -> Result<(&'static str, &'static str, &'static str)> {
    trusted_scanner_pair(&tools.scanner.sha256, &tools.scanner_manifest.sha256)
}
fn valid_compiled_scanner(pair: (&str, &str, &str)) -> bool {
    let digest = |value: &str| value.len() == 64
        && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    digest(pair.0) && digest(pair.1) && pair.2 == "0.3.5-formats.2"
}
fn compiled_scanner() -> Option<(&'static str, &'static str, &'static str)> {
    // Compile-time only. Runtime environment variables and mutable JSON cannot
    // add a trusted executable. The source build pins both exact byte streams.
    let pair = (option_env!("MIXTAPE_BUILT_SCANNER_SHA256")?,
        option_env!("MIXTAPE_BUILT_SCANNER_MANIFEST_SHA256")?,
        option_env!("MIXTAPE_BUILT_SCANNER_VERSION")?);
    valid_compiled_scanner(pair).then_some(pair)
}
pub(crate) fn trusted_scanner_pair(exe_sha: &str, manifest_sha: &str) -> Result<(&'static str, &'static str, &'static str)> {
    if let Some(pair) = compiled_scanner() {
        if exe_sha.eq_ignore_ascii_case(pair.0) && manifest_sha.eq_ignore_ascii_case(pair.1) {
            return Ok(pair);
        }
    }
    const OLD: (&str, &str, &str) = (
        "59511b5b0ff4b2bc733f7742f908aee7ca6c5e30ca46ac50621b13fda607d358",
        "4d7ee8be65a67e5c5177246461290003cdc7c5dfd5895db7f7df9b991f4d44cb",
        "0.3.3-ai.1",
    );
    const NEW: (&str, &str, &str) = (
        "74c2dc82e72bf29bec272fca86f9602c27260a8abd442ae882b17f9582844bde",
        "0c79f60333e5bcea75d89f3a05244598882e1d1f3c128f1d8ec194fd2a524ff0",
        "0.3.4-aac.1",
    );
    const REVISION: (&str, &str, &str) = (
        "d107853300fd5173b6d1287b6a5fb0306798074138038755e381923f62217fdd",
        "035ec129084f0867eb5538e99a9241b07d010d3c955fe171e4b32743292d413d",
        "0.3.4-aac.2",
    );
    const DURATION_FIX: (&str, &str, &str) = (
        "97793ce57becda731e24e8ef746f2393b27d3bceb31e39d64865efd2fba57b2a",
        "7f4568ce6ef31f36edd1f449802b588ee375f681d61f52df0f813a034d1228a3",
        "0.3.4-aac.3",
    );
    const FORMATS: (&str, &str, &str) = (
        "04cb86cbe221da1372cadc0725c137f3d214eb3a1457a533bae8340d259235f0",
        "4c8b6b6598ce89848d44f4f00fa812f8d96c14b918598e6c4cefdd68566945cd",
        "0.3.5-formats.2",
    );
    [OLD, NEW, REVISION, DURATION_FIX, FORMATS]
        .into_iter()
        .find(|(exe, manifest, _)| {
            exe_sha.to_lowercase() == *exe && manifest_sha.to_lowercase() == *manifest
        })
        .ok_or_else(|| "untrusted_scanner_manifest_pair".into())
}

#[cfg(test)]
mod scanner_binding_tests {
    use super::*;
    #[test]
    fn source_build_identity_needs_two_complete_digests_and_supported_version() {
        let exe = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let manifest = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        assert!(valid_compiled_scanner((exe, manifest, "0.3.5-formats.2")));
        for pair in [("", manifest, "0.3.5-formats.2"), (exe, "bad", "0.3.5-formats.2"),
                     (exe, manifest, "unknown"), (exe, exe, "0.3.4-aac.3")] {
            assert!(!valid_compiled_scanner(pair));
        }
        assert!(!valid_compiled_scanner(("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz", manifest, "0.3.5-formats.2")));
    }
    #[test]
    fn actual_compiled_pair_accepts_exact_bytes_and_keeps_other_pairs_refused() {
        let old = trusted_scanner_pair(
            "04cb86cbe221da1372cadc0725c137f3d214eb3a1457a533bae8340d259235f0",
            "4c8b6b6598ce89848d44f4f00fa812f8d96c14b918598e6c4cefdd68566945cd");
        assert_eq!(old.unwrap().2, "0.3.5-formats.2");
        if let Some(pair) = compiled_scanner() {
            assert_eq!(trusted_scanner_pair(pair.0, pair.1).unwrap(), pair);
            assert!(trusted_scanner_pair(pair.0, &"0".repeat(64)).is_err());
            assert!(trusted_scanner_pair(&"0".repeat(64), pair.1).is_err());
        }
        assert!(trusted_scanner_pair(&"0".repeat(64), &"f".repeat(64)).is_err());
    }
}
fn bind_scan_container(output: &Value, report: &Value) -> Result<()> {
    let actual = output["probe"]["format"]["format_name"]
        .as_str()
        .ok_or("native_output_container_missing")?;
    let canonical = match actual {
        "wav" | "flac" | "mp3" | "aac" | "aiff" | "ogg" | "asf" | "wv" | "caf" | "ape" => actual,
        other
            if other
                .split(',')
                .any(|alias| alias == "mov" || alias == "m4a") =>
        {
            "m4a"
        }
        _ => return Err("native_output_container_unsupported".into()),
    };
    if report["facts"]["container"] != canonical {
        return Err("native_scan_container_replay".into());
    }
    Ok(())
}
fn envelope(code: i32, mut v: Value) -> Value {
    v["schema"] = json!("mixtape.audio-prepare-result.v3");
    v["version"] = json!(VERSION);
    v["exit_code"] = json!(code);
    v["backend"] = json!("native_shared");
    v["source_authenticity"] = json!("unknown");
    if v.get("items").is_none() {
        v["items"] = json!([]);
    }
    if v.get("cover").is_none() {
        v["cover"] = json!("not_run");
    }
    if v.get("side_effects").is_none() {
        v["side_effects"] = json!({"observation":"not_observed","counts":"unknown"});
    }
    v["summary_zh"] = json!(match code {
        0 => "共享转换输出与完整音频检查通过；仅本任务输出。",
        2 => "请求无效或共享后端不支持参数；未执行转换。",
        5 => "任务取消；保留逐项结果及已观察副作用。",
        4 => "部分通过或目标冲突；检查逐项结果。",
        _ => "共享准备失败；检查真实进程、标签和封面证据。",
    });
    v
}
fn scoped(p: &Path, cwd: &Path, out: &Path) -> std::result::Result<(), CliError> {
    huaidj_conversion_outcome::validate_local_path(p).map_err(CliError::invalid)?;
    local_absolute(p)?;
    if !p.starts_with(cwd) || p.starts_with(out) {
        return Err(CliError::invalid(
            "path_outside_owned_workdir_or_inside_run",
        ));
    }
    Ok(())
}
fn observe(root: &Path) -> Value {
    fn walk(p: &Path, media: &mut u64, internal: &mut u64) -> Result<()> {
        for e in fs::read_dir(p).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let m = fs::symlink_metadata(e.path()).map_err(|e| e.to_string())?;
            if m.file_attributes() & 0x400 != 0 {
                return Err("reparse_observation".into());
            }
            if m.is_dir() {
                walk(&e.path(), media, internal)?;
            } else {
                let s = e.path();
                let stage = s.components().any(|c| c.as_os_str() == "stage");
                if !stage
                    && matches!(
                        s.extension().and_then(|e| e.to_str()),
                        Some("wav" | "flac" | "mp3" | "m4a" | "aac" | "aif" | "aiff" | "ogg" | "opus" | "wma" | "wv" | "caf" | "ape")
                    )
                {
                    *media += 1;
                } else {
                    *internal += 1;
                }
            }
        }
        Ok(())
    }
    let (mut media, mut internal) = (0, 0);
    match walk(root, &mut media, &mut internal) {
        Ok(()) => {
            json!({"observation":"observed","published_media_files":media,"internal_files":internal,"stage_policy":"retained_for_evidence","ownership":"task_created_root","endpoint_observation_not_writer_proof":true})
        }
        Err(e) => {
            json!({"observation":"unknown","published_media_files":"unknown","internal_files":"unknown","error":e})
        }
    }
}
pub(super) fn scan(
    tools: &NativeTools,
    root: &Path,
    outputs: &[Value],
    marker: Option<&Path>,
) -> Result<(Value, Value)> {
    let list = root.join("scan-list.json");
    save(
        &list,
        &json!(outputs
            .iter()
            .map(|v| v["path"].clone())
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
    let (exit, stdout) = bounded_scan(&tools.scanner.path, &args, root, marker)?;
    let job: Value = load(&stdout)?;
    let report: Value = load(&run.join("report.json"))?;
    if job["request_sha256"] != hash(&bytes(&run.join("job_request.json"))?)
        || job["build"]["sha256"] != tools.scanner.sha256.to_lowercase()
        || job["package"]["sha256"] != tools.scanner_manifest.sha256.to_lowercase()
    {
        return Err("native_scan_binding".into());
    }
    scan_contract(&job, &report, outputs, exit, &run)?;
    for a in job["artifacts"].as_array().ok_or("scan_artifacts")? {
        let name = a["relative_path"].as_str().ok_or("artifact_name")?;
        if !matches!(name, "report.json" | "report.html") {
            return Err("artifact_name".into());
        }
        let b = bytes(&run.join(name))?;
        if a["sha256"] != hash(&b) || a["size_bytes"] != b.len() as u64 {
            return Err("artifact_sha".into());
        }
    }
    Ok((job, report))
}
// A job encloses the known scanner after spawn. No claim is made about the
// brief spawn-to-assignment interval. Failure to assign stops and reaps it.
#[repr(C)]
#[derive(Default)]
struct JobLimits {
    process_time: i64,
    job_time: i64,
    flags: u32,
    min: usize,
    max: usize,
    active: u32,
    affinity: usize,
    priority: u32,
    scheduling: u32,
    io: [u64; 6],
    process_memory: usize,
    job_memory: usize,
    peak_process: usize,
    peak_job: usize,
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(
        attributes: *const std::ffi::c_void,
        name: *const u16,
    ) -> *mut std::ffi::c_void;
    fn SetInformationJobObject(
        job: *mut std::ffi::c_void,
        class: i32,
        info: *const std::ffi::c_void,
        size: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: *mut std::ffi::c_void, process: *mut std::ffi::c_void) -> i32;
    fn TerminateJobObject(job: *mut std::ffi::c_void, code: u32) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}
struct ScanJob(*mut std::ffi::c_void);
impl Drop for ScanJob {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
pub(super) fn bounded_scan(
    exe: &Path,
    args: &[String],
    root: &Path,
    marker: Option<&Path>,
) -> Result<(i32, PathBuf)> {
    use std::os::windows::{io::AsRawHandle, process::CommandExt};
    let stdout = root.join("scan.stdout");
    let stderr = root.join("scan.stderr");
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
    let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if handle.is_null() {
        return Err("scan_job_create".into());
    }
    let job = ScanJob(handle);
    let limits = JobLimits {
        flags: 0x2000,
        ..Default::default()
    };
    if unsafe {
        SetInformationJobObject(
            job.0,
            9,
            &limits as *const _ as *const _,
            std::mem::size_of::<JobLimits>() as u32,
        )
    } == 0
    {
        return Err("scan_job_limits".into());
    }
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|e| e.to_string())?;
    if unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle()) } == 0 {
        let _ = child.kill();
        let _ = child.wait();
        return Err("scan_job_assign_failed_child_reaped".into());
    }
    let start = std::time::Instant::now();
    let mut stopped = None;
    let mut cancel_at = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {}
            Err(e) => {
                stopped = Some(format!("scan_wait:{e}"));
                unsafe {
                    TerminateJobObject(job.0, 3);
                };
                break child.wait().map_err(|e| e.to_string())?;
            }
        }
        let marker_state = cancelled(marker);
        if matches!(marker_state, Ok(true)) && cancel_at.is_none() {
            cancel_at = Some(std::time::Instant::now());
        }
        let timed = start.elapsed() >= std::time::Duration::from_secs(120);
        let cancel = cancel_at.is_some_and(|t| t.elapsed() >= std::time::Duration::from_secs(2));
        let unsafe_marker = marker_state.is_err();
        let excessive = [&stdout, &stderr].iter().any(|p| {
            fs::metadata(p)
                .map(|m| m.len() > 32 * 1024 * 1024)
                .unwrap_or(true)
        });
        if timed || cancel || unsafe_marker || excessive {
            stopped = Some(
                if timed {
                    "scan_timeout"
                } else if cancel {
                    "scan_cancelled"
                } else if unsafe_marker {
                    "unsafe_cancel_marker"
                } else {
                    "scan_output_limit"
                }
                .into(),
            );
            unsafe {
                TerminateJobObject(job.0, if cancel { 5 } else { 3 });
            };
            break child.wait().map_err(|e| e.to_string())?;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let code = status.code().ok_or("scan_exit_missing")?;
    save(
        &root.join("scan.process.json"),
        &json!({"executable":exe,"argv":args,"exit":code,"stdout_sha256":hash(&bytes(&stdout)?),"stderr_sha256":hash(&bytes(&stderr)?),"reaped":true,"terminated":stopped.is_some(),"stop_reason":stopped,"job_assigned":true,"spawn_to_assignment_interval":"not_a_tree_containment_proof","timeout_seconds":120}),
    )?;
    drop(job);
    if let Some(reason) = stopped {
        return Err(reason);
    }
    Ok((code, stdout))
}
pub(super) fn cli(args: &[String]) -> (i32, Value) {
    let mut out_hint = None;
    let work = (|| -> std::result::Result<(i32, Value), CliError> {
        let mut flags = BTreeMap::new();
        let mut at = 2;
        let mut json_seen = false;
        while at < args.len() {
            let k = &args[at];
            if k == "--json" {
                if json_seen {
                    return Err(CliError::invalid("duplicate_json"));
                }
                json_seen = true;
                at += 1;
                continue;
            }
            if !matches!(
                k.as_str(),
                "--request" | "--tools" | "--out" | "--cancel-marker"
            ) || at + 1 == args.len()
                || flags.insert(k.as_str(), args[at + 1].as_str()).is_some()
            {
                return Err(CliError::invalid("invalid_or_duplicate_option"));
            }
            at += 2;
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
        let tp = Path::new(get("--tools")?);
        let out = local_absolute(Path::new(get("--out")?))?;
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        huaidj_conversion_outcome::validate_local_path(&out).map_err(CliError::invalid)?;
        if !out.starts_with(&cwd) || out == cwd {
            return Err(CliError::invalid("out_must_be_new_owned_child"));
        }
        scoped(req, &cwd, &out)?;
        scoped(tp, &cwd, &out)?;
        let request_pin = Lease::open(req)?;
        let tools_pin = Lease::open(tp)?;
        let request: Request = load_request(req)?;
        if request.schema != "mixtape.audio-prepare-request.v2"
            || request.sources.is_empty()
            || request.sources.len() > 256
        {
            return Err(CliError::invalid("invalid_native_request"));
        }
        request
            .conversion
            .validate()
            .map_err(|e| CliError::invalid(e.to_string()))?;
        if out.exists() {
            return Ok((
                4,
                json!({"status":"conflict","error":{"code":"output_exists"},"side_effects":{"observation":"no_run_started","preexisting_directory":"untouched"}}),
            ));
        }
        let _dirs = pin_dirs(out.parent().ok_or("out_parent")?)?;
        let marker = flags.get("--cancel-marker").map(Path::new);
        if let Some(m) = marker {
            scoped(m, &cwd, &out)?;
            cancelled(marker)?;
        }
        let sources = request
            .sources
            .iter()
            .map(|p| {
                scoped(p, &cwd, &out)?;
                Lease::open(p).map_err(CliError::from)
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let tools: NativeTools = load_request(tp)?;
        if tools.schema != "mixtape.audio-prepare-tools.v2"
            || tools.scan_ffmpeg.path.parent() != tools.scan_ffprobe.path.parent()
        {
            return Err(CliError::invalid("native_tools_schema_directory"));
        }
        let ts = [
            &tools.conversion_ffmpeg,
            &tools.scanner,
            &tools.scanner_manifest,
            &tools.scan_ffmpeg,
            &tools.scan_ffprobe,
        ];
        let (scanner_sha, manifest_sha, scanner_version) = scanner_identity(&tools)?;
        let expected = [
            "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3",
            scanner_sha,
            manifest_sha,
            "05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740",
            "51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b",
        ];
        let mut tool_pins = Vec::new();
        for (t, h) in ts.into_iter().zip(expected) {
            if t.sha256.to_lowercase() != h {
                return Err("untrusted_native_tool".into());
            }
            tool_pins.push(tool(t)?);
        }
        let manifest: Value = load(&tools.scanner_manifest.path)?;
        if manifest["schema"] != "urn:mixtape:audio-check:package:1"
            || manifest["version"] != scanner_version
            || manifest["exe_sha256"] != tool_pins[1].fact["sha256"]
            || manifest["exe_size_bytes"] != tool_pins[1].fact["bytes"]
        {
            return Err("scanner_manifest_mismatch".into());
        }
        fs::create_dir(&out).map_err(|e| e.to_string())?;
        out_hint = Some(out.clone());
        let _run_dirs = pin_dirs(&out)?;
        let request_raw = bytes(req)?;
        write(&out.join("prepare-request.json"), &request_raw)?;
        let tools_raw = bytes(tp)?;
        write(&out.join("prepare-tools.json"), &tools_raw)?;
        save(
            &out.join("input-binding.json"),
            &json!({"request_sha256":hash(&request_raw),"tools_config_sha256":hash(&tools_raw),"sources":sources.iter().map(|l|l.fact.clone()).collect::<Vec<_>>(),"tools":tool_pins.iter().map(|l|l.fact.clone()).collect::<Vec<_>>()}),
        )?;
        let mut items = Vec::new();
        let mut outputs = Vec::new();
        let mut output_pins = Vec::new();
        let mut outcome_files = Vec::new();
        for (i, source) in request.sources.iter().enumerate() {
            let outcome = if cancelled(marker)? {
                Outcome {
                    schema: "mixtape.native-conversion-outcome.v1".into(),
                    backend: "native_shared".into(),
                    status: "cancelled".into(),
                    source: source.clone(),
                    source_sha256: None,
                    unpack: None,
                    output: None,
                    plan: None,
                    metadata: None,
                    cover: None,
                    processes: vec![],
                    error: Some("pre_cancelled".into()),
                    set_ready: false,
                }
            } else {
                huaidj_conversion_core::native::run(
                    source,
                    &out.join(format!("item-{i}")),
                    &tools.conversion_ffmpeg.path,
                    &tools.scan_ffprobe.path,
                    &request.conversion,
                    marker.map(Path::to_path_buf),
                )
            };
            let value = serde_json::to_value(&outcome).map_err(|e| e.to_string())?;
            let file = out.join(format!("native-{i}.json"));
            save(&file, &value)?;
            outcome_files.push(json!({"path":file,"sha256":hash(&bytes(&file)?)}));
            if outcome.status == "success" {
                let p = Lease::open(Path::new(
                    value["output"]["path"]
                        .as_str()
                        .ok_or("native_output_path")?,
                ))?;
                if p.fact["sha256"] != value["output"]["sha256"]
                    || p.fact["bytes"] != value["output"]["bytes"]
                {
                    return Err("native_output_changed".into());
                }
                outputs.push(p.fact.clone());
                output_pins.push(p);
            }
            items.push(json!({"source":source,"conversion":value,"audio_integrity":"not_run","cover":outcome.cover,"source_authenticity":"unknown"}));
        }
        let mut job = Value::Null;
        let mut report = Value::Null;
        let mut scanner_error = None;
        if !outputs.is_empty() && !cancelled(marker)? {
            match scan(&tools, &out, &outputs, marker) {
                Ok((j, r)) => {
                    job = j;
                    report = r;
                }
                Err(e) => scanner_error = Some(e),
            }
        }
        for item in &mut items {
            if item["conversion"]["status"] == "success" {
                if let Some(r) = report["items"].as_array().and_then(|rs| {
                    rs.iter()
                        .find(|r| r["path"] == item["conversion"]["output"]["path"])
                }) {
                    item["audio_integrity"] = r.clone();
                }
            }
        }
        let ready = items
            .iter()
            .filter(|i| i["audio_integrity"]["status"] == "success")
            .count();
        let (code, status) = if cancelled(marker)?
            || items
                .iter()
                .any(|i| i["conversion"]["status"] == "cancelled")
            || job["status"] == "cancelled"
        {
            (5, "cancelled")
        } else if scanner_error.is_some() {
            (3, "failed")
        } else if ready == items.len() {
            (0, "completed")
        } else if ready > 0 {
            (4, "partial")
        } else {
            (3, "failed")
        };
        for p in sources
            .iter()
            .chain(tool_pins.iter())
            .chain(output_pins.iter())
            .chain([&request_pin, &tools_pin])
        {
            p.check()?;
        }
        let mut v = envelope(
            code,
            json!({"status":status,"items":items,"conversion":{"backend":"native_shared","outcome_files":outcome_files},"scan":job,"scan_report":report,"output_leases":outputs,"input_after":sources.iter().map(|l|l.fact.clone()).collect::<Vec<_>>(),"error":scanner_error,"cover":"observed_per_item","side_effects":observe(&out)}),
        );
        v["side_effects"]["observation_phase"] = json!("before_prepare_result_file_create");
        save(&out.join("prepare-result.json"), &v)?;
        Ok((code, v))
    })();
    match work {
        Ok((code, v)) => (code, envelope(code, v)),
        Err(e) => {
            let side = out_hint
                .as_deref()
                .map(observe)
                .unwrap_or_else(|| json!({"observation":"no_run_started"}));
            (
                e.code,
                envelope(
                    e.code,
                    json!({"status":if e.code==2{"invalid_request"}else{"failed"},"error":{"code":"native_preflight_or_io","detail":e.detail},"side_effects":side}),
                ),
            )
        }
    }
}
pub(super) fn verify(
    root: &Path,
    result: Value,
    mut pins: Vec<OwnedFile>,
    dirs: OwnedDirs,
) -> Result<PreparedRun> {
    if !matches!(
        result["version"].as_str(),
        Some("0.5.0-conversion.1" | "0.5.1-conversion.1" | VERSION)
    ) || result["backend"] != "native_shared"
    {
        return Err("native_result_contract".into());
    }
    let code = result["exit_code"].as_i64().ok_or("native_exit")?;
    let expected = match code {
        0 => "completed",
        3 => "failed",
        4 => "partial",
        5 => "cancelled",
        _ => return Err("native_non_run_result".into()),
    };
    if result["status"] != expected {
        return Err("native_status_exit".into());
    }
    let binding_file = OwnedFile::open(&root.join("input-binding.json"))?;
    let binding = binding_file.json()?;
    pins.push(binding_file);
    let request_file = OwnedFile::open(&root.join("prepare-request.json"))?;
    let tools_file = OwnedFile::open(&root.join("prepare-tools.json"))?;
    if request_file.fact()["sha256"] != binding["request_sha256"]
        || tools_file.fact()["sha256"] != binding["tools_config_sha256"]
    {
        return Err("native_request_or_tools_changed".into());
    }
    let req: Request = serde_json::from_slice(&request_file.raw()?).map_err(|e| e.to_string())?;
    req.conversion.validate().map_err(|e| e.to_string())?;
    let tool_config: NativeTools =
        serde_json::from_slice(&tools_file.raw()?).map_err(|e| e.to_string())?;
    if req.schema != "mixtape.audio-prepare-request.v2"
        || tool_config.schema != "mixtape.audio-prepare-tools.v2"
    {
        return Err("native_request_schema".into());
    }
    pins.extend([request_file, tools_file]);
    let items = result["items"].as_array().ok_or("native_items")?;
    let records = result["conversion"]["outcome_files"]
        .as_array()
        .ok_or("native_records")?;
    if items.len() != req.sources.len() || records.len() != items.len() {
        return Err("native_item_conservation".into());
    }
    if binding["sources"].as_array().map(Vec::len) != Some(req.sources.len()) {
        return Err("native_source_binding_count".into());
    }
    for (i, s) in binding["sources"]
        .as_array()
        .ok_or("native_sources")?
        .iter()
        .enumerate()
    {
        if s["path"] != json!(&req.sources[i]) {
            return Err("native_source_binding_order".into());
        }
    }
    let (scanner_sha, manifest_sha, scanner_version) = scanner_identity(&tool_config)?;
    let expected_tools = [
        (
            &tool_config.conversion_ffmpeg,
            "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3",
        ),
        (&tool_config.scanner, scanner_sha),
        (&tool_config.scanner_manifest, manifest_sha),
        (
            &tool_config.scan_ffmpeg,
            "05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740",
        ),
        (
            &tool_config.scan_ffprobe,
            "51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b",
        ),
    ];
    if binding["tools"].as_array().map(Vec::len) != Some(expected_tools.len()) {
        return Err("native_tool_binding_count".into());
    }
    for (i, (t, h)) in expected_tools.iter().enumerate() {
        // Trusted tool bytes may reside outside the owned media workdir.
        // Use the existing fixed-tool lease, preserving OwnedFile media scope.
        let p = OwnedFile { inner: tool(t)? };
        if t.sha256.to_lowercase() != *h
            || p.fact()["sha256"] != *h
            || p.fact() != binding["tools"][i]
        {
            return Err("native_tool_replay".into());
        }
        pins.push(p);
    }
    for source in binding["sources"].as_array().ok_or("native_sources")? {
        let p = OwnedFile::open(Path::new(source["path"].as_str().ok_or("source_path")?))?;
        if p.fact() != *source {
            return Err("native_source_changed".into());
        }
        pins.push(p);
    }
    for (i, record) in records.iter().enumerate() {
        let path = root.join(format!("native-{i}.json"));
        if record["path"] != json!(&path) {
            return Err("native_record_scope".into());
        }
        let p = OwnedFile::open(&path)?;
        let raw = p.raw()?;
        if p.fact()["sha256"] != record["sha256"] {
            return Err("native_outcome_sha".into());
        }
        let outcome: Outcome = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        if serde_json::to_value(&outcome).map_err(|e| e.to_string())? != items[i]["conversion"]
            || outcome.source != req.sources[i]
            || outcome.backend != "native_shared"
            || outcome.schema != "mixtape.native-conversion-outcome.v1"
            || outcome.set_ready
        {
            return Err("native_outcome_replay".into());
        }
        if outcome.status == "success"
            && (!outcome.processes.iter().any(|p| {
                p.executable == tool_config.conversion_ffmpeg.path.to_string_lossy()
                    && p.exit_code == Some(0)
                    && p.reaped
            }) || outcome.output.is_none()
                || outcome.error.is_some())
        {
            return Err("native_success_without_execution".into());
        }
        if !matches!(outcome.status.as_str(), "success" | "failed" | "cancelled") {
            return Err("native_item_status".into());
        }
        if let Some(h) = &outcome.source_sha256 {
            if json!(h) != binding["sources"][i]["sha256"] {
                return Err("native_source_hash_replay".into());
            }
        }
        let mut effective_preset = req.conversion.preset;
        if let Some(plan) = &outcome.plan {
            if plan["RequestedPreset"]
                != serde_json::to_value(req.conversion.preset).map_err(|e| e.to_string())?
                || plan["RequestedRate"] != json!(req.conversion.sample_rate)
                || plan["Device"] != json!(req.conversion.device)
                || plan["SourcePath"] != outcome.unpack.as_ref().map(|v|v["receipt"]["AudioPath"].clone()).unwrap_or_else(||json!(&req.sources[i]))
                || plan["NameInput"] != outcome.unpack.as_ref().map(|_|json!(&req.sources[i])).unwrap_or(Value::Null)
            {
                return Err("native_plan_request_replay".into());
            }
            let request_path = root.join(format!("item-{i}/request.json"));
            let request_pin = OwnedFile::open(&request_path)?;
            if request_pin.fact()["sha256"] != plan["RequestSha256"] {
                return Err("native_conversion_request_binding".into());
            }
            effective_preset = huaidj_conversion_core::native::verify_conversion_plan(
                &request_path, &req.conversion, plan).map_err(|e|e.to_string())?;
            pins.push(request_pin);
        }
        if outcome.status == "success" {
            let output = outcome.output.as_ref().ok_or("native_output")?;
            let metadata = outcome.metadata.as_ref().ok_or("native_metadata")?;
            if outcome.source_sha256.is_none()
                || outcome.plan.is_none()
                || output["full_decode"] != "passed"
                || output["facts_match_request"] != true
                || metadata["unexpected_loss"] != json!([])
            {
                return Err("native_success_proof_missing".into());
            }
            if !outcome.processes.iter().any(|p| {
                p.exit_code == Some(0)
                    && p.reaped
                    && !p.terminated
                    && p.executable == tool_config.conversion_ffmpeg.path.to_string_lossy()
                    && p.argv.windows(2).any(|w| w == ["-f", "null"])
                    && p.argv.iter().any(|a| a == "-xerror")
            }) {
                return Err("native_decode_proof_missing".into());
            }
            if outcome.processes.iter().any(|p| {
                p.executable != tool_config.conversion_ffmpeg.path.to_string_lossy()
                    && p.executable != tool_config.scan_ffprobe.path.to_string_lossy()
            }) {
                return Err("native_untrusted_process".into());
            }
            if let Some(unpack)=&outcome.unpack {
                let receipt_path=root.join(format!("item-{i}")).join("stage").join("unpacked").join("result.json");
                if unpack["receipt_path"]!=json!(&receipt_path) { return Err("NCM receipt scope".into()); }
                let receipt_pin=OwnedFile::open(&receipt_path)?;
                if receipt_pin.fact()["sha256"]!=unpack["receipt_sha256"] || receipt_pin.json()?!=unpack["receipt"] {return Err("NCM receipt binding".into());}
                // The hash-bound receipt must stay inside this item's unpack directory.
                for k in ["AudioPath","OriginalCoverPath"] {
                    if let Some(p)=unpack["receipt"][k].as_str() {
                        if !Path::new(p).starts_with(receipt_path.parent().ok_or("NCM parent")?) { return Err("NCM raw path scope".into()); }
                        pins.push(OwnedFile::open(Path::new(p))?);
                    }
                }
                match unpack["receipt"]["Schema"].as_str() {
                    Some("mixtape.ncm-unpack.v1") => {
                        let r=huaidj_conversion_core::ncm::receipt(&receipt_path).map_err(|e|e.to_string())?;
                        huaidj_conversion_core::ncm::verify(&req.sources[i],&r).map_err(|e|e.to_string())?;
                    }
                    Some("mixtape.dj-audio-unpack.v1") => {
                        let r=huaidj_conversion_core::dj_unpack::receipt(&receipt_path).map_err(|e|e.to_string())?;
                        huaidj_conversion_core::dj_unpack::verify(&req.sources[i],&r,req.conversion.key_file.as_deref(),req.conversion.key_database.as_deref()).map_err(|e|e.to_string())?;
                    }
                    _ => return Err("native encrypted receipt schema".into()),
                }
                if effective_preset == huaidj_conversion_core::Preset::Original && (output["sha256"]!=unpack["receipt"]["AudioSha256"] || output["decoded_original_byte_equal"]!=true) {return Err("NCM Original replay".into());}
                pins.push(receipt_pin);
            }
            if outcome.unpack.is_none() && effective_preset == huaidj_conversion_core::Preset::Original
                && (output["sha256"] != binding["sources"][i]["sha256"]
                    || output["original_byte_equal"] != true)
            {
                return Err("native_original_replay".into());
            }
            if let Some(cover) = &outcome.cover {
                if !cover["retained_original"].is_null() {
                    let archive_path = Path::new(
                        cover["retained_original"]["path"]
                            .as_str()
                            .ok_or("native_cover_path")?,
                    );
                    if !archive_path.starts_with(root.join(format!("item-{i}/cover-sources"))) {
                        return Err("native_cover_scope".into());
                    }
                    let archive = OwnedFile::open(archive_path)?;
                    if archive.fact()["sha256"] != cover["retained_original"]["sha256"]
                        || archive.fact()["sha256"] != cover["source_original"]["sha256"]
                    {
                        return Err("native_cover_hash".into());
                    }
                    pins.push(archive);
                }
            }
        }
        pins.push(p);
    }
    let outputs = result["output_leases"].as_array().ok_or("native_outputs")?;
    if outputs.len()
        != items
            .iter()
            .filter(|x| x["conversion"]["status"] == "success")
            .count()
    {
        return Err("native_output_conservation".into());
    }
    if outputs.is_empty() {
        return Ok(PreparedRun {
            ready: vec![],
            result,
            _files: pins,
            _dirs: dirs,
        });
    }
    let scan_file = OwnedFile::open(&root.join("scan.stdout"))?;
    let process_file = OwnedFile::open(&root.join("scan.process.json"))?;
    let report_file = OwnedFile::open(&root.join("scan-run/report.json"))?;
    let job = scan_file.json()?;
    let process = process_file.json()?;
    let report = report_file.json()?;
    let job_request = OwnedFile::open(&root.join("scan-run/job_request.json"))?;
    let q = job_request.json()?;
    if job != result["scan"]
        || report != result["scan_report"]
        || scan_file.fact()["sha256"] != process["stdout_sha256"]
        || job_request.fact()["sha256"] != job["request_sha256"]
        || job["build"]["sha256"] != scanner_sha
        || job["package"]["sha256"] != manifest_sha
        || job["build"]["version"] != scanner_version
        || job["package"]["version"] != scanner_version
        || process["executable"] != json!(&tool_config.scanner.path)
        || process["reaped"] != true
        || process["terminated"] != false
        || process["job_assigned"] != true
    {
        return Err("native_scan_replay".into());
    }
    scan_contract(
        &job,
        &report,
        outputs,
        process["exit"].as_i64().ok_or("scan_exit")? as i32,
        &root.join("scan-run"),
    )?;
    if q["inputs"].as_array().map(Vec::len) != Some(outputs.len()) {
        return Err("native_scan_input_count".into());
    }
    let mut ready = Vec::new();
    for (i, o) in outputs.iter().enumerate() {
        let path = Path::new(o["path"].as_str().ok_or("output_path")?);
        if !path.starts_with(root) {
            return Err("native_output_scope".into());
        }
        let p = OwnedFile::open(path)?;
        if p.fact() != *o
            || q["inputs"][i]["path"] != o["path"]
            || q["inputs"][i]["input_id"] != format!("input-{i}")
        {
            return Err("native_output_or_scan_input_changed".into());
        }
        let item = items
            .iter()
            .find(|x| {
                x["conversion"]["status"] == "success"
                    && x["conversion"]["output"]["path"] == o["path"]
            })
            .ok_or("native_output_without_success")?;
        if item["conversion"]["output"]["sha256"] != o["sha256"]
            || item["conversion"]["output"]["bytes"] != o["bytes"]
            || item["audio_integrity"] != report["items"][i]
        {
            return Err("native_ready_replay".into());
        }
        if report["items"][i]["status"] == "success" && matches!(code, 0 | 4) {
            bind_scan_container(&item["conversion"]["output"], &report["items"][i])?;
            ready.push(p.fact());
        }
        pins.push(p);
    }
    if (code == 0 && ready.len() != items.len())
        || (code == 4 && (ready.is_empty() || ready.len() == items.len()))
        || (code == 3
            && report["items"]
                .as_array()
                .is_some_and(|rs| rs.iter().any(|r| r["status"] == "success")))
    {
        return Err("native_global_status_replay".into());
    }
    for a in job["artifacts"].as_array().ok_or("artifacts")? {
        let name = a["relative_path"].as_str().ok_or("artifact_name")?;
        if !matches!(name, "report.json" | "report.html") {
            return Err("artifact_name".into());
        }
        let p = OwnedFile::open(&root.join("scan-run").join(name))?;
        if p.fact()["sha256"] != a["sha256"] || p.fact()["bytes"] != a["size_bytes"] {
            return Err("native_artifact_changed".into());
        }
        pins.push(p);
    }
    pins.extend([scan_file, process_file, report_file, job_request]);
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
    use super::bind_scan_container;
    use serde_json::json;

    #[test]
    fn scan_container_cannot_be_erased_or_relabelled() {
        for (actual, canonical) in [
            ("wav", "wav"),
            ("flac", "flac"),
            ("mp3", "mp3"),
            ("aac", "aac"),
            ("mov,mp4,m4a,3gp,3g2,mj2", "m4a"),
        ] {
            let output = json!({"probe":{"format":{"format_name":actual}}});
            assert!(
                bind_scan_container(&output, &json!({"facts":{"container":canonical}})).is_ok()
            );
            assert!(bind_scan_container(&output, &json!({})).is_err());
            assert!(bind_scan_container(&output, &json!({"facts":{"container":"wrong"}})).is_err());
            if canonical != "wav" {
                assert!(
                    bind_scan_container(&output, &json!({"facts":{"container":"wav"}})).is_err()
                );
            }
        }
    }
}
