use crate::{
    AudioFacts, ProcessPolicy, container_consistency, error, probe_facts, riff_integrity,
    run_process,
};
use huaidj_job_core::{
    ArtifactDescriptor, BuildIdentity, ErrorCode, InputSpec, ItemResult, ItemStatus, JobError,
    JobRequestV1, JobResultV1, JobStatus, REQUEST_SCHEMA, RESULT_SCHEMA, ValidatedRequest,
    parse_request, parse_result_contract, validate_local_document_path,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
pub fn hash_bytes(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn ioerr(_: std::io::Error) -> JobError {
    error(ErrorCode::Io, "local file operation failed")
}
fn ordinary(path: &Path, exists: bool) -> Result<(), JobError> {
    validate_local_document_path(
        path.to_str()
            .ok_or_else(|| error(ErrorCode::UnsafePath, "path must be Unicode"))?,
    )?;
    let mut ancestors = path.ancestors();
    if !exists {
        ancestors.next();
    }
    for p in ancestors {
        if p.as_os_str().is_empty() {
            continue;
        }
        let m = fs::symlink_metadata(p).map_err(ioerr)?;
        if m.file_attributes() & 0x400 != 0 {
            return Err(error(
                ErrorCode::UnsafePath,
                "reparse-point paths are not supported",
            ));
        }
    }
    Ok(())
}
fn pin(path: &Path) -> Result<File, JobError> {
    ordinary(path, true)?;
    let f = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x00200000)
        .open(path)
        .map_err(ioerr)?;
    let metadata = f.metadata().map_err(ioerr)?;
    if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
        return Err(error(
            ErrorCode::UnsafePath,
            "input must be a regular local file",
        ));
    }
    Ok(f)
}
pub fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, JobError> {
    let mut f = pin(path)?;
    let mut b = Vec::new();
    Read::by_ref(&mut f)
        .take(limit as u64 + 1)
        .read_to_end(&mut b)
        .map_err(ioerr)?;
    if b.len() > limit {
        return Err(error(
            ErrorCode::LimitExceeded,
            "document exceeds size limit",
        ));
    }
    Ok(b)
}
fn file_hash<F: FnMut() -> bool>(
    f: &mut File,
    deadline: Instant,
    mut cancel: F,
) -> Result<String, JobError> {
    f.seek(SeekFrom::Start(0)).map_err(ioerr)?;
    let mut h = Sha256::new();
    let mut b = [0; 131072];
    loop {
        if cancel() {
            return Err(error(
                ErrorCode::Cancelled,
                "cancelled during source hashing",
            ));
        }
        if Instant::now() >= deadline {
            return Err(error(
                ErrorCode::Timeout,
                "hashing exceeded per-item deadline",
            ));
        }
        let n = f.read(&mut b).map_err(ioerr)?;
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
        h: *mut std::ffi::c_void,
        class: i32,
        info: *mut std::ffi::c_void,
        size: u32,
    ) -> i32;
}
pub(crate) fn identity(file: &File) -> Result<String, JobError> {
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
        return Err(error(ErrorCode::Io, "physical source identity unavailable"));
    }
    Ok(format!(
        "{:016x}-{}",
        i.volume,
        i.id.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageManifest {
    schema: String,
    version: String,
    exe_sha256: String,
    exe_size_bytes: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tool {
    sha256: String,
    size_bytes: u64,
    version: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tools {
    schema: String,
    ffmpeg: Tool,
    ffprobe: Tool,
}
pub struct Runtime {
    pub build: BuildIdentity,
    pub package: BuildIdentity,
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    _pins: Vec<File>,
    _directories: Vec<crate::paths::DirectoryPins>,
}
impl Runtime {
    pub fn load(exe: &Path, manifest: &Path, tools_dir: &Path) -> Result<Self, JobError> {
        let raw = read_bounded(manifest, 16384)?;
        let m: PackageManifest = serde_json::from_slice(&raw)
            .map_err(|_| error(ErrorCode::InvalidDocument, "package manifest malformed"))?;
        if m.schema != "urn:mixtape:audio-check:package:1" || m.version != env!("CARGO_PKG_VERSION")
        {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "package manifest version/schema mismatch",
            ));
        }
        let mut directories = vec![crate::paths::DirectoryPins::acquire(
            exe.parent()
                .ok_or_else(|| error(ErrorCode::UnsafePath, "executable parent missing"))?,
        )?];
        let mut e = pin(exe)?;
        if e.metadata().map_err(ioerr)?.len() != m.exe_size_bytes {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "current EXE size differs from manifest",
            ));
        }
        let actual = file_hash(&mut e, Instant::now() + Duration::from_secs(10), || false)?;
        if actual != m.exe_sha256 {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "current EXE hash differs from manifest",
            ));
        }
        let tools: Tools = serde_json::from_slice(include_bytes!("../TOOLS_MANIFEST.json"))
            .map_err(|_| {
                error(
                    ErrorCode::InvalidDocument,
                    "compiled tools manifest malformed",
                )
            })?;
        if tools.schema != "urn:mixtape:audio-check:tools:1" {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "compiled tools schema mismatch",
            ));
        }
        validate_local_document_path(
            tools_dir
                .to_str()
                .ok_or_else(|| error(ErrorCode::UnsafePath, "tool directory must be Unicode"))?,
        )?;
        // The legacy dev tree is reachable through a drive junction, so a supplied
        // tool directory may be an alias. Resolve it once, then pin and execute the
        // same ordinary resolved files.
        // This is normal path resolution for authorized tools, never an ACL bypass.
        let canonical = fs::canonicalize(tools_dir).map_err(ioerr)?;
        let resolved = canonical
            .to_str()
            .and_then(|s| s.strip_prefix(r"\\?\"))
            .ok_or_else(|| {
                error(
                    ErrorCode::UnsafePath,
                    "tool directory must resolve to an ordinary local drive",
                )
            })?;
        let tools_dir = Path::new(resolved);
        ordinary(tools_dir, true)?;
        directories.push(crate::paths::DirectoryPins::acquire(tools_dir)?);
        let mut pins = vec![e];
        for (name, spec) in [
            ("ffmpeg.exe", &tools.ffmpeg),
            ("ffprobe.exe", &tools.ffprobe),
        ] {
            let p = tools_dir.join(name);
            let mut f = pin(&p).map_err(|_| {
                error(
                    ErrorCode::DependencyMissing,
                    "explicit pinned FFmpeg/ffprobe unavailable",
                )
            })?;
            if f.metadata().map_err(ioerr)?.len() != spec.size_bytes
                || file_hash(&mut f, Instant::now() + Duration::from_secs(15), || false)?
                    != spec.sha256
            {
                return Err(error(
                    ErrorCode::IntegrityFailure,
                    "media executable hash/size mismatch; no launch",
                ));
            }
            let v = run_process(
                &p,
                &["-version".into()],
                ProcessPolicy {
                    timeout: Duration::from_secs(5),
                    output_limit: 65536,
                },
                || false,
            )?;
            if v.exit_code != 0
                || String::from_utf8_lossy(&v.stdout).lines().next() != Some(spec.version.as_str())
            {
                return Err(error(
                    ErrorCode::IntegrityFailure,
                    "pinned media executable version mismatch",
                ));
            }
            pins.push(f);
        }
        Ok(Self {
            build: BuildIdentity {
                version: m.version.clone(),
                sha256: actual,
            },
            package: BuildIdentity {
                version: m.version,
                sha256: hash_bytes(&raw),
            },
            ffmpeg: tools_dir.join("ffmpeg.exe"),
            ffprobe: tools_dir.join("ffprobe.exe"),
            _pins: pins,
            _directories: directories,
        })
    }
}
pub fn make_list_request(
    bytes: &[u8],
    output: &Path,
    runtime: &Runtime,
    timeout: u64,
) -> Result<Vec<u8>, JobError> {
    if bytes.len() > 1024 * 1024 {
        return Err(error(ErrorCode::LimitExceeded, "file list exceeds 1MiB"));
    }
    let list: Vec<String> = serde_json::from_slice(bytes).map_err(|_| {
        error(
            ErrorCode::InvalidDocument,
            "file list must be a JSON array of absolute paths",
        )
    })?;
    let tick = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| error(ErrorCode::Unknown, "system clock unavailable"))?
        .as_nanos();
    let request = JobRequestV1 {
        schema: REQUEST_SCHEMA.into(),
        run_id: format!("audio-{}-{tick}", std::process::id()),
        capability_id: "audio.full-decode".into(),
        build: runtime.build.clone(),
        package: runtime.package.clone(),
        inputs: list
            .into_iter()
            .enumerate()
            .map(|(i, path)| InputSpec {
                input_id: format!("input-{i}"),
                path,
                expected_sha256: None,
                expected_size_bytes: None,
            })
            .collect(),
        output_root: output
            .to_str()
            .ok_or_else(|| error(ErrorCode::UnsafePath, "output path must be Unicode"))?
            .into(),
        options: BTreeMap::from([("timeout_seconds".into(), timeout.into())]),
        cancel_signal: Some(output.join("STOP").to_string_lossy().into_owned()),
    };
    let b = serde_json::to_vec_pretty(&request)
        .map_err(|_| error(ErrorCode::InvalidDocument, "request serialization failed"))?;
    parse_request(&b)?;
    Ok(b)
}
#[derive(Serialize)]
struct Observation {
    input_id: String,
    path: String,
    status: ItemStatus,
    observed_sha256: Option<String>,
    observed_size_bytes: Option<u64>,
    physical_file_identity: Option<String>,
    facts: Option<AudioFacts>,
    container_consistency: Vec<String>,
    structural_check: String,
    aac_structure: Option<serde_json::Value>,
    decode_integrity: String,
    flac_frame_crc: String,
    mp3_frame_integrity: String,
    mp3_frames: Option<huaidj_mp3_frames::FrameStats>,
    pcm_integrity: String,
    pcm_audio_stream_index: Option<u32>,
    pcm_facts: Option<crate::PcmFacts>,
    decoded_seconds: Option<f64>,
    decode_duration_reference: Option<serde_json::Value>,
    source_authenticity: String,
    error: Option<JobError>,
}
impl Observation {
    fn complete_decode(&mut self) {
        self.decode_integrity = "completed".into();
        if self.flac_frame_crc == "requested" {
            self.flac_frame_crc = "passed".into();
        }
    }
    fn record_failure(&mut self, e: JobError) {
        if self.pcm_integrity == "requested" {
            self.pcm_integrity = if e.code == ErrorCode::Cancelled {
                "cancelled"
            } else if e.code == ErrorCode::Timeout {
                "timeout"
            } else if e.code == ErrorCode::Unknown {
                "unsupported"
            } else if e.code == ErrorCode::LimitExceeded {
                "unknown"
            } else {
                "failed"
            }
            .into();
        }
        if self.mp3_frame_integrity == "requested" {
            self.mp3_frame_integrity = if e.code == ErrorCode::Cancelled {
                "cancelled"
            } else if e.code == ErrorCode::Timeout {
                "timeout"
            } else if e.code == ErrorCode::Unknown {
                "unsupported"
            } else {
                "not_completed"
            }
            .into();
        }
        if self.flac_frame_crc == "requested" {
            self.flac_frame_crc = "not_completed".into();
        }
        if e.code == ErrorCode::Cancelled {
            self.status = ItemStatus::Cancelled;
            if self.decode_integrity != "completed" {
                self.decode_integrity = "cancelled".into();
            }
        } else {
            self.status = ItemStatus::Failed;
            if self.decode_integrity == "in_progress" {
                self.decode_integrity = if e.code == ErrorCode::Timeout {
                    "timeout"
                } else {
                    "failed"
                }
                .into();
            }
        }
        self.error = Some(e);
    }
    fn new(i: &InputSpec) -> Self {
        Self {
            input_id: i.input_id.clone(),
            path: i.path.clone(),
            status: ItemStatus::Unknown,
            observed_sha256: None,
            observed_size_bytes: None,
            physical_file_identity: None,
            facts: None,
            container_consistency: vec![],
            structural_check: "not_checked".into(),
            aac_structure: None,
            decode_integrity: "not_checked".into(),
            flac_frame_crc: "not_checked".into(),
            mp3_frame_integrity: "not_checked".into(),
            mp3_frames: None,
            pcm_integrity: "not_checked".into(),
            pcm_audio_stream_index: None,
            pcm_facts: None,
            decoded_seconds: None,
            decode_duration_reference: None,
            source_authenticity: "unknown".into(),
            error: None,
        }
    }
}
fn media_args() -> Vec<String> {
    [
        "-v",
        "error",
        "-protocol_whitelist",
        "fd",
        "-format_whitelist",
        "wav,flac,mp3,aac,mov,aiff,ogg,asf,wv,caf,ape",
        "-fd",
        "0",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}
fn media_policy(deadline: Instant) -> Result<ProcessPolicy, JobError> {
    let timeout = deadline.saturating_duration_since(Instant::now());
    if timeout.is_zero() {
        return Err(error(
            ErrorCode::Timeout,
            "per-item budget exhausted before media launch",
        ));
    }
    Ok(ProcessPolicy {
        timeout,
        output_limit: 1024 * 1024,
    })
}
#[cfg(test)]
mod deadline_tests {
    use super::*;
    #[test]
    fn every_advertised_container_has_a_pinned_fd_demuxer() {
        let args = media_args();
        let at = args.iter().position(|s| s == "-format_whitelist").unwrap();
        let demuxers: Vec<_> = args[at + 1].split(',').collect();
        for container in crate::support::CONTAINERS {
            assert!(demuxers.contains(&if container == "m4a" { "mov" } else { container }));
        }
        assert_eq!(demuxers.len(), crate::support::CONTAINERS.len());
        assert!(args.windows(2).any(|a| a == ["-protocol_whitelist", "fd"]));
    }
    #[test]
    fn exhausted_item_budget_is_timeout_before_media_launch() {
        assert_eq!(
            media_policy(Instant::now() - Duration::from_millis(1))
                .unwrap_err()
                .code,
            ErrorCode::Timeout
        );
    }
}
fn inspect<F: FnMut() -> bool, P: FnMut(crate::JobProgress)>(
    i: &InputSpec,
    o: &mut Observation,
    r: &Runtime,
    run_id: &str,
    timeout: Duration,
    mut cancel: F,
    progress: &mut P,
) -> Result<(), JobError> {
    let deadline = Instant::now() + timeout;
    let path = Path::new(&i.path);
    let directories = crate::paths::DirectoryPins::acquire(
        path.parent()
            .ok_or_else(|| error(ErrorCode::UnsafePath, "input parent missing"))?,
    )?;
    let mut f = pin(path)?;
    let before = f.metadata().map_err(ioerr)?;
    let id = identity(&f)?;
    o.physical_file_identity = Some(id.clone());
    o.observed_size_bytes = Some(before.len());
    progress(crate::JobProgress::new(
        run_id,
        &i.input_id,
        "hashing",
        None,
    ));
    let hash = file_hash(&mut f, deadline, &mut cancel)?;
    o.observed_sha256 = Some(hash.clone());
    if i.expected_sha256.as_ref().is_some_and(|h| *h != hash)
        || i.expected_size_bytes.is_some_and(|s| s != before.len())
    {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "explicit input hash/size expectation mismatch",
        ));
    }
    o.structural_check = match riff_integrity(&mut f, before.len()) {
        Ok(s) => s.into(),
        Err(e) => {
            o.structural_check = "failed".into();
            return Err(e);
        }
    };
    let mut args = media_args();
    args.extend(["-show_entries".into(),"format=format_name,duration:stream=index,codec_type,codec_name,profile,sample_rate,channels,duration:stream_disposition=attached_pic".into(),"-of".into(),"json".into(),"-i".into(),"fd:".into()]);
    directories.validate()?;
    f.seek(SeekFrom::Start(0)).map_err(ioerr)?;
    progress(crate::JobProgress::new(
        run_id,
        &i.input_id,
        "probing",
        None,
    ));
    let probe = crate::process::run_process_file(
        &r.ffprobe,
        &args,
        media_policy(deadline)?,
        f.try_clone().map_err(ioerr)?,
        &mut cancel,
    )?;
    if probe.exit_code != 0 || !probe.stderr.is_empty() {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "probe rejected bytes or reported errors; actual facts unavailable",
        ));
    }
    let facts = probe_facts(&probe.stdout)?;
    let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("");
    o.container_consistency = facts
        .streams
        .iter()
        .map(|s| container_consistency(ext, &facts.container, &s.codec).into())
        .collect();
    o.facts = Some(facts.clone());
    if matches!(facts.container.as_str(), "aac" | "m4a") {
        progress(crate::JobProgress::new(
            run_id,
            &i.input_id,
            "aac_structure",
            None,
        ));
        match crate::aac_structure::inspect(
            &mut f,
            before.len(),
            &facts.container,
            deadline,
            &mut cancel,
        ) {
            Ok(value) => {
                o.structural_check = if facts.container == "aac" {
                    "bounded_adts_frames"
                } else {
                    "bounded_m4a_sample_extents"
                }
                .into();
                o.aac_structure = Some(value);
            }
            Err(e) => {
                o.structural_check = "failed".into();
                return Err(e);
            }
        }
    }
    let raw_mp3 = facts.container == "mp3" && facts.streams.iter().all(|s| s.codec == "mp3");
    o.mp3_frame_integrity = if raw_mp3 {
        "requested"
    } else if facts.streams.iter().any(|s| s.codec == "mp3") {
        "unsupported_container"
    } else if facts.container == "mp3" {
        "unsupported_codec"
    } else {
        "not_applicable"
    }
    .into();
    let has_flac = facts.streams.iter().any(|s| s.codec == "flac");
    o.flac_frame_crc = if has_flac {
        "requested"
    } else {
        "not_applicable"
    }
    .into();
    let mut args = vec!["-nostdin".into()];
    args.extend(media_args());
    args.extend([
        "-xerror".into(),
        "-err_detect".into(),
        "crccheck+explode".into(),
        "-i".into(),
        "fd:".into(),
        "-map".into(),
        "0:a".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ]);
    o.decode_integrity = "in_progress".into();
    progress(crate::JobProgress::new(
        run_id,
        &i.input_id,
        "decoding",
        None,
    ));
    directories.validate()?;
    f.seek(SeekFrom::Start(0)).map_err(ioerr)?;
    let decoded = crate::process::run_process_file(
        &r.ffmpeg,
        &args,
        media_policy(deadline)?,
        f.try_clone().map_err(ioerr)?,
        &mut cancel,
    )?;
    if decoded.exit_code != 0 || !decoded.stderr.is_empty() {
        o.decode_integrity = "failed".into();
        if has_flac && String::from_utf8_lossy(&decoded.stderr).contains("CRC error") {
            o.flac_frame_crc = "failed".into();
        }
        return Err(error(
            ErrorCode::IntegrityFailure,
            "full decode failed or reported decoder errors",
        ));
    }
    let decoder_progress = String::from_utf8_lossy(&decoded.stdout);
    if !decoder_progress.lines().any(|l| l == "progress=end") {
        o.decode_integrity = "failed".into();
        return Err(error(
            ErrorCode::IntegrityFailure,
            "full decode did not produce completion marker",
        ));
    }
    o.decoded_seconds = decoder_progress
        .lines()
        .filter_map(|l| {
            l.strip_prefix("out_time_us=")
                .and_then(|n| n.parse::<u64>().ok())
        })
        .max()
        .map(|n| n as f64 / 1_000_000.0);
    if o.decoded_seconds.is_none_or(|n| n <= 0.0) {
        o.decode_integrity = "failed".into();
        return Err(error(
            ErrorCode::IntegrityFailure,
            "no decoded audio duration observed",
        ));
    }
    // Raw ADTS and raw MP3 probe durations are estimates, not declared timelines.
    // ADTS is compared with the validated single-block LC frame count; MP3 waits for
    // the complete frame clock below, because a Xing/Info/VBRI header is the only real
    // MP3 timeline and a header-less VBR file must never be called truncated.
    let expected_seconds = crate::facts::expected_decode_duration(&facts, o.aac_structure.as_ref());
    o.decode_duration_reference = Some(serde_json::json!({"expected_seconds":expected_seconds,"basis":if facts.container=="aac"{"validated_adts_lc_single_block_frame_count"}else if raw_mp3{"mp3_frame_clock_pending_complete_scan"}else{"probe_container_duration"},"probe_duration_seconds":facts.declared_seconds,"source_original_duration":"unknown"}));
    if facts.container == "aac" && expected_seconds.is_none() {
        return Err(error(ErrorCode::IntegrityFailure, "ADTS duration anchor unavailable"));
    }
    if !raw_mp3
        && let (Some(declared), Some(actual)) = (expected_seconds, o.decoded_seconds)
        && crate::facts::shorter_than_declared(actual, declared)
    {
        o.decode_integrity = "truncated".into();
        return Err(error(
            ErrorCode::IntegrityFailure,
            "decoded audio shorter than declared duration",
        ));
    }
    o.complete_decode();
    progress(crate::JobProgress::new(
        run_id,
        &i.input_id,
        "decode_completed",
        None,
    ));
    if raw_mp3 {
        progress(crate::JobProgress::new(
            run_id,
            &i.input_id,
            "mp3_frames",
            None,
        ));
        f.seek(SeekFrom::Start(0)).map_err(ioerr)?;
        let stats = crate::mp3::scan(
            &mut f,
            before.len(),
            huaidj_mp3_frames::ScanPolicy::default(),
            deadline,
            &mut cancel,
        )?;
        let failed = stats.frame_integrity == "failed";
        let complete = stats.full_frame_scan;
        // A Xing/Info/VBRI header is the only real MP3 timeline; without one the probe
        // duration is a bitrate estimate that only describes the first frame's bitrate.
        let header_timeline = stats.vbr_header_kind.clone();
        let frame_clock = stats.estimated_duration_seconds;
        let frame_clock_scope = stats.duration_scope.clone();
        o.mp3_frame_integrity = if failed {
            "failed"
        } else if complete {
            "completed"
        } else {
            "unknown"
        }
        .into();
        o.mp3_frames = Some(stats);
        if failed {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "shared MP3 audit found truncated frames, gaps or unparsed tail; decoder completion alone does not prove frame boundaries",
            ));
        }
        if !complete {
            return Err(error(
                ErrorCode::LimitExceeded,
                "shared MP3 audit reached its inspection limit; full frame integrity remains unknown",
            ));
        }
        // The completed frame scan gives the MP3 duration reference: a declared frame
        // count (header) compared with the counted frames, or the frame clock itself
        // when the file has no header. A bitrate estimate never declares truncation.
        let (declared, basis) = crate::facts::mp3_decode_duration_reference(
            facts.declared_seconds,
            frame_clock,
            header_timeline.is_some(),
        );
        let actual = o.decoded_seconds;
        let truncated = actual.is_some_and(|a| crate::facts::shorter_than_declared(a, declared));
        o.decode_duration_reference = Some(serde_json::json!({
            "expected_seconds": declared,
            "basis": basis,
            "probe_duration_seconds": facts.declared_seconds,
            "source_original_duration": "unknown",
            "probe_duration_role": if header_timeline.is_some() { "frame_count_timeline" } else { "bitrate_estimate_reference_only" },
            "frame_clock_seconds": frame_clock,
            "frame_clock_scope": frame_clock_scope,
            "mp3_header_timeline": header_timeline,
            "decoded_seconds": actual,
            "truncation_check": if header_timeline.is_some() { "declared_frame_count_timeline_vs_decode" } else { "complete_frame_clock_vs_decode" },
            "verdict": if truncated { "truncated" } else { "completed" },
        }));
        if truncated {
            o.decode_integrity = "truncated".into();
            return Err(error(
                ErrorCode::IntegrityFailure,
                "decoded audio shorter than the declared MP3 frame timeline",
            ));
        }
    }
    o.pcm_integrity = "requested".into();
    let first = facts
        .streams
        .first()
        .ok_or_else(|| error(ErrorCode::Unknown, "PCM first-stream facts unavailable"))?;
    let rate = first
        .sample_rate_hz
        .ok_or_else(|| error(ErrorCode::Unknown, "PCM source sample rate unavailable"))?;
    let channels = first
        .channels
        .ok_or_else(|| error(ErrorCode::Unknown, "PCM source channel count unavailable"))?;
    if !(1..=384000).contains(&rate) || !(1..=8).contains(&channels) {
        return Err(error(
            ErrorCode::Unknown,
            "PCM source parameters exceed checked stream policy",
        ));
    }
    o.pcm_audio_stream_index = Some(first.index);
    let mut stats = crate::PcmAccumulator::new(rate, channels, crate::ORIGINAL_SAMPLE_LIMIT)?;
    let mut pcm_args = vec!["-nostdin".into()];
    pcm_args.extend(media_args());
    pcm_args.extend(
        [
            "-xerror",
            "-err_detect",
            "crccheck+explode",
            "-i",
            "fd:",
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-c:a",
            "pcm_f64le",
            "-f",
            "f64le",
            "-protocol_whitelist",
            "pipe",
            "pipe:1",
        ]
        .into_iter()
        .map(String::from),
    );
    directories.validate()?;
    f.seek(SeekFrom::Start(0)).map_err(ioerr)?;
    let mut announced_pcm = false;
    let mut first_frame_bytes = 0_usize;
    let pcm = crate::run_process_file_stream(
        &r.ffmpeg,
        &pcm_args,
        media_policy(deadline)?,
        f.try_clone().map_err(ioerr)?,
        |pid, b| {
            stats.push(b)?;
            if !announced_pcm {
                first_frame_bytes += b.len();
                if first_frame_bytes >= channels as usize * 8 {
                    announced_pcm = true;
                    progress(crate::JobProgress::new(
                        run_id,
                        &i.input_id,
                        "pcm_streaming",
                        Some(pid),
                    ));
                }
            }
            Ok(())
        },
        &mut cancel,
    )?;
    if pcm.exit_code != 0 || !pcm.stderr.is_empty() {
        o.pcm_integrity = "failed".into();
        return Err(error(
            ErrorCode::IntegrityFailure,
            "PCM stream decode failed or reported decoder errors",
        ));
    }
    o.pcm_facts = Some(stats.finish()?);
    o.pcm_integrity = "completed".into();
    directories.validate()?;
    let after = f.metadata().map_err(ioerr)?;
    if before.len() != after.len()
        || before.last_write_time() != after.last_write_time()
        || id != identity(&f)?
        || id != identity(&pin(path)?)?
    {
        return Err(error(
            ErrorCode::Conflict,
            "source identity or metadata changed during observation",
        ));
    }
    Ok(())
}
#[derive(Serialize)]
struct Report<'a> {
    schema: &'static str,
    run_id: &'a str,
    request_sha256: &'a str,
    build: &'a BuildIdentity,
    package: &'a BuildIdentity,
    status: JobStatus,
    supported_containers: [&'static str; 11],
    tools_manifest_sha256: String,
    decoded_stream_policy: &'static str,
    decode_scope: &'static str,
    decoder_error_detection: &'static str,
    flac_checksum_scope: &'static str,
    mp3_frame_integrity: &'static str,
    media_input_scope: &'static str,
    output_outer_ancestor_boundary: Option<String>,
    pcm_quality_statistics: &'static str,
    spectrum: &'static str,
    items: &'a [Observation],
}
fn escaped(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn readable_state(state: &str) -> &str {
    match state {
        "completed" => "已完成",
        "passed" => "校验通过",
        "failed" => "检查失败",
        "truncated" => "发现截断",
        "cancelled" => "已取消",
        "timeout" => "检查超时",
        "not_checked" => "未检查",
        "not_completed" => "未完成",
        "not_applicable" => "不适用",
        "unknown" => "未知（检查未完成或范围有限）",
        "unsupported" | "unsupported_container" | "unsupported_codec" => "暂未支持，结果未知",
        "requested" | "in_progress" => "未完成",
        _ => state,
    }
}
fn readable_error(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::Cancelled => "检查已取消",
        ErrorCode::Timeout => "检查超时，结果未完成",
        ErrorCode::LimitExceeded => "达到检查上限，结果未知",
        ErrorCode::IntegrityFailure => "完整性检查失败",
        ErrorCode::Unknown => "检查尚未支持或事实不足，结果未知",
        _ => "检查未完成，可展开查看详情",
    }
}
fn html(items: &[Observation], req: &JobRequestV1) -> Vec<u8> {
    let completed = items
        .iter()
        .filter(|i| i.status == ItemStatus::Success)
        .count();
    let cancelled = items
        .iter()
        .filter(|i| i.status == ItemStatus::Cancelled)
        .count();
    let failed = items
        .iter()
        .filter(|i| i.status == ItemStatus::Failed)
        .count();
    let mut s = format!(
        r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>AudioCheck</title><style>body{{font:16px system-ui;line-height:1.6;margin:24px;color:#20242b}}table{{border-collapse:collapse;width:100%}}th,td{{border:1px solid #d8dee6;padding:10px;vertical-align:top;text-align:left}}th{{background:#eef2f6}}td[data-state="failed"]{{background:#fff0ee}}td[data-state="cancelled"]{{background:#fff8e5}}details{{margin-top:6px}}code{{overflow-wrap:anywhere}}</style><body><h1>音频检查</h1><p>任务：{}</p><p>检查通过 {} 项；检查失败 {} 项；取消 {} 项。</p><p>完整解码、FLAC 帧 CRC 和 MP3 帧边界分别报告。STREAMINFO MD5：未检查。PCM 统计来自首音频流，保留采样率、声道及浮点过载；未测真峰值、LUFS 或频谱。来源与真假无损：未知。</p><table><thead><tr><th>文件</th><th>本次结果</th><th>实际容器 / 编码</th><th>扩展名与编码</th><th>完整解码</th><th>FLAC 帧 CRC</th><th>MP3 帧边界</th><th>PCM 样本峰值 / RMS / 满幅阈值样本</th><th>原始音源</th><th>原因</th></tr></thead><tbody>"#,
        escaped(&req.run_id),
        completed,
        failed,
        cancelled
    );
    for o in items {
        let (status, label) = match o.status {
            ItemStatus::Success => ("success", "检查通过"),
            ItemStatus::Failed => ("failed", "检查失败"),
            ItemStatus::Cancelled => ("cancelled", "已取消"),
            ItemStatus::Unknown => ("unknown", "未知"),
        };
        let facts = o
            .facts
            .as_ref()
            .map(|f| {
                format!(
                    "{} / {}",
                    f.container,
                    f.streams
                        .iter()
                        .map(|s| s.codec.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
            .unwrap_or_else(|| "未知".into());
        let consistency = o
            .container_consistency
            .iter()
            .map(|v| match v.as_str() {
                "extension_mismatch" => "扩展名与实际容器不符",
                "lossy_codec_in_lossless_container" => "容器中实际是有损编码",
                "lossy_codec_in_native_container" => "有损编码与实际容器一致",
                "consistent" => "一致",
                "unchecked" => "未检查",
                "unknown" => "未知",
                _ => v,
            })
            .collect::<Vec<_>>()
            .join("；");
        let frames = o
            .mp3_frames
            .as_ref()
            .map(|f| {
                format!(
                    "{}（{} 个完整帧）",
                    readable_state(&o.mp3_frame_integrity),
                    f.frame_count
                )
            })
            .unwrap_or_else(|| readable_state(&o.mp3_frame_integrity).into());
        let pcm = o.pcm_facts.as_ref().map(|p| {
            let db = |v: Option<f64>| v.map(|n|format!("{n:.3} dBFS")).unwrap_or_else(||if p.silent {"静音".into()}else{"精度未知".into()});
            format!("{}；样本峰值：{}；RMS：{}；满幅阈值计数：{}；{} Hz，{} 声道，{} 个交错样本（{} 个声道帧）",readable_state(&o.pcm_integrity),db(p.peak_dbfs),db(p.rms_dbfs),p.clipped_samples,p.sample_rate_hz,p.channels,p.samples,p.sample_frames)
        }).unwrap_or_else(||readable_state(&o.pcm_integrity).into());
        let reason = o
            .error
            .as_ref()
            .map(|e| {
                format!(
                    "{}<details><summary>技术详情</summary><code>{}</code></details>",
                    readable_error(e.code),
                    escaped(&e.detail)
                )
            })
            .unwrap_or_default();
        s.push_str(&format!(r#"<tr><td>{}</td><td data-state="{}">{}</td><td>{}</td><td>{}</td><td data-state="{}">{}</td><td data-state="{}">{}</td><td data-state="{}">{}</td><td data-state="{}">{}</td><td>未知</td><td>{}</td></tr>"#,escaped(&o.path),status,label,escaped(&facts),escaped(&consistency),escaped(&o.decode_integrity),escaped(readable_state(&o.decode_integrity)),escaped(&o.flac_frame_crc),escaped(readable_state(&o.flac_frame_crc)),escaped(&o.mp3_frame_integrity),escaped(&frames),escaped(&o.pcm_integrity),escaped(&pcm),reason));
    }
    s.push_str("</tbody></table><p>检查通过只表示本次已执行的检查通过；未检查、未完成、超时和暂未支持的部分继续保留。RMS 是样本均方根幅度，不能单独评定听感好坏。满幅阈值计数表示 abs(sample)≥1，不等同于已证明波形平顶或不可逆削波；样本峰值也不是重建后的真峰值。</p><p>MP3 帧遍历有上限；WAVE 内封装 MP3 的帧检查尚未支持。MPEG 音频载荷与 CRC 尚未验证。完整性与统计不能证明原始母带、真假无损或 AI 加工。</p></body></html>");
    s.into_bytes()
}

fn write_new(guard: &crate::paths::DirectoryPins, name: &str, b: &[u8]) -> Result<File, JobError> {
    let mut f = guard.create_file(name)?;
    f.write_all(b).map_err(ioerr)?;
    f.sync_all().map_err(ioerr)?;
    Ok(f)
}
pub fn run_job<F: FnMut() -> bool>(
    raw: &[u8],
    runtime: &Runtime,
    external_cancel: F,
) -> Result<JobResultV1, JobError> {
    run_job_with_progress(raw, runtime, external_cancel, |_| {})
}
pub fn run_job_with_progress<F: FnMut() -> bool, P: FnMut(crate::JobProgress)>(
    raw: &[u8],
    runtime: &Runtime,
    mut external_cancel: F,
    mut progress: P,
) -> Result<JobResultV1, JobError> {
    let validated: ValidatedRequest = parse_request(raw)?;
    let req = validated.request();
    if req.capability_id != "audio.full-decode"
        || req.build != runtime.build
        || req.package != runtime.package
    {
        return Err(error(
            ErrorCode::StaleResult,
            "request capability/build/package does not match this executable and manifest",
        ));
    }
    if req.options.keys().any(|k| k != "timeout_seconds") {
        return Err(error(
            ErrorCode::InvalidRequest,
            "unsupported AudioCheck option",
        ));
    }
    let seconds = match req.options.get("timeout_seconds") {
        None => 900,
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=900).contains(n))
            .ok_or_else(|| {
                error(
                    ErrorCode::InvalidRequest,
                    "timeout_seconds must be an integer from 1 to 900",
                )
            })?,
    };
    let root = Path::new(&req.output_root);
    ordinary(root, false)?;
    let stop = root.join("STOP");
    if req.cancel_signal.as_deref() != stop.to_str() {
        return Err(error(
            ErrorCode::InvalidRequest,
            "cancel_signal must be exact output-root/STOP",
        ));
    }
    let root_key = req.output_root.replace('/', "\\").to_lowercase() + "\\";
    if req.inputs.iter().any(|i| {
        i.path
            .replace('/', "\\")
            .to_lowercase()
            .starts_with(&root_key)
    }) {
        return Err(error(
            ErrorCode::UnsafePath,
            "source inputs cannot be inside the new run directory",
        ));
    }
    let mut directory_guard = crate::paths::DirectoryPins::acquire(
        root.parent()
            .ok_or_else(|| error(ErrorCode::UnsafePath, "output parent missing"))?,
    )?;
    directory_guard.create_child(root)?;
    directory_guard.validate()?;
    let mut held_artifacts = vec![write_new(&directory_guard, "job_request.json", raw)?];
    let mut observations = Vec::new();
    let mut cancelled = false;
    for i in &req.inputs {
        let mut o = Observation::new(i);
        let result = if cancelled || external_cancel() || stop.exists() {
            Err(error(ErrorCode::Cancelled, "cancelled before input"))
        } else {
            inspect(
                i,
                &mut o,
                runtime,
                &req.run_id,
                Duration::from_secs(seconds),
                || external_cancel() || stop.exists(),
                &mut progress,
            )
        };
        match result {
            Ok(()) => o.status = ItemStatus::Success,
            Err(e) => {
                if e.code == ErrorCode::Cancelled {
                    cancelled = true;
                }
                o.record_failure(e);
            }
        }
        observations.push(o);
    }
    let success = observations
        .iter()
        .filter(|o| o.status == ItemStatus::Success)
        .count();
    let status = if cancelled {
        JobStatus::Cancelled
    } else if success == observations.len() {
        JobStatus::Completed
    } else if success > 0 {
        JobStatus::Partial
    } else {
        JobStatus::Failed
    };
    let report = Report {
        schema: "urn:mixtape:audio-check:report:1",
        run_id: &req.run_id,
        request_sha256: validated.request_sha256(),
        build: &req.build,
        package: &req.package,
        status,
        supported_containers: crate::support::CONTAINERS,
        tools_manifest_sha256: hash_bytes(include_bytes!("../TOOLS_MANIFEST.json")),
        decoded_stream_policy: "all_audio_streams",
        decode_scope: "supplied_bytes_decoder_completion_not_original_duration_or_frame_audit",
        decoder_error_detection: "crccheck+explode",
        flac_checksum_scope: "pinned_ffmpeg_native_flac_frame_crc;streaminfo_md5_not_checked",
        mp3_frame_integrity: "shared_bounded_native_mp3_frame_boundaries;mpeg_payload_crc_not_checked;wave_wrapped_not_supported",
        media_input_scope: "same_pinned_seekable_file_descriptor_no_source_path_reopen",
        output_outer_ancestor_boundary: directory_guard
            .outer_boundary
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
        pcm_quality_statistics: "first_audio_stream_sample_domain_peak_rms_threshold_count;not_true_peak_lufs_spectrum_or_source_authenticity",
        spectrum: "not_checked",
        items: &observations,
    };
    let json = serde_json::to_vec_pretty(&report)
        .map_err(|_| error(ErrorCode::InvalidDocument, "report serialization failed"))?;
    let html = html(&observations, req);
    let mut artifacts = Vec::new();
    for (name, b) in [("report.json", json), ("report.html", html)] {
        directory_guard.validate()?;
        held_artifacts.push(write_new(&directory_guard, name, &b)?);
        artifacts.push(ArtifactDescriptor {
            relative_path: name.into(),
            sha256: hash_bytes(&b),
            size_bytes: b.len() as u64,
            source_input_ids: req.inputs.iter().map(|i| i.input_id.clone()).collect(),
        });
    }
    let result = JobResultV1 {
        schema: RESULT_SCHEMA.into(),
        run_id: req.run_id.clone(),
        capability_id: req.capability_id.clone(),
        request_sha256: validated.request_sha256().into(),
        build: req.build.clone(),
        package: req.package.clone(),
        output_root: req.output_root.clone(),
        status,
        items: observations
            .iter()
            .map(|o| ItemResult {
                input_id: o.input_id.clone(),
                status: o.status,
                observed_sha256: o.observed_sha256.clone(),
                observed_size_bytes: o.observed_size_bytes,
                error: o.error.clone(),
            })
            .collect(),
        artifacts,
        errors: vec![],
    };
    let b = serde_json::to_vec_pretty(&result)
        .map_err(|_| error(ErrorCode::InvalidDocument, "result serialization failed"))?;
    parse_result_contract(&b, &validated)?;
    directory_guard.validate()?;
    held_artifacts.push(write_new(&directory_guard, "job_result.json", &b)?);
    Ok(result)
}

#[cfg(test)]
mod independent_fact_tests {
    use super::*;
    fn flac_observation() -> Observation {
        let mut o = Observation::new(&InputSpec {
            input_id: "owned-flac".into(),
            path: r"C:\owned-fixture\audio.flac".into(),
            expected_sha256: None,
            expected_size_bytes: None,
        });
        o.flac_frame_crc = "requested".into();
        o.decode_integrity = "in_progress".into();
        o
    }
    #[test]
    fn completed_flac_crc_survives_later_pcm_failure() {
        for (code, pcm, status) in [
            (ErrorCode::Cancelled, "cancelled", ItemStatus::Cancelled),
            (ErrorCode::Timeout, "timeout", ItemStatus::Failed),
            (ErrorCode::IntegrityFailure, "failed", ItemStatus::Failed),
        ] {
            let mut o = flac_observation();
            o.complete_decode();
            o.pcm_integrity = "requested".into();
            o.record_failure(error(code, "failure during later PCM stage"));
            assert_eq!(o.decode_integrity, "completed");
            assert_eq!(o.flac_frame_crc, "passed", "{code:?}");
            assert_eq!(o.pcm_integrity, pcm);
            assert_eq!(o.status, status);
            assert!(o.pcm_facts.is_none());
            assert_eq!(o.error.as_ref().unwrap().code, code);
        }
    }
    #[test]
    fn unfinished_decode_never_claims_crc_passed() {
        let mut o = flac_observation();
        o.record_failure(error(ErrorCode::Cancelled, "decode not completed"));
        assert_eq!(o.flac_frame_crc, "not_completed");
        assert_eq!(o.decode_integrity, "cancelled");
        assert_eq!(o.status, ItemStatus::Cancelled);
        assert!(o.pcm_facts.is_none());
    }
}
