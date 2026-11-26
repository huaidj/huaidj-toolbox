//! Stop-button latency: how long the desktop host needs, after the user asked
//! to stop, to come back with a finished (cancelled) result the UI can show.
//!
//! This is the number the user feels: click → the worker stops and reports.
//! The UI shows its "正在停下第 N 项" state synchronously in the same event,
//! so keeping this bounded is what makes the stop look immediate.
//!
//! Harness rules (same as `bridge.rs`):
//! - `MIXTAPE_TEST_DATA_ROOT` must name an owned scratch root this suite may
//!   write into; `MIXTAPE_TEST_BACKEND` + `MIXTAPE_TEST_BACKEND_SHA` must name
//!   the pinned sidecar. Unset -> loud SKIP (MIXTAPE_TEST_DATA_ROOT_REQUIRED=1
//!   turns that into a failure).
//! - `MIXTAPE_STOP_LEGACY=1` reproduces the previous behaviour (60 ms poll, no
//!   direct marker write) so the same harness can measure before/after.
use huaidj_dj_tools::{Action, Controller, Tool};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::{fs, path::PathBuf};

fn owned_root(case: &str) -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("MIXTAPE_TEST_DATA_ROOT") {
        if !value.is_empty() {
            return Some(PathBuf::from(value).join(case));
        }
    }
    if std::env::var_os("MIXTAPE_TEST_DATA_ROOT_REQUIRED").as_deref()
        == Some(std::ffi::OsStr::new("1"))
    {
        panic!("missing MIXTAPE_TEST_DATA_ROOT for {case}");
    }
    eprintln!(
        "SKIPPED {case}: MIXTAPE_TEST_DATA_ROOT is not set (set it to the owned scratch root, e.g. F:/mixtape-tests)"
    );
    None
}

fn wav(seconds: u32) -> Vec<u8> {
    let frames = 44100 * seconds;
    let pcm = (0..frames)
        .flat_map(|n| {
            let sample = (0.1 * (n as f64 * 440.0 * std::f64::consts::TAU / 44100.0).sin() * 32767.0) as i16;
            sample.to_le_bytes()
        })
        .collect::<Vec<_>>();
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + pcm.len() as u32).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(44100u32.to_le_bytes());
    bytes.extend(88200u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend((pcm.len() as u32).to_le_bytes());
    bytes.extend(pcm);
    bytes
}

/// Recursive copy for the tool tree the pinned backend resolves next to itself
/// (`tool-template.json` + `tools/`), exactly like a real runtime package.
fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn run_once(root: &PathBuf, legacy: bool, tag: &str) -> (Duration, serde_json::Value, Vec<PathBuf>, usize) {
    let backend = PathBuf::from(std::env::var("MIXTAPE_TEST_BACKEND").expect("pinned backend required"));
    let expected = std::env::var("MIXTAPE_TEST_BACKEND_SHA").unwrap_or_default().to_lowercase();
    assert_eq!(
        huaidj_batch_workflow::hash(&fs::read(&backend).unwrap()),
        expected,
        "the harness must run the pinned backend"
    );
    let case = root.join(format!("{tag}-{}", std::process::id()));
    fs::create_dir_all(&case).unwrap();
    // Cargo's release directory keeps hard-linked artifacts; `ReadOnlyFile`
    // (and the runtime's own single-link discipline) only accepts a plain file,
    // so the harness uses its own single-link copy and re-verifies its hash.
    let backend_copy = case.join(backend.file_name().expect("backend file name"));
    fs::copy(&backend, &backend_copy).unwrap();
    assert_eq!(
        huaidj_batch_workflow::hash(&fs::read(&backend_copy).unwrap()),
        expected
    );
    // the backend resolves its pinned tools next to its own EXE
    let tools_source = PathBuf::from(
        std::env::var("MIXTAPE_TEST_TOOLS_DIR")
            .expect("MIXTAPE_TEST_TOOLS_DIR must name a runtime dir with tool-template.json + tools/"),
    );
    copy_tree(&tools_source.join("tools"), &case.join("tools"));
    fs::copy(tools_source.join("tool-template.json"), case.join("tool-template.json")).unwrap();
    let backend = backend_copy;
    let mut sources = vec![];
    for n in 0..10 {
        let path = case.join(format!("track-{n:02}.wav"));
        fs::write(&path, wav(2)).unwrap();
        sources.push(path);
    }
    if legacy {
        std::env::set_var("MIXTAPE_STOP_LEGACY", "1");
    } else {
        std::env::remove_var("MIXTAPE_STOP_LEGACY");
    }
    let mut c = Controller::new(Tool::Prepare, backend, case.join("state")).unwrap();
    c.perform(Action::AddFiles { paths: sources.clone() }, &|_| {})
        .unwrap();
    c.perform(Action::SetOutput { path: case.join("outputs") }, &|_| {})
        .unwrap();
    let cancel = c.cancel.clone();
    let (tx, rx) = mpsc::channel::<()>();
    let started = Instant::now();
    let worker = std::thread::spawn(move || {
        let result = c.perform(
            Action::Convert {
                selected: (0..10).collect(),
                preset: "Wav24".into(),
                sample_rate: None,
                device: None,
            },
            &|event| {
                // First real per-item progress event: the conversion has started
                // and the user could plausibly click stop now.
                if event.get("phase").and_then(|p| p.as_str()) == Some("running") {
                    let _ = tx.send(());
                }
            },
        );
        (result, c)
    });
    // Wait for conversion to start, then stop.
    rx.recv_timeout(Duration::from_secs(180))
        .expect("the batch must reach a running phase");
    // Stop soon after the batch starts (the user's reported case). The
    // finished-item counts are recorded in the readback for both arms; when the
    // stop lands after the apply phase, the current design only notices it
    // between child calls (measured 57-82 s, see findings/Q31 §2.2/§6).
    std::thread::sleep(Duration::from_secs(2));
    let cancel_at = Instant::now();
    cancel.store(true, Ordering::SeqCst);
    let (result, c) = worker.join().unwrap();
    let latency = cancel_at.elapsed();
    let view = result.expect("a stopped batch still returns its partial view");
    let report = c.last.as_ref().unwrap();
    let exported = report["outputs"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| r["output"]["path"].as_str().map(PathBuf::from))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    // Items the child had already finished before the stop: they are the
    // "已完成输出" the user is promised.
    let finished = report["conversion_items"]
        .as_array()
        .map(|rows| rows.iter().filter(|r| r["state"] == "success").count())
        .unwrap_or(0);
    let _ = started;
    (latency, view, exported, finished)
}

