use huaidj_audio_check_native::{ProcessPolicy, run_process};
use huaidj_job_core::ErrorCode;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_supervision-fixture"))
}
fn policy() -> ProcessPolicy {
    ProcessPolicy {
        timeout: Duration::from_millis(300),
        output_limit: 4096,
    }
}
fn assert_owned_child_exited(pid: u32) {
    // Windows job termination can reap the parent before every descendant is
    // signaled. Check the actual recorded child; persistent survival still fails.
    let deadline = Instant::now() + Duration::from_secs(2);
    while huaidj_audio_check_native::owned_process_alive(pid).unwrap()
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!huaidj_audio_check_native::owned_process_alive(pid).unwrap());
}
#[test]
fn actual_child_exit_and_pipes_are_observed() {
    let ready_policy=||ProcessPolicy{timeout:Duration::from_secs(3),..policy()};
    let r = run_process(&exe(), &["echo".into()], ready_policy(), || false).unwrap();
    assert_eq!(r.exit_code, 0);
    assert_eq!(r.stdout, b"probe-ok\n");
    assert!(!r.stderr.is_empty());
    let r = run_process(&exe(), &["exit3".into()], ready_policy(), || false).unwrap();
    assert_eq!(r.exit_code, 3);
}
#[test]
fn hanging_child_times_out_promptly() {
    let t = Instant::now();
    assert_eq!(
        run_process(&exe(), &["hang".into()], policy(), || false)
            .unwrap_err()
            .code,
        ErrorCode::Timeout
    );
    assert!(t.elapsed() < Duration::from_secs(3));
}
#[test]
fn cancellation_is_typed_and_prompt() {
    let t = Instant::now();
    assert_eq!(
        run_process(
            &exe(),
            &["hang".into()],
            ProcessPolicy {
                timeout: Duration::from_secs(4),
                ..policy()
            },
            || t.elapsed() > Duration::from_millis(80)
        )
        .unwrap_err()
        .code,
        ErrorCode::Cancelled
    );
    assert!(t.elapsed() < Duration::from_secs(2));
}
#[test]
fn oversized_pipe_fails_without_deadlock() {
    assert_eq!(
        run_process(
            &exe(),
            &["overflow".into()],
            ProcessPolicy {
                timeout: Duration::from_secs(3),
                ..policy()
            },
            || false
        )
        .unwrap_err()
        .code,
        ErrorCode::LimitExceeded
    );
}
#[test]
fn timed_out_child_descendant_is_killed() {
    let p = std::env::current_dir()
        .unwrap()
        .join("evidence")
        .join(format!(
            "owned-child-{}-{}.pid",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    if p.exists() {
        panic!("preserve earlier pid evidence; use fresh test evidence")
    }
    assert_eq!(
        run_process(
            &exe(),
            &["spawn-hang".into(), p.to_string_lossy().into_owned()],
            ProcessPolicy {
                timeout: Duration::from_secs(3),
                ..policy()
            },
            || false
        )
        .unwrap_err()
        .code,
        ErrorCode::Timeout
    );
    let pid = std::fs::read_to_string(p).unwrap().parse::<u32>().unwrap();
    assert_owned_child_exited(pid);
}
#[test]
fn caller_panic_still_kills_owned_process_tree() {
    let p = std::env::current_dir()
        .unwrap()
        .join("evidence")
        .join(format!(
            "owned-panic-child-{}-{}.pid",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    let caught = std::panic::catch_unwind(|| {
        run_process(
            &exe(),
            &["spawn-hang".into(), p.to_string_lossy().into_owned()],
            ProcessPolicy {
                timeout: Duration::from_secs(3),
                ..policy()
            },
            || {
                // Fault only after the fixture has published its actual child PID;
                // a wall-clock 200ms fault can precede Windows child startup.
                if std::fs::read_to_string(&p).ok().and_then(|s|s.parse::<u32>().ok()).is_some_and(|pid|huaidj_audio_check_native::owned_process_alive(pid).unwrap_or(false)) {
                    panic!("owned callback fault")
                };
                false
            },
        )
    });
    assert!(caught.is_err());
    let pid = std::fs::read_to_string(p).unwrap().parse().unwrap();
    assert_owned_child_exited(pid);
}
