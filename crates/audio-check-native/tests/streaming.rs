use huaidj_audio_check_native::{ProcessPolicy, owned_process_alive, run_process_file_stream};
use huaidj_job_core::ErrorCode;
use std::{
    cell::Cell,
    fs::File,
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[path = "support/scan_tools.rs"]
mod scan_tools;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_supervision-fixture"))
}
fn input() -> File {
    let p = std::env::current_dir()
        .unwrap()
        .join("evidence")
        .join(format!(
            "stream-input-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    std::fs::write(&p, b"owned").unwrap();
    File::open(p).unwrap()
}
fn policy() -> ProcessPolicy {
    ProcessPolicy {
        timeout: Duration::from_secs(3),
        output_limit: 4096,
    }
}
#[test]
fn stdout_stream_exceeds_capture_budget_without_accumulating() {
    let pid = Cell::new(0);
    let count = Cell::new(0);
    let out = run_process_file_stream(
        &fixture(),
        &["stream-finite".into()],
        policy(),
        input(),
        |id, b| {
            pid.set(id);
            count.set(count.get() + b.len());
            Ok(())
        },
        || false,
    )
    .unwrap();
    assert_eq!(out.exit_code, 0);
    assert!(out.stdout.is_empty());
    assert_eq!(count.get(), 24576);
    assert!(!owned_process_alive(pid.get()).unwrap());
}
#[test]
fn rejected_stream_sink_kills_the_observed_owned_child() {
    let pid = Cell::new(0);
    let observed = Cell::new(false);
    let start = Instant::now();
    let e = run_process_file_stream(
        &fixture(),
        &["stream-hang".into()],
        policy(),
        input(),
        |id, _| {
            pid.set(id);
            observed.set(owned_process_alive(id).unwrap());
            Err(huaidj_job_core::JobError {
                code: ErrorCode::IntegrityFailure,
                detail: "owned sink rejection".into(),
            })
        },
        || false,
    )
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::IntegrityFailure);
    assert!(observed.get());
    assert!(!owned_process_alive(pid.get()).unwrap());
    assert!(start.elapsed() < Duration::from_secs(2));
}
#[test]
fn cancellation_after_stream_data_kills_the_observed_owned_child() {
    let pid = Cell::new(0);
    let stop = Cell::new(false);
    let observed = Cell::new(false);
    let e = run_process_file_stream(
        &fixture(),
        &["stream-hang".into()],
        policy(),
        input(),
        |id, b| {
            pid.set(id);
            assert!(!b.is_empty());
            observed.set(owned_process_alive(id).unwrap());
            stop.set(true);
            Ok(())
        },
        || stop.get(),
    )
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::Cancelled);
    assert!(observed.get());
    assert!(!owned_process_alive(pid.get()).unwrap());
}
#[test]
fn timeout_after_stream_data_kills_the_observed_owned_child() {
    let pid = Cell::new(0);
    let count = Cell::new(0);
    let e = run_process_file_stream(
        &fixture(),
        &["stream-hang".into()],
        ProcessPolicy {
            // This case requires actual bytes before timeout. 150ms can expire
            // during Windows process/DLL startup under the complete suite.
            // Keep the child hung, the timeout result and the reap assertion.
            timeout: Duration::from_secs(3),
            ..policy()
        },
        input(),
        |id, b| {
            pid.set(id);
            count.set(count.get() + b.len());
            Ok(())
        },
        || false,
    )
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::Timeout);
    assert!(count.get() > 0);
    assert!(!owned_process_alive(pid.get()).unwrap());
}
#[test]
fn stream_sink_panic_still_kills_and_reaps_owned_child() {
    let pid = Cell::new(0);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_process_file_stream(
            &fixture(),
            &["stream-hang".into()],
            policy(),
            input(),
            |id, _| {
                pid.set(id);
                panic!("owned sink panic")
            },
            || false,
        )
    }));
    assert!(result.is_err());
    assert!(pid.get() > 0);
    assert!(!owned_process_alive(pid.get()).unwrap());
}
#[test]
fn actual_ffmpeg_cancel_after_pcm_bytes_observes_live_owned_pid_and_reaps_it() {
    let Some(tools) = scan_tools::or_skip(
        "streaming::actual_ffmpeg_cancel_after_pcm_bytes_observes_live_owned_pid_and_reaps_it",
    ) else {
        return;
    };
    let ffmpeg = tools.join("ffmpeg.exe");
    let media = std::env::current_dir()
        .unwrap()
        .join("evidence/characterization/fixtures/tone.wav");
    let before = std::fs::read(&media).unwrap();
    let args: Vec<String> = [
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "fd",
        "-format_whitelist",
        "wav,flac,mp3",
        "-fd",
        "0",
        "-xerror",
        "-err_detect",
        "crccheck+explode",
        "-re",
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
    .map(String::from)
    .collect();
    let pid = Cell::new(0);
    let stop = Cell::new(false);
    let observed = Cell::new(false);
    let count = Cell::new(0);
    let e = run_process_file_stream(
        &ffmpeg,
        &args,
        ProcessPolicy {
            timeout: Duration::from_secs(5),
            ..policy()
        },
        File::open(&media).unwrap(),
        |id, b| {
            pid.set(id);
            count.set(count.get() + b.len());
            observed.set(owned_process_alive(id).unwrap());
            stop.set(true);
            Ok(())
        },
        || stop.get(),
    )
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::Cancelled);
    assert!(count.get() > 0 && observed.get());
    assert!(!owned_process_alive(pid.get()).unwrap());
    assert_eq!(std::fs::read(media).unwrap(), before);
}