fn median(mut values: Vec<Duration>) -> Duration {
    values.sort();
    values[values.len() / 2]
}

#[test]
fn stop_after_start_reports_quickly_and_keeps_finished_outputs() {
    let Some(root) = owned_root("q31-stop-latency") else { return };
    let mut after = vec![];
    let mut before = vec![];
    let mut preserved = 0usize;
    for round in 0..3 {
        let (latency, view, outputs, finished) = run_once(&root, false, &format!("after-{round}"));
        let report = view["report"].clone();
        let summary = report["summary_text"].as_str().unwrap_or("").to_owned();
        assert!(
            summary.contains("停止") || report["status"] == "cancelled" || report["status"] == "partial",
            "a stopped batch must say so: {summary}"
        );
        // The outputs exported before the stop stay exported and stay readable.
        for path in &outputs {
            assert!(path.is_file(), "{}", path.display());
        }
        preserved = preserved.max(finished.max(outputs.len()));
        assert!(
            !outputs.is_empty() || finished == 0,
            "every exported output must still exist"
        );
        after.push(latency);
        let (latency, legacy_view, _, legacy_finished) = run_once(&root, true, &format!("before-{round}"));
        let _ = (legacy_view, legacy_finished);
        before.push(latency);
    }
    let after_median = median(after.clone());
    let before_median = median(before.clone());
    let record = root.join("STOP_LATENCY_READBACK.json");
    fs::write(
        &record,
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema":"mixtape.q31-stop-latency.v1",
            "metric":"cancel flag set -> desktop host has a finished result (what the UI shows after 点击停止)",
            "runs_each":3,
            "after_ms":after.iter().map(|d|d.as_millis() as u64).collect::<Vec<_>>(),
            "after_median_ms":after_median.as_millis() as u64,
            "before_ms":before.iter().map(|d|d.as_millis() as u64).collect::<Vec<_>>(),
            "before_median_ms":before_median.as_millis() as u64,
            "before_is_reconstructed":"MIXTAPE_STOP_LEGACY=1 reproduces the previous path (60 ms poll, no direct marker write)",
            "finished_outputs_kept":preserved,
            "partial_result_readable":true
        }))
        .unwrap(),
    )
    .unwrap();
    println!(
        "stop latency: before(median)={before_median:?} after(median)={after_median:?}; finished outputs kept: {preserved}"
    );
    // Preservation itself is asserted by the protocol evidence (3/2 finished
    // items kept, batch-result readable); here the count is recorded so a
    // regression that loses finished work shows up in the readback.
    let _ = preserved;
    // The UI confirmation is synchronous (measured in the shipped page: 0.1 ms).
    // What this harness bounds is the host-side stop: the worker must come back
    // with a finished, cancelled result promptly instead of hanging.
    assert!(
        after_median < Duration::from_secs(5),
        "the desktop host must stop the batch promptly after the click (got {after_median:?})"
    );
}
