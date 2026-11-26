// SPDX-License-Identifier: GPL-3.0-or-later
//! Controlled real backends and generated audio, no native UI or private data.
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_dj_tools::{Action, Controller, Tool};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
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

fn action(v: Value) -> Action {
    serde_json::from_value(v).unwrap()
}
fn call(c: &mut Controller, v: Value) -> Value {
    c.perform(action(v), &|_| {}).unwrap()
}
fn hash(p: &Path) -> Value {
    ReadOnlyFile::open(p).unwrap().fact()["sha256"].clone()
}
fn reopen(backend: &Path, state: &Path, task: &str) -> (Controller, Value) {
    let mut c = Controller::new(Tool::Prepare, backend.to_owned(), state.to_owned()).unwrap();
    let list = call(&mut c, json!({"action":"list_recent"}));
    let rows = list["recent"]["entries"].as_array().unwrap();
    let row = rows.iter().find(|r| r["task"] == task).unwrap();
    let view = call(&mut c, json!({"action":"open_recent","id":row["id"]}));
    assert_eq!(view["report"]["recent_opened"]["verified"], true);
    assert!(view["provided_key"].is_null());
    (c, view)
}
#[test]
#[ignore = "explicit generated fixtures, backend pin and F-drive test directory required"]
fn saved_conversion_scan_and_cover_survive_restarts_and_preserve_originals() {
    let pin =
        ReadOnlyFile::open(Path::new(&std::env::var("MIXTAPE_RECENT_CASES").unwrap())).unwrap();
    let q = pin.json().unwrap();
    assert_eq!(q["schema"], "mixtape.controlled-recent-cases.v1");
    assert_eq!(q["private_audio"], false);
    let root = PathBuf::from(q["owned_workdir"].as_str().unwrap());
    assert_owned(&root);
    let backend = PathBuf::from(q["backend"]["path"].as_str().unwrap());
    assert_eq!(hash(&backend), q["backend"]["sha256"]);
    let ordinary = PathBuf::from(q["ordinary"]["path"].as_str().unwrap());
    let ncm = PathBuf::from(q["ncm"]["path"].as_str().unwrap());
    let encrypted = PathBuf::from(q["encrypted"]["path"].as_str().unwrap());
    let key = PathBuf::from(q["key"]["path"].as_str().unwrap());
    for field in ["ordinary", "ncm", "encrypted", "key"] {
        assert_eq!(
            hash(Path::new(q[field]["path"].as_str().unwrap())),
            q[field]["sha256"]
        );
    }
    let mut results = vec![];
    // Completed conversions retain their exact exported files after restart.
    let state = root.join("conversion");
    assert!(!state.exists());
    let mut c = Controller::new(Tool::Prepare, backend.clone(), state.clone()).unwrap();
    call(&mut c, json!({"action":"add_files","paths":[ordinary]}));
    let finished = call(
        &mut c,
        json!({"action":"convert","selected":[0],"preset":"Original"}),
    );
    assert_eq!(finished["report"]["outputs"].as_array().unwrap().len(), 1);
    let (_, opened) = reopen(&backend, &state, "convert");
    assert_eq!(opened["report"]["outputs"], finished["report"]["outputs"]);
    assert!(opened["report"]["recent_opened"]["continuation"].is_null());
    results.push(json!({"case":"completed_conversion","view":opened}));
    // An old release's local report and export receipt can be found without
    // rebuilding its history. Retain the new journal as an archived test file.
    fs::rename(state.join("最近处理"), state.join("retained-new-journal")).unwrap();
    let (_, legacy) = reopen(&backend, &state, "convert");
    assert_eq!(legacy["report"]["outputs"], finished["report"]["outputs"]);
    results.push(json!({"case":"legacy_local_import","view":legacy}));
    // Cancellation before apply remains a reviewable preview, no music output
    // is made by opening it; explicit continue creates the owned new copy.
    let state = root.join("stopped-conversion");
    let mut c = Controller::new(Tool::Prepare, backend.clone(), state.clone()).unwrap();
    call(&mut c, json!({"action":"add_files","paths":[ordinary]}));
    let cancel = c.cancel.clone();
    let stopped = c
        .perform(
            action(json!({"action":"convert","selected":[0],"preset":"Original"})),
            &|_| {
                cancel.store(true, Ordering::SeqCst);
            },
        )
        .unwrap();
    assert_eq!(stopped["report"]["status"], "cancelled_before_apply");
    let (mut resumed, opened) = reopen(&backend, &state, "convert");
    assert!(opened["report"]["outputs"].is_null());
    assert_eq!(
        opened["report"]["recent_opened"]["continuation"],
        "convert_preview"
    );
    let finished = call(&mut resumed, json!({"action":"continue_recent"}));
    assert_eq!(finished["report"]["outputs"].as_array().unwrap().len(), 1);
    results.push(
        json!({"case":"stopped_preview_explicit_continue","opened":opened,"finished":finished}),
    );
    // A missing-key partial scan reopens as partial. Adding an explicit key
    // measures the remaining encrypted song while replaying the valid result.
    let state = root.join("partial-scan");
    let mut c = Controller::new(Tool::Prepare, backend.clone(), state.clone()).unwrap();
    call(
        &mut c,
        json!({"action":"add_files","paths":[ordinary,encrypted]}),
    );
    let partial = call(&mut c, json!({"action":"scan_files","selected":[0,1]}));
    assert_eq!(partial["report"]["result"]["status"], "partial");
    let (mut resumed, opened) = reopen(&backend, &state, "localcheck");
    assert_eq!(opened["report"]["result"]["status"], "partial");
    assert_eq!(opened["files"].as_array().unwrap().len(), 2);
    call(
        &mut resumed,
        json!({"action":"set_key","kind":"file","path":key}),
    );
    let measured = call(&mut resumed, json!({"action":"continue_recent"}));
    assert_eq!(measured["report"]["result"]["status"], "completed");
    assert_eq!(measured["report"]["result"]["fresh_scanner_batches"], 1);
    assert_eq!(measured["report"]["result"]["cache_reused"], 1);
    results.push(json!({"case":"partial_scan_cache_continue","partial":partial,"opened":opened,"finished":measured}));
    // Local cover review and saved preview survive two distinct restarts.
    let state = root.join("ncm-cover");
    let mut c = Controller::new(Tool::Prepare, backend.clone(), state.clone()).unwrap();
    call(&mut c, json!({"action":"add_files","paths":[ncm]}));
    call(&mut c, json!({"action":"read_file_covers","selected":[0]}));
    let (mut resumed, opened) = reopen(&backend, &state, "filecovers");
    assert_eq!(
        opened["report"]["items"][0]["inspection_stage"],
        "ncm_header_only"
    );
    let image = call(&mut resumed, json!({"action":"preview_file_cover","key":0}));
    call(
        &mut resumed,
        json!({"action":"review_file_cover","request_id":image["image_preview"]["request_id"]}),
    );
    let (mut resumed, preview) = reopen(&backend, &state, "filecovers");
    assert_eq!(preview["report"]["cover_preparation"], "preview");
    assert!(preview["image_preview"]["url"]
        .as_str()
        .unwrap()
        .starts_with("data:image/"));
    let finished = call(
        &mut resumed,
        json!({"action":"apply_file_cover","preview_sha256":preview["report"]["preview_sha256"]}),
    );
    assert_eq!(finished["report"]["outputs"].as_array().unwrap().len(), 1);
    results.push(json!({"case":"ncm_cover_review_and_copy_restarts","opened":opened,"preview":preview,"finished":finished}));
    // Reopening never restores a secret selection. Direct ApplyFileCover also
    // refuses without a freshly provided key, not just the Continue shortcut.
    let state = root.join("keyed-cover");
    let mut c = Controller::new(Tool::Prepare, backend.clone(), state.clone()).unwrap();
    call(&mut c, json!({"action":"add_files","paths":[encrypted]}));
    call(&mut c, json!({"action":"set_key","kind":"file","path":key}));
    call(&mut c, json!({"action":"read_file_covers","selected":[0]}));
    let image = call(&mut c, json!({"action":"preview_file_cover","key":0}));
    call(
        &mut c,
        json!({"action":"review_file_cover","request_id":image["image_preview"]["request_id"]}),
    );
    let (mut resumed, preview) = reopen(&backend, &state, "filecovers");
    let refused=resumed.perform(action(json!({"action":"apply_file_cover","preview_sha256":preview["report"]["preview_sha256"]})),&|_|{}).unwrap_err();
    assert!(refused.contains("重新提供"));
    assert!(!Path::new(preview["report"]["preview"].as_str().unwrap())
        .join("execution-receipt.json")
        .exists());
    call(
        &mut resumed,
        json!({"action":"set_key","kind":"file","path":key}),
    );
    let finished = call(
        &mut resumed,
        json!({"action":"apply_file_cover","preview_sha256":preview["report"]["preview_sha256"]}),
    );
    assert_eq!(finished["report"]["outputs"].as_array().unwrap().len(), 1);
    results.push(json!({"case":"key_not_restored_and_apply_guarded","refused":refused,"preview":preview,"finished":finished}));
    for field in ["ordinary", "ncm", "encrypted", "key"] {
        assert_eq!(
            hash(Path::new(q[field]["path"].as_str().unwrap())),
            q[field]["sha256"]
        );
    }
    pin.check().unwrap();
    fs::write(root.join("REAL_RECENT_ROUNDTRIP_READBACK.json"),serde_json::to_vec_pretty(&json!({"status":"PASS","cases":results,"source_write":false,"rb_write":false,"native_window_created":false})).unwrap()).unwrap();
}
