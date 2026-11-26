//! Opt-in controlled real CLI roundtrip; no user library/database/USB writes.
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_dj_tools::{Action, Controller, Tool};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Guard for the ignored re-verification tests: whatever root they are pointed
/// at must be an owned test-data root declared through `MIXTAPE_TEST_DATA_ROOT`
/// (example: `D:/mixtape-tests`), never an undeclared drive root.
fn assert_owned(path: &std::path::Path) {
    let root = std::env::var("MIXTAPE_TEST_DATA_ROOT")
        .unwrap_or_else(|_| panic!(
            "MIXTAPE_TEST_DATA_ROOT must be set to the owned test-data root this ignored re-verification test may write into (example: D:\\mixtape-tests)"
        ));
    let norm = |s: &str| s.to_ascii_uppercase().replace('/', "\\");
    let mut root_norm = norm(&root);
    if !root_norm.ends_with('\\') {
        root_norm.push('\\');
    }
    assert!(
        norm(&path.to_string_lossy()).starts_with(&root_norm),
        "{} must stay under MIXTAPE_TEST_DATA_ROOT ({root})",
        path.display()
    );
}

fn hash(p: &Path) -> Value {
    ReadOnlyFile::open(p).unwrap().fact()["sha256"].clone()
}
fn action(v: Value) -> Action {
    serde_json::from_value(v).unwrap()
}
#[test]
#[ignore = "explicit controlled runtime and generated fixtures required; data-drive outputs only"]
fn explicit_keys_picture_preview_and_reviewed_copy_use_actual_backend() {
    let config = PathBuf::from(
        std::env::var("MIXTAPE_KEY_COVER_CASES").expect("set absolute controlled case JSON"),
    );
    let config_pin = ReadOnlyFile::open(&config).unwrap();
    let q = config_pin.json().unwrap();
    assert_eq!(q["schema"], "mixtape.controlled-key-cover-cases.v1");
    assert_eq!(q["private_audio"], false);
    let root = Path::new(q["owned_workdir"].as_str().unwrap());
    assert_owned(&root);
    let backend = Path::new(q["backend"]["path"].as_str().unwrap());
    let backend_pin = ReadOnlyFile::open(backend).unwrap();
    assert_eq!(backend_pin.fact()["sha256"], q["backend"]["sha256"]);
    let mut results = vec![];
    for (at, case) in q["cases"].as_array().unwrap().iter().enumerate() {
        let source = Path::new(case["source"]["path"].as_str().unwrap());
        assert_eq!(hash(source), case["source"]["sha256"]);
        let state = root.join(format!("real-flow-{at}"));
        assert!(!state.exists());
        let mut c = Controller::new(Tool::Prepare, backend.to_owned(), state).unwrap();
        c.perform(
            action(json!({"action":"add_files","paths":[source]})),
            &|_| {},
        )
        .unwrap();
        if let Some(k) = case.get("key") {
            c.perform(
                action(json!({"action":"set_key","kind":k["kind"],"path":k["path"]})),
                &|_| {},
            )
            .unwrap();
        }
        let read = c
            .perform(
                action(json!({"action":"read_file_covers","selected":[0]})),
                &|_| {},
            )
            .unwrap();
        assert_eq!(read["report"]["ready_images"], 1);
        assert_eq!(read["report"]["actual_transcode"], false);
        assert_eq!(read["report"]["audio_measurement"], "not_run");
        let row = read["report"]["items"][0].clone();
        assert_eq!(row["image"]["sha256"], case["image_sha256"]);
        if case["header_only"] == true {
            assert_eq!(row["inspection_stage"], "ncm_header_only");
            assert!(row["decoded_source"].is_null());
        } else if case["encrypted"] == true {
            assert_eq!(
                row["inspection_stage"],
                "decoded_original_audio_no_transcode"
            );
            assert_eq!(
                row["decoded_source"]["decoded_fact"]["sha256"],
                case["decoded_sha256"]
            );
        }
        let shown = c
            .perform(
                action(json!({"action":"preview_file_cover","key":0})),
                &|_| {},
            )
            .unwrap();
        let image = shown["image_preview"].clone();
        assert_eq!(image["sha256"], case["image_sha256"]);
        assert_eq!(image["verified_identifier"], false);
        assert!(image["url"].as_str().unwrap().starts_with("data:image/"));
        let preview = c
            .perform(
                action(json!({"action":"review_file_cover","request_id":image["request_id"]})),
                &|_| {},
            )
            .unwrap();
        assert_eq!(preview["report"]["cover_preparation"], "preview");
        let output=c.perform(action(json!({"action":"apply_file_cover","preview_sha256":preview["report"]["preview_sha256"]})),&|_|{}).unwrap();
        assert_eq!(output["report"]["result"]["summary"]["success"], 1);
        let outputs = output["report"]["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0]["cover_state"], "embedded_present");
        assert_eq!(outputs[0]["quality"]["codec"], "flac");
        assert_eq!(outputs[0]["quality"]["sample_rate_hz"], 44100);
        assert_eq!(outputs[0]["quality"]["stored_precision_bits"], 16);
        assert_eq!(outputs[0]["quality"]["source_authenticity"], "unknown");
        let retained = Path::new(outputs[0]["retained_artwork"]["picture"].as_str().unwrap());
        assert_eq!(hash(retained), case["image_sha256"]);
        assert_eq!(hash(source), case["source"]["sha256"]);
        results.push(json!({"case":case["label"],"status":"PASS","read":read,"preview":preview,"output":output}));
        backend_pin.check().unwrap();
        config_pin.check().unwrap();
    }
    // The batch preview pins key contents: changing a provided key before apply
    // refuses before creating its music output. Only this owned synthetic copy changes.
    let tamper = &q["key_change_case"];
    let source = Path::new(tamper["source"]["path"].as_str().unwrap());
    let key = Path::new(tamper["key"].as_str().unwrap());
    assert!(key.starts_with(root));
    let mut c = Controller::new(
        Tool::Prepare,
        backend.to_owned(),
        root.join("real-key-change"),
    )
    .unwrap();
    c.perform(
        action(json!({"action":"add_files","paths":[source]})),
        &|_| {},
    )
    .unwrap();
    c.perform(
        action(json!({"action":"set_key","kind":"file","path":key})),
        &|_| {},
    )
    .unwrap();
    c.perform(
        action(json!({"action":"read_file_covers","selected":[0]})),
        &|_| {},
    )
    .unwrap();
    let shown = c
        .perform(
            action(json!({"action":"preview_file_cover","key":0})),
            &|_| {},
        )
        .unwrap();
    let preview=c.perform(action(json!({"action":"review_file_cover","request_id":shown["image_preview"]["request_id"]})),&|_|{}).unwrap();
    let receipt =
        Path::new(preview["report"]["preview"].as_str().unwrap()).join("preview-receipt.json");
    let receipt_pin = ReadOnlyFile::open(&receipt).unwrap();
    let saved = receipt_pin.json().unwrap();
    let output = Path::new(saved["output"].as_str().unwrap());
    assert!(!output.exists());
    fs::write(key, b"changed public synthetic test key").unwrap();
    let error=c.perform(action(json!({"action":"apply_file_cover","preview_sha256":preview["report"]["preview_sha256"]})),&|_|{}).unwrap_err();
    assert!(error.contains("歌曲密钥在选择后已变化"), "{error}");
    let process=huaidj_conversion_core::subprocess::background(backend)
        .args(["guided","apply","--workdir",Path::new(preview["report"]["preview"].as_str().unwrap()).parent().unwrap().to_str().unwrap(),
        "--preview",preview["report"]["preview"].as_str().unwrap(),"--preview-sha",preview["report"]["preview_sha256"].as_str().unwrap(),"--json"])
        .output().unwrap();assert_eq!(process.status.code(),Some(2));
    let execution=ReadOnlyFile::open(&receipt.parent().unwrap().join("execution.json")).unwrap();
    assert_eq!(execution.json().unwrap()["error"],"provided_key_content_changed");
    assert!(!output.exists());
    assert_eq!(hash(source), tamper["source"]["sha256"]);
    let result = json!({"schema":"mixtape.controlled-key-cover-roundtrip.v1","status":"PASS","cases":results,"key_changed_before_apply":"REFUSED_BEFORE_OUTPUT","native_window_created":false,"formal_library_write":false,"source_authenticity":"unknown"});
    let out = root.join("REAL_FRONTEND_ROUNDTRIP_READBACK.json");
    assert!(!out.exists());
    fs::write(out, serde_json::to_vec_pretty(&result).unwrap()).unwrap();
}
