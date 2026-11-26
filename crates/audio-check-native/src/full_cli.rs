//! Full scan bridge to the existing native engine and job contract.
use crate::{Runtime, make_list_request, read_bounded, run_job};
use huaidj_job_core::{ErrorCode, JobError, JobStatus, validate_local_document_path};
use std::{ffi::OsString, fs, io::Write, os::windows::fs::MetadataExt, path::PathBuf};
fn invalid(detail: &str) -> JobError {
    JobError {
        code: ErrorCode::InvalidRequest,
        detail: detail.into(),
    }
}
fn path(value: &str) -> Result<PathBuf, JobError> {
    validate_local_document_path(value)?;
    Ok(PathBuf::from(value))
}
fn execute(args: &[OsString]) -> Result<(serde_json::Value, i32), JobError> {
    let args: Vec<&str> = args
        .iter()
        .map(|s| {
            s.to_str()
                .ok_or_else(|| invalid("arguments must be Unicode"))
        })
        .collect::<Result<_, _>>()?;
    if args.len() < 3 {
        return Err(invalid(
            "scan requires absolute file-list and new run directory",
        ));
    }
    let list = path(args[1])?;
    let output = path(args[2])?;
    let mut tools = None;
    let mut manifest = None;
    let mut marker = None;
    let mut timeout = 900;
    let mut timeout_seen = false;
    let mut json = false;
    let mut i = 3;
    while i < args.len() {
        let flag = args[i];
        if flag == "--json" && !json {
            json = true;
            i += 1;
            continue;
        }
        let value = *args
            .get(i + 1)
            .filter(|v| !v.starts_with("--"))
            .ok_or_else(|| invalid("option value missing"))?;
        match flag {
            "--tools-dir" if tools.is_none() => tools = Some(path(value)?),
            "--manifest" if manifest.is_none() => manifest = Some(path(value)?),
            "--cancel-marker" if marker.is_none() => marker = Some(path(value)?),
            "--timeout-seconds" if !timeout_seen => {
                timeout = value
                    .parse::<u64>()
                    .ok()
                    .filter(|n| (1..=900).contains(n))
                    .ok_or_else(|| invalid("timeout must be 1..900"))?;
                timeout_seen = true;
            }
            _ => return Err(invalid("unknown or duplicate option")),
        }
        i += 2;
    }
    if !json {
        return Err(invalid("full scan requires --json"));
    }
    if let Some(m) = marker.as_deref() {
        let prefix = output.to_string_lossy().replace('/', "\\").to_lowercase() + "\\";
        let marker_key = m.to_string_lossy().replace('/', "\\").to_lowercase();
        if marker_key.starts_with(&prefix) && marker_key != prefix + "stop" {
            return Err(invalid(
                "caller marker must be outside the new run directory or its exact STOP file",
            ));
        }
        match fs::symlink_metadata(m) {
            Ok(metadata) if metadata.is_file() && metadata.file_attributes() & 0x400 == 0 => (),
            Ok(_) => {
                return Err(JobError {
                    code: ErrorCode::UnsafePath,
                    detail: "cancel marker must be an ordinary file".into(),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => {
                return Err(JobError {
                    code: ErrorCode::Io,
                    detail: "cancel marker metadata unavailable".into(),
                });
            }
        }
    }
    let exe = std::env::current_exe().map_err(|_| invalid("current executable unavailable"))?;
    let runtime = Runtime::load(
        &exe,
        &manifest.ok_or_else(|| invalid("explicit --manifest required"))?,
        &tools.ok_or_else(|| invalid("explicit --tools-dir required"))?,
    )?;
    let raw = make_list_request(
        &read_bounded(&list, 1024 * 1024)?,
        &output,
        &runtime,
        timeout,
    )?;
    // Any marker metadata error other than absence cancels conservatively.
    let result = run_job(&raw, &runtime, || {
        marker
            .as_deref()
            .is_some_and(|m| match fs::symlink_metadata(m) {
                Ok(_) => true,
                Err(e) => e.kind() != std::io::ErrorKind::NotFound,
            })
    })?;
    let exit = match result.status {
        JobStatus::Completed => 0,
        JobStatus::Partial => 4,
        JobStatus::Cancelled => 5,
        JobStatus::Failed => 3,
    };
    let value =
        serde_json::to_value(result).map_err(|_| invalid("job result serialization failed"))?;
    Ok((value, exit))
}
pub fn run(args: &[OsString]) -> Option<i32> {
    if args.first().and_then(|s| s.to_str()) != Some("--scan-audio") {
        return None;
    }
    let (value, code) = match execute(args) {
        Ok(v) => v,
        Err(e) => {
            let code = if e.code == ErrorCode::InvalidRequest {
                2
            } else {
                3
            };
            (
                serde_json::to_value(e).expect("serializable job error"),
                code,
            )
        }
    };
    let mut bytes = serde_json::to_vec(&value).expect("serializable job result");
    bytes.push(b'\n');
    Some(if std::io::stdout().lock().write_all(&bytes).is_ok() {
        code
    } else {
        3
    })
}
