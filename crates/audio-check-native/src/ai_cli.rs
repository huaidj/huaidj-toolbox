//! Native local-agent interface. Legacy job dispatch remains in main.rs.
use crate::{ORIGINAL_SAMPLE_LIMIT, PcmAccumulator, hash_bytes, riff_integrity};
use huaidj_job_core::{ErrorCode, JobError};
use serde_json::{Value, json};
use std::os::windows::{
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{Cursor, Read, Write},
    path::{Component, Path, PathBuf},
};
const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 16;
const HELP: &str = "HuaiDJAudioCheck local AI pilot\n--help [--json]\n--version [--json]\n--capabilities [--json]\n--inspect-pcm ABS_WAV... --json [--cancel-marker ABS_MARKER]\nRead-only PCM16 RIFF-WAV; no report/media writes, no prompts.\n--scan-audio ABS_FILES_JSON ABS_NEW_RUN --tools-dir ABS_DIR --manifest ABS_MANIFEST --json [--cancel-marker ABS_FILE] [--timeout-seconds 1..900]\nFull scan reuses native engine and writes JSON/HTML under the new run directory.\nLegacy --scan-list/--run-job/--check-install syntax remains unchanged; legacy manifests/tools are required.\n";
#[derive(Debug)]
struct Failure {
    code: &'static str,
    message: String,
    exit: i32,
}
type Result<T> = std::result::Result<T, Failure>;
fn fail(code: &'static str, message: impl Into<String>, exit: i32) -> Failure {
    Failure {
        code,
        message: message.into(),
        exit,
    }
}
fn invalid(message: impl Into<String>) -> Failure {
    fail("INVALID_ARGUMENT", message, 2)
}
fn validation_error(e: JobError) -> Failure {
    let code = match e.code {
        ErrorCode::LimitExceeded => "LIMIT_EXCEEDED",
        ErrorCode::Io => "IO_ERROR",
        _ => "INVALID_MEDIA",
    };
    fail(code, e.detail, 3)
}
fn envelope(operation: &str, result: Result<Value>) -> (Value, i32) {
    let (ok, result, error, exit) = match result {
        Ok(v) => (true, v, Value::Null, 0),
        Err(e) => (
            false,
            Value::Null,
            json!({"code":e.code,"message":e.message,"retryable":false}),
            e.exit,
        ),
    };
    (
        json!({"schema_version":1,"tool":"HuaiDJAudioCheck","tool_version":env!("CARGO_PKG_VERSION"),"operation":operation,"ok":ok,"result":result,"error":error}),
        exit,
    )
}
fn capabilities() -> Value {
    json!({"operations":["help","version","capabilities","inspect_pcm","scan_audio"],"inspect_pcm":{"formats":["RIFF_WAVE_PCM16"],"channels_max":8,"sample_rate_hz_max":384000,"max_files":MAX_FILES,"max_file_bytes":MAX_FILE,"riff_chunk_count_max":8191,"duration_seconds_max":86400,"absolute_local_paths":true,"writes_media":false,"writes_reports":false,"interactive":false,"cancellation":"explicit_marker_exists_checked_between_blocks","resume":false,"rollback":false,"statistics":"sample_peak_rms_threshold_count_not_lufs_true_peak_or_authenticity"},"scan_audio":{"command":"--scan-audio","input":"absolute JSON list of explicit files","formats":crate::support::CONTAINERS,"format_constraints":crate::support::format_constraints(),"output":"new run directory only","writes_media":false,"writes_reports":true,"result_schema":"urn:mixtape:job-result:1","fatal_schema":"JobError code/detail","requires_exact_exe_manifest_and_verified_tools":true,"exit_codes":{"0":"completed","2":"invalid_argument","3":"fatal_or_all_failed","4":"partial","5":"cancelled"},"source_authenticity":"unknown","cancellation":"caller marker or run-directory STOP"},"legacy":{"arguments_preserved":["--scan-list","--run-job","--check-install"],"requires_exact_exe_manifest_and_verified_tools":true,"runtime_tools_packaged_with_pilot":false,"legacy_runtime_validation":"current_candidate_scan_list_fixture_compared;frozen_old_exe_and_other_modes_not_revalidated"},"exit_codes":{"0":"success","2":"invalid_argument","3":"io_format_path_or_limit","5":"cancelled"}})
}
/// Some(code) consumes the new interface; None preserves original legacy dispatch.
pub fn run(args: Vec<OsString>) -> Option<i32> {
    let first = args.first().and_then(|s| s.to_str());
    if matches!(first, Some("--scan-list" | "--run-job" | "--check-install")) {
        return None;
    }
    if !matches!(
        first,
        Some("--help" | "-h" | "--version" | "-V" | "--capabilities" | "--inspect-pcm")
    ) && !args.iter().any(|a| a == "--json")
    {
        return None;
    }
    let strings: Result<Vec<String>> = args
        .iter()
        .map(|a| {
            a.to_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid("arguments must be valid Unicode"))
        })
        .collect();
    let operation = match first {
        Some("--help" | "-h") => "help",
        Some("--version" | "-V") => "version",
        Some("--capabilities") => "capabilities",
        Some("--inspect-pcm") => "inspect_pcm",
        _ => "unknown",
    };
    let outcome = strings.and_then(|args| {
        if operation != "inspect_pcm" {
            if operation == "unknown" || !(args.len()==1 || (args.len()==2 && args[1]=="--json")) { return Err(invalid("unknown command or invalid discovery arguments")); }
            return Ok(match operation { "help" => json!({"usage":HELP}), "version" => json!({"version":env!("CARGO_PKG_VERSION")}), _ => capabilities() });
        }
        let mut paths=Vec::new(); let mut marker=None; let mut machine=false; let mut i=1;
        while i<args.len() {
            match args[i].as_str() {
                "--json" if !machine => machine=true,
                "--cancel-marker" if marker.is_none() => {i+=1;let value=args.get(i).filter(|v|!v.starts_with("--")).ok_or_else(||invalid("cancel marker value missing"))?;marker=Some(ordinary(Path::new(value))?);},
                value if value.starts_with("--") => return Err(invalid("unknown or duplicate option")),
                value => paths.push(ordinary(Path::new(value))?),
            }
            i+=1;
        }
        if !machine || paths.is_empty() || paths.len()>MAX_FILES { return Err(invalid("inspect requires --json and 1..16 absolute files")); }
        check_cancel(marker.as_deref())?;
        let mut files=Vec::new();
        for path in paths {check_cancel(marker.as_deref())?;files.push(inspect(&path,marker.as_deref())?);}
        Ok(json!({"files":files,"media_modified":false,"reports_written":false,"source_authenticity":"unknown"}))
    });
    if args.len() == 1 && outcome.is_ok() && matches!(operation, "help" | "version") {
        let text = if operation == "help" {
            HELP.to_owned()
        } else {
            format!("HuaiDJAudioCheck {}\n", env!("CARGO_PKG_VERSION"))
        };
        return Some(
            if std::io::stdout().lock().write_all(text.as_bytes()).is_ok() {
                0
            } else {
                3
            },
        );
    }
    let (value, code) = envelope(operation, outcome);
    let mut bytes = serde_json::to_vec(&value).expect("finite JSON envelope");
    bytes.push(b'\n');
    Some(if std::io::stdout().lock().write_all(&bytes).is_ok() {
        code
    } else {
        3
    })
}
fn ordinary(path: &Path) -> Result<PathBuf> {
    let s = path
        .to_str()
        .ok_or_else(|| invalid("path must be valid Unicode"))?;
    let bytes = s.as_bytes();
    if !path.is_absolute()
        || bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
    {
        return Err(fail(
            "UNSAFE_PATH",
            "ordinary absolute local drive path required",
            3,
        ));
    }
    if s.encode_utf16().count() > 32760 {
        return Err(fail("LIMIT_EXCEEDED", "path too long", 3));
    }
    for part in s[3..].split(['\\', '/']) {
        let base = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        let device = matches!(
            base.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|p| {
            base.strip_prefix(p).is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
        if part.is_empty()
            || matches!(part, "." | "..")
            || part.ends_with(['.', ' '])
            || device
            || part.chars().any(|c| c < ' ' || "<>:\"|?*".contains(c))
        {
            return Err(fail("UNSAFE_PATH", "unsafe path component", 3));
        }
    }
    if path
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Err(fail("UNSAFE_PATH", "traversal path rejected", 3));
    }
    Ok(path.to_path_buf())
}
fn check_cancel(marker: Option<&Path>) -> Result<()> {
    if let Some(path) = marker {
        match fs::symlink_metadata(path) {
            Ok(m) if !m.is_file() || m.file_attributes() & 0x400 != 0 => {
                return Err(fail(
                    "UNSAFE_PATH",
                    "cancel marker must be an ordinary file",
                    3,
                ));
            }
            Ok(_) => {
                return Err(fail(
                    "CANCELLED",
                    "cancel marker exists; no complete result",
                    5,
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err(fail("IO_ERROR", "cancel marker metadata unavailable", 3)),
        }
    }
    Ok(())
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFinalPathNameByHandleW(
        handle: *mut std::ffi::c_void,
        name: *mut u16,
        length: u32,
        flags: u32,
    ) -> u32;
    fn CompareStringOrdinal(
        a: *const u16,
        an: i32,
        b: *const u16,
        bn: i32,
        ignore_case: i32,
    ) -> i32;
}
fn verify_open_path(file: &std::fs::File, path: &Path) -> Result<()> {
    let mut resolved = vec![0u16; 32768];
    let n = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            resolved.as_mut_ptr(),
            resolved.len() as u32,
            0,
        )
    };
    if n == 0 || n as usize >= resolved.len() {
        return Err(fail("IO_ERROR", "cannot verify opened file path", 3));
    }
    let actual = String::from_utf16(&resolved[..n as usize])
        .map_err(|_| fail("UNSAFE_PATH", "opened path is not Unicode", 3))?;
    let actual = actual
        .strip_prefix("\\\\?\\")
        .ok_or_else(|| fail("UNSAFE_PATH", "opened path namespace unsupported", 3))?;
    let expected = path
        .as_os_str()
        .to_str()
        .expect("validated path")
        .replace('/', "\\");
    let a: Vec<u16> = actual.encode_utf16().collect();
    let b: Vec<u16> = expected.encode_utf16().collect();
    if unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) }
        != 2
    {
        return Err(fail(
            "UNSAFE_PATH",
            "resolved input differs; links/aliases are not followed",
            3,
        ));
    }
    Ok(())
}
fn inspect(path: &Path, marker: Option<&Path>) -> Result<Value> {
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x00200000)
        .open(path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                fail("INPUT_NOT_FOUND", "input does not exist", 3)
            } else {
                fail(
                    "IO_ERROR",
                    format!("cannot open input (OS {:?})", e.raw_os_error()),
                    3,
                )
            }
        })?;
    let m = file
        .metadata()
        .map_err(|_| fail("IO_ERROR", "input metadata unavailable", 3))?;
    if !m.is_file() || m.file_attributes() & 0x400 != 0 {
        return Err(fail("UNSAFE_PATH", "input must be an ordinary file", 3));
    }
    if m.len() > MAX_FILE {
        return Err(fail("LIMIT_EXCEEDED", "input exceeds 64MiB", 3));
    }
    verify_open_path(&file, path)?;
    let mut bytes = Vec::new();
    let mut block = [0u8; 65536];
    loop {
        check_cancel(marker)?;
        let n = file
            .read(&mut block)
            .map_err(|_| fail("IO_ERROR", "input read failed", 3))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&block[..n]);
        if bytes.len() as u64 > MAX_FILE {
            return Err(fail("LIMIT_EXCEEDED", "input exceeds 64MiB", 3));
        }
    }
    if bytes.len() as u64 != m.len() {
        return Err(fail("INVALID_MEDIA", "input changed during read", 3));
    }
    let validity =
        riff_integrity(&mut Cursor::new(&bytes), bytes.len() as u64).map_err(validation_error)?;
    if validity != "bounded_riff_lengths" {
        return Err(fail(
            "UNSUPPORTED_FORMAT",
            "pilot supports PCM16 RIFF-WAV only",
            3,
        ));
    }
    let end = 8 + u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    if end != bytes.len() {
        return Err(fail(
            "INVALID_MEDIA",
            "trailing bytes outside RIFF boundary",
            3,
        ));
    }
    let mut pos = 12;
    let mut fmt = None;
    let mut data = None;
    while pos < end {
        let n = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let chunk = &bytes[pos + 8..pos + 8 + n];
        match &bytes[pos..pos + 4] {
            b"fmt " if fmt.replace(chunk).is_some() => {
                return Err(fail("INVALID_MEDIA", "multiple fmt chunks", 3));
            }
            b"data" if data.replace(chunk).is_some() => {
                return Err(fail("INVALID_MEDIA", "multiple data chunks", 3));
            }
            _ => (),
        };
        pos += 8 + n + (n % 2);
    }
    let fmt = fmt.ok_or_else(|| fail("INVALID_MEDIA", "fmt chunk missing", 3))?;
    let data = data.ok_or_else(|| fail("INVALID_MEDIA", "data chunk missing", 3))?;
    if fmt.len() < 16 {
        return Err(fail("INVALID_MEDIA", "short fmt chunk", 3));
    }
    let u16at = |i| u16::from_le_bytes(fmt[i..i + 2].try_into().unwrap());
    let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
    let channels = u32::from(u16at(2));
    if u16at(0) != 1 || u16at(14) != 16 {
        return Err(fail(
            "UNSUPPORTED_FORMAT",
            "only integer PCM16 is supported by pilot",
            3,
        ));
    }
    if !(1..=8).contains(&channels) || !(1..=384000).contains(&rate) {
        return Err(fail(
            "UNSUPPORTED_FORMAT",
            "sample parameters outside pilot limits",
            3,
        ));
    }
    let alignment = channels * 2;
    let byte_rate = u32::from_le_bytes(fmt[8..12].try_into().unwrap());
    if u32::from(u16at(12)) != alignment
        || byte_rate != rate * alignment
        || data.is_empty()
        || data.len() % alignment as usize != 0
    {
        return Err(fail(
            "INVALID_MEDIA",
            "invalid PCM alignment/rate/data frames",
            3,
        ));
    }
    let mut pcm =
        PcmAccumulator::new(rate, channels, ORIGINAL_SAMPLE_LIMIT).map_err(validation_error)?;
    for chunk in data.chunks(8192) {
        check_cancel(marker)?;
        let floats: Vec<u8> = chunk
            .chunks_exact(2)
            .flat_map(|s| (f64::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0).to_le_bytes())
            .collect();
        pcm.push(&floats).map_err(validation_error)?;
    }
    check_cancel(marker)?;
    let facts = pcm.finish().map_err(validation_error)?;
    Ok(
        json!({"path":path,"size_bytes":bytes.len(),"sha256":hash_bytes(&bytes),"riff_integrity":validity,"pcm":facts,"source_authenticity":"unknown"}),
    )
}
