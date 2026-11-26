use crate::{FrameStats, ScanPolicy, analyze, error, paths::DirectoryPins};
use huaidj_job_core::{
    ArtifactDescriptor, BuildIdentity, ErrorCode, InputSpec, ItemResult, ItemStatus, JobError,
    JobRequestV1, JobResultV1, JobStatus, REQUEST_SCHEMA, RESULT_SCHEMA, parse_request,
    parse_result_contract, validate_local_document_path,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
fn ioe(_: std::io::Error) -> JobError {
    error(ErrorCode::Io, "owned frame file operation failed")
}
fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn pin(path: &Path) -> Result<File, JobError> {
    validate_local_document_path(
        path.to_str()
            .ok_or_else(|| error(ErrorCode::UnsafePath, "path must be Unicode"))?,
    )?;
    for p in path.ancestors() {
        if std::fs::symlink_metadata(p).map_err(ioe)?.file_attributes() & 0x400 != 0 {
            return Err(error(
                ErrorCode::UnsafePath,
                "reparse input/document paths unsupported",
            ));
        }
    }
    let f = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x00200000)
        .open(path)
        .map_err(ioe)?;
    let m = f.metadata().map_err(ioe)?;
    if !m.is_file() || m.file_attributes() & 0x400 != 0 {
        return Err(error(ErrorCode::UnsafePath, "ordinary file required"));
    }
    Ok(f)
}
fn document(path: &Path, max: usize) -> Result<Vec<u8>, JobError> {
    let f = pin(path)?;
    let mut b = Vec::new();
    f.take(max as u64 + 1).read_to_end(&mut b).map_err(ioe)?;
    if b.len() > max {
        return Err(error(
            ErrorCode::LimitExceeded,
            "document exceeds supported bytes",
        ));
    }
    Ok(b)
}
fn hash_file<F: FnMut() -> bool>(f: &mut File, mut stop: F) -> Result<String, JobError> {
    f.seek(SeekFrom::Start(0)).map_err(ioe)?;
    let mut h = Sha256::new();
    let mut b = [0; 131072];
    loop {
        if stop() {
            return Err(error(ErrorCode::Cancelled, "source hashing interrupted"));
        }
        let n = f.read(&mut b).map_err(ioe)?;
        if n == 0 {
            break;
        }
        h.update(&b[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}
#[repr(C)]
struct FileId {
    volume: u64,
    id: [u8; 16],
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandleEx(
        h: *mut c_void,
        class: i32,
        info: *mut c_void,
        size: u32,
    ) -> i32;
}
pub fn identity(file: &File) -> Result<String, JobError> {
    let mut i = FileId {
        volume: 0,
        id: [0; 16],
    };
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            18,
            (&mut i as *mut FileId).cast(),
            std::mem::size_of::<FileId>() as u32,
        )
    } == 0
    {
        return Err(error(
            ErrorCode::Io,
            "physical frame file identity unavailable",
        ));
    }
    Ok(format!(
        "{:016x}-{}",
        i.volume,
        i.id.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    version: String,
    exe_sha256: String,
    exe_size_bytes: u64,
}
struct Runtime {
    build: BuildIdentity,
    package: BuildIdentity,
    _exe: File,
    _dirs: DirectoryPins,
}
impl Runtime {
    fn load(exe: &Path, manifest: &Path) -> Result<Self, JobError> {
        let raw = document(manifest, 16384)?;
        let m: Manifest = serde_json::from_slice(&raw)
            .map_err(|_| error(ErrorCode::InvalidDocument, "manifest invalid"))?;
        if m.schema != "urn:mixtape:mp3-frames:package:1" || m.version != env!("CARGO_PKG_VERSION")
        {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "manifest schema/version mismatch",
            ));
        }
        let dirs = DirectoryPins::acquire(
            exe.parent()
                .ok_or_else(|| error(ErrorCode::UnsafePath, "exe parent unavailable"))?,
        )?;
        let mut f = pin(exe)?;
        if f.metadata().map_err(ioe)?.len() != m.exe_size_bytes {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "current EXE size mismatch",
            ));
        }
        let sha = hash_file(&mut f, || false)?;
        if sha != m.exe_sha256 {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "current EXE hash mismatch",
            ));
        }
        Ok(Self {
            build: BuildIdentity {
                version: m.version.clone(),
                sha256: sha,
            },
            package: BuildIdentity {
                version: m.version,
                sha256: hash(&raw),
            },
            _exe: f,
            _dirs: dirs,
        })
    }
}
#[derive(Serialize)]
struct Row {
    input_id: String,
    path: String,
    status: ItemStatus,
    sha256: Option<String>,
    size_bytes: Option<u64>,
    physical_file_identity: Option<String>,
    facts: Option<FrameStats>,
    error: Option<JobError>,
}
fn row(i: &InputSpec) -> Row {
    Row {
        input_id: i.input_id.clone(),
        path: i.path.clone(),
        status: ItemStatus::Unknown,
        sha256: None,
        size_bytes: None,
        physical_file_identity: None,
        facts: None,
        error: None,
    }
}
fn inspect(
    i: &InputSpec,
    row: &mut Row,
    policy: ScanPolicy,
    timeout: u64,
    stop: &Path,
) -> Result<(), JobError> {
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let path = Path::new(&i.path);
    let dirs = DirectoryPins::acquire(
        path.parent()
            .ok_or_else(|| error(ErrorCode::UnsafePath, "source parent missing"))?,
    )?;
    let mut f = pin(path)?;
    let before = f.metadata().map_err(ioe)?;
    let id = identity(&f)?;
    row.size_bytes = Some(before.len());
    row.physical_file_identity = Some(id.clone());
    let sha = hash_file(&mut f, || stop.exists() || Instant::now() >= deadline).map_err(|e| {
        if e.code == ErrorCode::Cancelled && Instant::now() >= deadline && !stop.exists() {
            error(ErrorCode::Timeout, "hashing exceeded item deadline")
        } else {
            e
        }
    })?;
    row.sha256 = Some(sha.clone());
    if i.expected_sha256.as_ref().is_some_and(|h| *h != sha)
        || i.expected_size_bytes.is_some_and(|s| s != before.len())
    {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "expected input bytes/size mismatch",
        ));
    }
    let facts = analyze(&mut f, before.len(), policy, || {
        stop.exists() || Instant::now() >= deadline
    })
    .map_err(|e| {
        if e.code == ErrorCode::Cancelled && Instant::now() >= deadline && !stop.exists() {
            error(ErrorCode::Timeout, "frame traversal exceeded item deadline")
        } else {
            e
        }
    })?;
    let failed = facts.frame_integrity == "failed";
    row.facts = Some(facts);
    dirs.validate()?;
    let after = f.metadata().map_err(ioe)?;
    if before.len() != after.len()
        || before.last_write_time() != after.last_write_time()
        || id != identity(&f)?
        || id != identity(&pin(path)?)?
    {
        return Err(error(
            ErrorCode::Conflict,
            "frame source changed during observation",
        ));
    }
    if failed {
        Err(error(
            ErrorCode::IntegrityFailure,
            "frame boundaries contain corruption or truncation",
        ))
    } else {
        Ok(())
    }
}
fn escaped(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn html(rows: &[Row]) -> Vec<u8> {
    let mut s="<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>MP3 帧检查</title><body><h1>MP3 帧检查</h1><p>检查帧边界和码率统计，不验证解码、CRC 或原始音源真实性。有限扫描不代表全部帧已检查。帧时钟估计不等于去除编码器延迟后的播放时长。</p><table><tr><th>文件</th><th>完整帧</th><th>遍历全部</th><th>帧边界</th><th>码率模式</th><th>错误</th></tr>".to_owned();
    for r in rows {
        let (count, full, integrity, mode) = r
            .facts
            .as_ref()
            .map(|f| {
                (
                    f.frame_count,
                    f.full_frame_scan,
                    f.frame_integrity.as_str(),
                    f.bitrate_mode.as_str(),
                )
            })
            .unwrap_or((0, false, "unknown", "unknown"));
        s.push_str(&format!(
            "<tr><td>{}</td><td>{count}</td><td>{full}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escaped(&r.path),
            escaped(integrity),
            escaped(mode),
            escaped(r.error.as_ref().map(|e| e.detail.as_str()).unwrap_or(""))
        ));
    }
    s.push_str("</table><p>原始音源：未知；完整解码与 CRC 校验：未检查。</p></body></html>");
    s.into_bytes()
}
fn write(guard: &DirectoryPins, name: &str, b: &[u8]) -> Result<File, JobError> {
    let mut f = guard.create_file(name)?;
    f.write_all(b).map_err(ioe)?;
    f.sync_all().map_err(ioe)?;
    Ok(f)
}
fn run(raw: &[u8], rt: &Runtime) -> Result<JobResultV1, JobError> {
    let v = parse_request(raw)?;
    let req = v.request();
    if req.capability_id != "audio.mp3-frames" || req.build != rt.build || req.package != rt.package
    {
        return Err(error(
            ErrorCode::StaleResult,
            "request differs from native frame capability/build/package",
        ));
    }
    if req.options.keys().any(|k| {
        !matches!(
            k.as_str(),
            "max_frames" | "max_scan_bytes" | "timeout_seconds"
        )
    }) {
        return Err(error(ErrorCode::InvalidRequest, "unknown frame option"));
    }
    let option = |name: &str, default: u64| -> Result<u64, JobError> {
        match req.options.get(name) {
            None => Ok(default),
            Some(n) => n.as_u64().ok_or_else(|| {
                error(
                    ErrorCode::InvalidRequest,
                    "frame options must be unsigned integers",
                )
            }),
        }
    };
    let policy = ScanPolicy {
        max_frames: option("max_frames", 3_000_000)?,
        max_scan_bytes: option("max_scan_bytes", 16 * 1024 * 1024 * 1024)?,
    };
    policy.validate()?;
    let timeout = option("timeout_seconds", 900)?;
    if !(1..=900).contains(&timeout) {
        return Err(error(ErrorCode::InvalidRequest, "timeout must be1..900"));
    }
    let root = Path::new(&req.output_root);
    let stop = root.join("STOP");
    if req.cancel_signal.as_deref() != stop.to_str() {
        return Err(error(
            ErrorCode::InvalidRequest,
            "cancel signal must be exact run-root/STOP",
        ));
    }
    let key = req.output_root.replace('/', "\\").to_lowercase() + "\\";
    if req
        .inputs
        .iter()
        .any(|i| i.path.replace('/', "\\").to_lowercase().starts_with(&key))
    {
        return Err(error(
            ErrorCode::UnsafePath,
            "sources cannot be inside new output root",
        ));
    }
    let mut dir = DirectoryPins::acquire(
        root.parent()
            .ok_or_else(|| error(ErrorCode::UnsafePath, "output parent unavailable"))?,
    )?;
    dir.create_child(root)?;
    let mut artifacts_held = vec![write(&dir, "job_request.json", raw)?];
    let mut rows = Vec::new();
    let mut cancelled = false;
    for i in &req.inputs {
        let mut r = row(i);
        let result = if cancelled || stop.exists() {
            Err(error(ErrorCode::Cancelled, "cancelled before frame input"))
        } else {
            inspect(i, &mut r, policy, timeout, &stop)
        };
        match result {
            Ok(()) => r.status = ItemStatus::Success,
            Err(e) => {
                r.status = if e.code == ErrorCode::Cancelled {
                    cancelled = true;
                    ItemStatus::Cancelled
                } else {
                    ItemStatus::Failed
                };
                r.error = Some(e)
            }
        }
        rows.push(r);
    }
    let successes = rows
        .iter()
        .filter(|r| r.status == ItemStatus::Success)
        .count();
    let status = if cancelled {
        JobStatus::Cancelled
    } else if successes == rows.len() {
        JobStatus::Completed
    } else if successes > 0 {
        JobStatus::Partial
    } else {
        JobStatus::Failed
    };
    let report = serde_json::json!({"schema":"urn:mixtape:mp3-frames:report:1","run_id":req.run_id,"request_sha256":v.request_sha256(),"build":req.build,"package":req.package,"status":status,"output_outer_ancestor_boundary":dir.outer_boundary,"semantics":"successful item means requested analysis policy completed; bounded facts do not certify complete frame coverage or healthy decode","source_authenticity":"unknown","decode_integrity":"not_checked","crc_validation":"not_checked","items":rows});
    let report = serde_json::to_vec_pretty(&report)
        .map_err(|_| error(ErrorCode::InvalidDocument, "report serialization failed"))?;
    let mut artifacts = Vec::new();
    for (name, b) in [("report.json", report), ("report.html", html(&rows))] {
        artifacts_held.push(write(&dir, name, &b)?);
        artifacts.push(ArtifactDescriptor {
            relative_path: name.into(),
            sha256: hash(&b),
            size_bytes: b.len() as u64,
            source_input_ids: req.inputs.iter().map(|i| i.input_id.clone()).collect(),
        })
    }
    let result = JobResultV1 {
        schema: RESULT_SCHEMA.into(),
        run_id: req.run_id.clone(),
        capability_id: req.capability_id.clone(),
        request_sha256: v.request_sha256().into(),
        build: req.build.clone(),
        package: req.package.clone(),
        output_root: req.output_root.clone(),
        status,
        items: rows
            .iter()
            .map(|r| ItemResult {
                input_id: r.input_id.clone(),
                status: r.status,
                observed_sha256: r.sha256.clone(),
                observed_size_bytes: r.size_bytes,
                error: r.error.clone(),
            })
            .collect(),
        artifacts,
        errors: vec![],
    };
    let b = serde_json::to_vec_pretty(&result)
        .map_err(|_| error(ErrorCode::InvalidDocument, "result serialization failed"))?;
    parse_result_contract(&b, &v)?;
    artifacts_held.push(write(&dir, "job_result.json", &b)?);
    dir.validate()?;
    Ok(result)
}
pub fn execute() -> Result<i32, JobError> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let exe = std::env::current_exe().map_err(ioe)?;
    let mut manifest = exe
        .parent()
        .ok_or_else(|| error(ErrorCode::UnsafePath, "exe parent missing"))?
        .join("PACKAGE_MANIFEST.json");
    let mut policy = ScanPolicy::default();
    let mut timeout = 900;
    let mut options_supplied = false;
    for flag in [
        "--manifest",
        "--max-frames",
        "--max-scan-bytes",
        "--timeout-seconds",
    ] {
        if let Some(i) = args.iter().position(|a| a == flag) {
            if i + 1 >= args.len() {
                return Err(error(ErrorCode::InvalidRequest, "option value missing"));
            }
            let value = args.remove(i + 1);
            args.remove(i);
            if flag == "--manifest" {
                manifest = PathBuf::from(value)
            } else {
                options_supplied = true;
                let n = value.parse::<u64>().map_err(|_| {
                    error(ErrorCode::InvalidRequest, "option must be unsigned integer")
                })?;
                match flag {
                    "--max-frames" => policy.max_frames = n,
                    "--max-scan-bytes" => policy.max_scan_bytes = n,
                    _ => timeout = n,
                }
            }
        }
    }
    let scan = matches!(args.as_slice(),[x,_,_]if x=="--scan-list");
    let job = matches!(args.as_slice(),[x,_]if x=="--run-job");
    let check = matches!(args.as_slice(),[x]if x=="--check-install");
    if !scan && !job && !check {
        return Err(error(
            ErrorCode::InvalidRequest,
            "usage: --scan-list ABS_FILES_JSON ABS_NEW_RUN [--max-frames N] [--max-scan-bytes N] [--timeout-seconds N]; or --run-job ABS_JOB_JSON; or --check-install",
        ));
    }
    policy.validate()?;
    if !(1..=900).contains(&timeout) || (job && options_supplied) {
        return Err(error(
            ErrorCode::InvalidRequest,
            "invalid timeout/options: --run-job policy belongs in request",
        ));
    }
    let rt = Runtime::load(&exe, &manifest)?;
    if check {
        println!(
            "{}",
            serde_json::json!({"build":rt.build,"package":rt.package,"native_rust_business":true,"business_job_executed":false,"ffmpeg_dependency":false,"decode_integrity":"not_checked","crc_validation":"not_checked"})
        );
        return Ok(0);
    }
    let raw = if scan {
        let paths: Vec<String> =
            serde_json::from_slice(&document(Path::new(&args[1]), 1024 * 1024)?).map_err(|_| {
                error(
                    ErrorCode::InvalidDocument,
                    "file list must be UTF8 JSON path array",
                )
            })?;
        let root = Path::new(&args[2]);
        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| error(ErrorCode::Unknown, "clock unavailable"))?
            .as_nanos();
        let req = JobRequestV1 {
            schema: REQUEST_SCHEMA.into(),
            run_id: format!("mp3-{}-{tick}", std::process::id()),
            capability_id: "audio.mp3-frames".into(),
            build: rt.build.clone(),
            package: rt.package.clone(),
            inputs: paths
                .into_iter()
                .enumerate()
                .map(|(i, path)| InputSpec {
                    input_id: format!("input-{i}"),
                    path,
                    expected_sha256: None,
                    expected_size_bytes: None,
                })
                .collect(),
            output_root: args[2].clone(),
            options: BTreeMap::from([
                ("max_frames".into(), policy.max_frames.into()),
                ("max_scan_bytes".into(), policy.max_scan_bytes.into()),
                ("timeout_seconds".into(), timeout.into()),
            ]),
            cancel_signal: Some(root.join("STOP").to_string_lossy().into_owned()),
        };
        serde_json::to_vec_pretty(&req)
            .map_err(|_| error(ErrorCode::InvalidDocument, "request serialization failed"))?
    } else {
        document(Path::new(&args[1]), 1024 * 1024)?
    };
    let result = run(&raw, &rt)?;
    println!(
        "{}",
        serde_json::to_string(&result)
            .map_err(|_| error(ErrorCode::InvalidDocument, "result serialization failed"))?
    );
    Ok(match result.status {
        JobStatus::Completed => 0,
        JobStatus::Partial => 4,
        JobStatus::Cancelled => 5,
        JobStatus::Failed => 3,
    })
}
