#![cfg(windows)]
use serde_json::Value;
use std::{fs, path::Path, process::Command};

#[path = "support/scan_tools.rs"]
mod scan_tools;

fn call(args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"))
        .args(args)
        .output()
        .unwrap();
    static CALL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    if let Some(parent) = Path::new(args[2]).parent() {
        let id = CALL.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        fs::write(
            parent.join(format!("call-{id}.stdout.json")),
            &output.stdout,
        )
        .unwrap();
        fs::write(parent.join(format!("call-{id}.stderr.txt")), &output.stderr).unwrap();
        fs::write(parent.join(format!("call-{id}.invocation.json")),serde_json::to_vec_pretty(&serde_json::json!({"exe":env!("CARGO_BIN_EXE_HuaiDJAudioCheck"),"argv":args,"exit_code":output.status.code(),"intent":"Read-only complete audio scan to a new isolated report directory"})).unwrap()).unwrap();
    }
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (
        output.status.code().unwrap(),
        serde_json::from_slice(&output.stdout).unwrap(),
    )
}
#[test]
fn full_native_scan_matches_legacy_covers_damage_cancel_rerun_and_preserves_media() {
    let Some(tools) = scan_tools::or_skip(
        "full_cli::full_native_scan_matches_legacy_covers_damage_cancel_rerun_and_preserves_media",
    ) else {
        return;
    };
    let tools_str = tools.to_str().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("evidence")
        .join(format!(
            "full-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("OWNED_FIXTURES.txt"), b"synthetic music only").unwrap();
    let exe = Path::new(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"));
    let exe_bytes = fs::read(exe).unwrap();
    let manifest = root.join("manifest.json");
    fs::write(&manifest,serde_json::to_vec(&serde_json::json!({"schema":"urn:mixtape:audio-check:package:1","version":env!("CARGO_PKG_VERSION"),"exe_sha256":huaidj_audio_check_native::hash_bytes(&exe_bytes),"exe_size_bytes":exe_bytes.len()})).unwrap()).unwrap();
    let rt = huaidj_audio_check_native::Runtime::load(exe, &manifest, &tools).unwrap();
    drop(rt);
    let mut files = Vec::new();
    for extension in ["wav", "flac", "mp3"] {
        let path = root.join(format!("合成 İ ß.{extension}"));
        let status = Command::new(tools.join("ffmpeg.exe"))
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=8000:duration=0.25",
            ])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        files.push(path);
    }
    let bad = root.join("broken.wav");
    fs::write(&bad, b"RIFF").unwrap();
    let before: Vec<_> = files.iter().map(|p| fs::read(p).unwrap()).collect();
    let good_list = root.join("good.json");
    fs::write(&good_list, serde_json::to_vec(&files).unwrap()).unwrap();
    let mut mixed = files.clone();
    mixed.push(bad.clone());
    let list = root.join("mixed.json");
    fs::write(&list, serde_json::to_vec(&mixed).unwrap()).unwrap();
    let scan = |list: &Path, name: &str, extra: &[&str]| {
        let out = root.join(name);
        let mut args = vec![
            "--scan-audio",
            list.to_str().unwrap(),
            out.to_str().unwrap(),
            "--tools-dir",
            tools_str,
            "--manifest",
            manifest.to_str().unwrap(),
            "--json",
        ];
        args.extend(extra);
        let result = call(&args);
        (out, result)
    };
    let (good, (code, result)) = scan(&good_list, "good", &[]);
    assert_eq!(code, 0);
    assert_eq!(result["status"], "completed");
    let (mixed_out, (code, result)) = scan(&list, "mixed", &[]);
    assert_eq!(code, 4);
    assert_eq!(result["status"], "partial");
    assert_eq!(result["items"].as_array().unwrap().len(), 4);
    let report: Value =
        serde_json::from_slice(&fs::read(mixed_out.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["items"][3]["status"], "failed");
    for item in report["items"].as_array().unwrap() {
        assert_eq!(item["source_authenticity"], "unknown");
    }
    let html = fs::read_to_string(mixed_out.join("report.html")).unwrap();
    assert!(html.contains("未知"));
    assert!(html.contains("完整解码"));
    let legacy_out = root.join("legacy");
    let (code, _) = call(&[
        "--scan-list",
        list.to_str().unwrap(),
        legacy_out.to_str().unwrap(),
        "--tools-dir",
        tools_str,
        "--manifest",
        manifest.to_str().unwrap(),
    ]);
    assert_eq!(code, 4);
    let legacy: Value =
        serde_json::from_slice(&fs::read(legacy_out.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["items"], legacy["items"]);
    let (_, (code, result)) = scan(&good_list, "rerun", &[]);
    assert_eq!(code, 0);
    assert_eq!(result["status"], "completed");
    let (_, (code, result)) = scan(&good_list, "good", &[]);
    assert_eq!(code, 3);
    assert_eq!(result["code"], "conflict");
    let marker = root.join("cancel.request");
    fs::write(&marker, b"caller requested").unwrap();
    let (cancel_out, (code, result)) = scan(
        &list,
        "cancelled",
        &["--cancel-marker", marker.to_str().unwrap()],
    );
    assert_eq!(code, 5);
    assert_eq!(result["status"], "cancelled");
    assert!(cancel_out.join("report.html").exists());
    for (p, b) in files.iter().zip(before) {
        assert_eq!(fs::read(p).unwrap(), b);
    }
    assert_eq!(fs::read(bad).unwrap(), b"RIFF");
    assert!(good.join("report.json").exists());
    fs::write(root.join("ACCEPTANCE.json"),serde_json::to_vec_pretty(&serde_json::json!({"valid_formats":["wav","flac","mp3"],"success_exit":0,"partial_exit":4,"cancel_exit":5,"existing_directory_exit":3,"new_directory_rerun_exit":0,"legacy_items_equal":true,"inputs_byte_unchanged":true,"source_authenticity":"unknown"})).unwrap()).unwrap();
}

#[test]
fn full_scan_parser_rejects_missing_duplicate_and_unsupported_options_before_dependency_access() {
    let output = Command::new(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"))
        .args([
            "--scan-audio",
            r"C:\owned\list.json",
            r"C:\owned\new",
            "--json",
            "--cancel-marker",
            r"C:\owned\new\job_request.json",
        ])
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(value["detail"].as_str().unwrap().contains("outside"));
    for args in [
        vec!["--scan-audio"],
        vec![
            "--scan-audio",
            r"C:\owned\list.json",
            r"C:\owned\new",
            "--json",
            "--json",
        ],
        vec![
            "--scan-audio",
            r"C:\owned\list.json",
            r"C:\owned\new",
            "--json",
            "--cancel-marker",
            "--json",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stderr.is_empty());
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["code"], "invalid_request");
    }
}
