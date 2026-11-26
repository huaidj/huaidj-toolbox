use huaidj_audio_check_native::{
    JobProgress, Runtime, make_list_request, read_bounded, run_job_with_progress,
};
use huaidj_job_core::{ErrorCode, JobError, JobStatus};
use std::{io::Write, path::PathBuf};
fn err(detail: &str) -> JobError {
    JobError {
        code: ErrorCode::InvalidRequest,
        detail: detail.into(),
    }
}
fn execute() -> Result<i32, JobError> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let progress_enabled = if let Some(i) = args.iter().position(|x| x == "--progress-jsonl") {
        args.remove(i);
        true
    } else {
        false
    };
    let exe = std::env::current_exe().map_err(|_| err("current executable unavailable"))?;
    let mut manifest = exe
        .parent()
        .ok_or_else(|| err("executable directory unavailable"))?
        .join("PACKAGE_MANIFEST.json");
    let mut tools = None;
    let mut timeout = 900;
    for flag in ["--manifest", "--tools-dir", "--timeout-seconds"] {
        if let Some(i) = args.iter().position(|x| x == flag) {
            if i + 1 >= args.len() {
                return Err(err("option value missing"));
            }
            let value = args.remove(i + 1);
            args.remove(i);
            match flag {
                "--manifest" => manifest = PathBuf::from(value),
                "--tools-dir" => tools = Some(PathBuf::from(value)),
                _ => {
                    timeout = value
                        .parse::<u64>()
                        .ok()
                        .filter(|n| (1..=900).contains(n))
                        .ok_or_else(|| err("timeout must be integer 1..900"))?
                }
            }
        }
    }
    let valid = matches!(args.as_slice(),[x] if x=="--check-install")
        || matches!(args.as_slice(),[x,_,_] if x=="--scan-list")
        || matches!(args.as_slice(),[x,_] if x=="--run-job");
    if !valid {
        return Err(err(
            "usage: --scan-list ABS_FILES_JSON ABS_NEW_RUN --tools-dir ABS_FFMPEG_DIR; or --run-job ABS_JOB_JSON --tools-dir ABS_FFMPEG_DIR; or --check-install --tools-dir ABS_FFMPEG_DIR",
        ));
    }
    let runtime = Runtime::load(
        &exe,
        &manifest,
        &tools.ok_or_else(|| err("explicit --tools-dir required"))?,
    )?;
    if args[0] == "--check-install" {
        println!(
            "{}",
            serde_json::json!({"schema":"urn:mixtape:audio-check:install:1","build":runtime.build,"package":runtime.package,"tools_verified":true,"business_job_executed":false,"source_authenticity":"unknown","supported_containers":huaidj_audio_check_native::support::CONTAINERS,"native_gui_available":false})
        );
        return Ok(0);
    }
    let raw = if args[0] == "--scan-list" {
        make_list_request(
            &read_bounded(&PathBuf::from(&args[1]), 1024 * 1024)?,
            &PathBuf::from(&args[2]),
            &runtime,
            timeout,
        )?
    } else {
        if timeout != 900 {
            return Err(err("--run-job timeout belongs in request options"));
        }
        read_bounded(&PathBuf::from(&args[1]), 1024 * 1024)?
    };
    // Progress never blocks the media worker: a full/closed queue drops advisory updates.
    // The writer may be blocked by an unread stderr pipe; it is intentionally not joined.
    let progress_sender = if progress_enabled {
        let (sender, receiver) = std::sync::mpsc::sync_channel::<JobProgress>(16);
        std::thread::Builder::new()
            .name("audio-progress".into())
            .spawn(move || {
                let mut stderr = std::io::stderr();
                while let Ok(event) = receiver.recv() {
                    let Ok(mut line) = serde_json::to_vec(&event) else {
                        break;
                    };
                    line.push(b'\n');
                    if stderr.write_all(&line).is_err() || stderr.flush().is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| JobError {
                code: ErrorCode::Io,
                detail: "optional progress writer unavailable".into(),
            })?;
        Some(sender)
    } else {
        None
    };
    let result = run_job_with_progress(
        &raw,
        &runtime,
        || false,
        |event| {
            if let Some(sender) = &progress_sender {
                let _ = sender.try_send(event);
            }
        },
    )?;
    println!(
        "{}",
        serde_json::to_string(&result).map_err(|_| err("result stdout serialization failed"))?
    );
    Ok(match result.status {
        JobStatus::Completed => 0,
        JobStatus::Partial => 4,
        JobStatus::Cancelled => 5,
        JobStatus::Failed => 3,
    })
}
fn main() {
    if let Some(code) =
        huaidj_audio_check_native::full_cli::run(&std::env::args_os().skip(1).collect::<Vec<_>>())
    {
        std::process::exit(code);
    }
    if let Some(code) =
        huaidj_audio_check_native::ai_cli::run(std::env::args_os().skip(1).collect())
    {
        std::process::exit(code);
    }
    let code = match execute() {
        Ok(c) => c,
        Err(e) => {
            let diagnostic = serde_json::to_string(&e).unwrap_or_else(|_| "error".into());
            if std::env::args().any(|x| x == "--progress-jsonl") {
                // The optional writer can be stuck on an unread pipe. Diagnostics must
                // also have a bounded path; never wait on stderr's lock in this thread.
                let (ack, done) = std::sync::mpsc::sync_channel(1);
                let _ = std::thread::Builder::new()
                    .name("audio-diagnostic".into())
                    .spawn(move || {
                        eprintln!("{diagnostic}");
                        let _ = ack.try_send(());
                    });
                let _ = done.recv_timeout(std::time::Duration::from_millis(25));
            } else {
                eprintln!("{diagnostic}");
            }
            if e.code == ErrorCode::InvalidRequest {
                2
            } else {
                3
            }
        }
    };
    std::process::exit(code)
}
