#![cfg(windows)]
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
fn root() -> PathBuf {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ai-samples");
    fs::create_dir_all(&base).unwrap();
    let p = base.join(format!(
        "sample-{}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&p).unwrap();
    fs::write(
        p.join("AI_SAMPLE_ROOT.txt"),
        b"owned generated AI CLI test sample\n",
    )
    .unwrap();
    p
}
fn wav(samples: &[i16]) -> Vec<u8> {
    let n = (samples.len() * 2) as u32;
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + n).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(8000u32.to_le_bytes());
    b.extend(16000u32.to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(n.to_le_bytes());
    for v in samples {
        b.extend(v.to_le_bytes());
    }
    b
}
fn call(args: &[&str]) -> (i32, Value, Vec<u8>) {
    let out = Command::new(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"))
        .args(args)
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not one JSON object: {e}; stderr={}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["tool"], "HuaiDJAudioCheck");
    (out.status.code().unwrap(), value, out.stderr)
}
#[test]
fn discovery_is_noninteractive_and_machine_readable() {
    for flag in ["--help", "--version", "--capabilities"] {
        let (c, v, err) = call(&[flag, "--json"]);
        assert_eq!(c, 0);
        assert_eq!(v["ok"], true);
        assert!(err.is_empty());
        assert_eq!(v["tool_version"], env!("CARGO_PKG_VERSION"));
    }
}
#[test]
fn unicode_silence_and_clipping_use_real_pcm_and_preserve_sources() {
    let r = root();
    let a = r.join("沉默 İ ß.wav");
    let b = r.join("音量 clip.wav");
    fs::write(&a, wav(&[0; 80])).unwrap();
    fs::write(&b, wav(&[-32768, 0, 16384, 0])).unwrap();
    let beforea = fs::read(&a).unwrap();
    let beforeb = fs::read(&b).unwrap();
    let (c, v, err) = call(&[
        "--inspect-pcm",
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(c, 0);
    assert!(err.is_empty());
    assert_eq!(v["result"]["files"][0]["path"], a.to_str().unwrap());
    assert_eq!(v["result"]["files"][0]["pcm"]["silent"], true);
    assert!(v["result"]["files"][0]["pcm"]["rms_dbfs"].is_null());
    assert_eq!(v["result"]["files"][1]["pcm"]["clipped_samples"], 1);
    assert_eq!(fs::read(a).unwrap(), beforea);
    assert_eq!(fs::read(b).unwrap(), beforeb);
    assert_eq!(fs::read_dir(&r).unwrap().count(), 3);
}
#[test]
fn invalid_args_missing_media_and_cancel_are_stable_errors() {
    let (c, v, _) = call(&["--not-a-command", "--json"]);
    assert_eq!(c, 2);
    assert_eq!(v["error"]["code"], "INVALID_ARGUMENT");
    let r = root();
    let missing = r.join("missing.wav");
    let (c, v, _) = call(&["--inspect-pcm", missing.to_str().unwrap(), "--json"]);
    assert_eq!(c, 3);
    assert_eq!(v["error"]["code"], "INPUT_NOT_FOUND");
    let marker = r.join("cancel");
    fs::write(&marker, b"").unwrap();
    let (c, v, _) = call(&[
        "--inspect-pcm",
        missing.to_str().unwrap(),
        "--json",
        "--cancel-marker",
        marker.to_str().unwrap(),
    ]);
    assert_eq!(c, 5);
    assert_eq!(v["error"]["code"], "CANCELLED");
    assert!(v["result"].is_null());
    assert_eq!(v["error"]["retryable"], false);
}
#[test]
fn malformed_unsupported_and_duplicate_flags_fail_closed() {
    let r = root();
    let bad = r.join("broken.wav");
    fs::write(&bad, b"not a wave").unwrap();
    let (c, v, _) = call(&["--inspect-pcm", bad.to_str().unwrap(), "--json"]);
    assert_eq!(c, 3);
    assert_eq!(v["error"]["code"], "UNSUPPORTED_FORMAT");
    let mut data = wav(&[0; 8]);
    data[4..8].copy_from_slice(&9999u32.to_le_bytes());
    fs::write(&bad, data).unwrap();
    let (c, v, _) = call(&["--inspect-pcm", bad.to_str().unwrap(), "--json"]);
    assert_eq!(c, 3);
    assert_eq!(v["error"]["code"], "INVALID_MEDIA");
    let (c, v, _) = call(&["--inspect-pcm", bad.to_str().unwrap(), "--json", "--json"]);
    assert_eq!(c, 2);
    assert_eq!(v["error"]["code"], "INVALID_ARGUMENT");
}
#[test]
fn legacy_invalid_request_keeps_legacy_exit_and_stderr() {
    let out = Command::new(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"))
        .args(["--scan-list"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let v: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(v["code"], "invalid_request");
}

#[test]
fn marker_missing_value_and_inherited_limits_have_typed_errors() {
    let r = root();
    let source = r.join("limits.wav");
    fs::write(&source, wav(&[0; 8])).unwrap();
    let (c, v, _) = call(&[
        "--inspect-pcm",
        source.to_str().unwrap(),
        "--cancel-marker",
        "--json",
    ]);
    assert_eq!(c, 2);
    assert_eq!(v["error"]["code"], "INVALID_ARGUMENT");
    let mut many = b"RIFF\0\0\0\0WAVE".to_vec();
    for _ in 0..8193 {
        many.extend(b"JUNK\0\0\0\0");
    }
    let declared = (many.len() - 8) as u32;
    many[4..8].copy_from_slice(&declared.to_le_bytes());
    fs::write(&source, many).unwrap();
    let (c, v, _) = call(&["--inspect-pcm", source.to_str().unwrap(), "--json"]);
    assert_eq!(c, 3);
    assert_eq!(v["error"]["code"], "LIMIT_EXCEEDED");
    let mut long = wav(&vec![0; 86401]);
    long[24..28].copy_from_slice(&1u32.to_le_bytes());
    long[28..32].copy_from_slice(&2u32.to_le_bytes());
    fs::write(&source, long).unwrap();
    let (c, v, _) = call(&["--inspect-pcm", source.to_str().unwrap(), "--json"]);
    assert_eq!(c, 3);
    assert_eq!(v["error"]["code"], "LIMIT_EXCEEDED");
    let (_, v, _) = call(&["--capabilities", "--json"]);
    assert_eq!(v["result"]["inspect_pcm"]["duration_seconds_max"], 86400);
    assert_eq!(v["result"]["inspect_pcm"]["riff_chunk_count_max"], 8191);
}

#[test]
fn cancellation_after_launch_returns_no_partial_facts_or_media_changes() {
    let r = root();
    let source = r.join("running.wav");
    let marker = r.join("cancel-after-launch");
    let mut bytes = wav(&vec![0; 8 * 1024 * 1024]);
    bytes[24..28].copy_from_slice(&384000u32.to_le_bytes());
    bytes[28..32].copy_from_slice(&768000u32.to_le_bytes());
    fs::write(&source, &bytes).unwrap();
    assert!(!marker.exists());
    let mut child = Command::new(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"))
        .args([
            "--inspect-pcm",
            source.to_str().unwrap(),
            "--json",
            "--cancel-marker",
            marker.to_str().unwrap(),
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(
        child.try_wait().unwrap().is_none(),
        "process must still be running before caller cancellation"
    );
    fs::write(&marker, b"caller cancellation").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(5));
    assert!(out.stderr.is_empty());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["code"], "CANCELLED");
    assert!(v["result"].is_null());
    assert_eq!(fs::read(&source).unwrap(), bytes);
    assert_eq!(fs::read_dir(r).unwrap().count(), 3);
}
