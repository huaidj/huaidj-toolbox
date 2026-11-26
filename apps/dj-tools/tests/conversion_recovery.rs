// SPDX-License-Identifier: GPL-3.0-or-later
//! Real controlled CLI conversions and saved-receipt retries, data-drive only.
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_dj_tools::{Action, Controller, Tool};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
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
    let name = v["action"].clone();
    c.perform(action(v), &|_| {})
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}
fn hash(p: &Path) -> Value {
    ReadOnlyFile::open(p).unwrap().fact()["sha256"].clone()
}
fn open(backend: &Path, state: &Path) -> (Controller, Value) {
    let mut c = Controller::new(Tool::Prepare, backend.to_owned(), state.to_owned()).unwrap();
    let list = call(&mut c, json!({"action":"list_recent"}));
    let id = list["recent"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["task"] == "convert")
        .unwrap()["id"]
        .clone();
    let view = call(&mut c, json!({"action":"open_recent","id":id}));
    assert!(view["provided_key"].is_null());
    (c, view)
}
fn add(c: &mut Controller, sources: &[&Path]) {
    call(c, json!({"action":"add_files","paths":sources}));
}
#[test]
#[ignore = "explicit pinned backend, generated inputs and F-drive output directory required"]
fn failed_partial_and_old_converter_tasks_retry_only_unfinished_sources() {
    let pin = ReadOnlyFile::open(Path::new(
        &std::env::var("MIXTAPE_CONVERSION_RECOVERY_CASES").unwrap(),
    ))
    .unwrap();
    let q = pin.json().unwrap();
    assert_eq!(q["schema"], "mixtape.controlled-conversion-recovery.v1");
    assert_eq!(q["private_audio"], false);
    let root = PathBuf::from(q["owned_workdir"].as_str().unwrap());
    assert_owned(&root);
    let backend = PathBuf::from(q["backend"]["path"].as_str().unwrap());
    assert_eq!(hash(&backend), q["backend"]["sha256"]);
    let ordinary = PathBuf::from(q["ordinary"]["path"].as_str().unwrap());
    let encrypted = PathBuf::from(q["encrypted"]["path"].as_str().unwrap());
    let key = PathBuf::from(q["key"]["path"].as_str().unwrap());
    let mut results = vec![];
    for field in ["ordinary", "encrypted", "key"] {
        assert_eq!(
            hash(Path::new(q[field]["path"].as_str().unwrap())),
            q[field]["sha256"]
        );
    }
    // An exit-3 conversion is represented as failed, with actual receipts. It
    // cannot masquerade as a preview, and can be retried after explicit key input.
    let state = root.join("failed-only");
    assert!(!state.exists());
    let mut c = Controller::new(Tool::Prepare, backend.clone(), state.clone()).unwrap();
    add(&mut c, &[&encrypted]);
    let failed = call(
        &mut c,
        json!({"action":"convert","selected":[0],"preset":"Original"}),
    );
    assert_eq!(failed["report"]["status"], "failed");
    assert_eq!(failed["report"]["adapter_exit_code"], 3);
    assert_eq!(failed["report"]["conversion_summary"]["success"], 0);
    assert_eq!(failed["report"]["conversion_remaining"], 1);
    assert_eq!(failed["report"]["outputs"], json!([]));
    assert_eq!(
        failed["report"]["recent_opened"]["continuation"],
        "convert_incomplete"
    );
    let (mut c, opened) = open(&backend, &state);
    assert_eq!(opened["report"]["status"], "failed");
    call(&mut c, json!({"action":"set_key","kind":"file","path":key}));
    let finished = call(&mut c, json!({"action":"continue_recent"}));
    assert_eq!(finished["report"]["status"], "completed");
    assert_eq!(finished["report"]["outputs"].as_array().unwrap().len(), 1);
    results.push(json!({"case":"failed_only_reopen_key_retry","failed":failed,"opened":opened,"finished":finished}));
    // Keep the ordinary song's exact output location/hash while a second song
    // fails once more, then succeeds. Every new batch contains only that song.
    let state = root.join("partial-multiple-attempts");
    let mut c = Controller::new(Tool::Prepare, backend.clone(), state.clone()).unwrap();
    add(&mut c, &[&ordinary, &encrypted]);
    let partial = call(
        &mut c,
        json!({"action":"convert","selected":[0,1],"preset":"Original"}),
    );
    assert_eq!(partial["report"]["status"], "partial");
    assert_eq!(partial["report"]["conversion_summary"]["success"], 1);
    let retained = partial["report"]["outputs"][0].clone();
    let retained_path = PathBuf::from(retained["output"]["path"].as_str().unwrap());
    let first_id = partial["reopened_task"].clone();
    let again = call(&mut c, json!({"action":"continue_recent"}));
    assert_eq!(again["report"]["status"], "partial");
    assert_eq!(again["report"]["conversion_summary"]["total"], 2);
    assert_eq!(again["report"]["conversion_summary"]["success"], 1);
    assert_eq!(
        again["report"]["result"]["items"].as_array().unwrap().len(),
        1
    );
    assert_eq!(again["report"]["outputs"], json!([retained.clone()]));
    assert_eq!(hash(&retained_path), retained["output"]["sha256"]);
    let (mut c, reopened) = open(&backend, &state);
    assert_eq!(reopened["report"]["conversion_remaining"], 1);
    call(&mut c, json!({"action":"set_key","kind":"file","path":key}));
    let finished = call(&mut c, json!({"action":"continue_recent"}));
    assert_eq!(finished["report"]["status"], "completed");
    assert_eq!(finished["report"]["conversion_summary"]["total"], 2);
    assert_eq!(finished["report"]["conversion_summary"]["success"], 2);
    assert_eq!(
        finished["report"]["result"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        finished["report"]["result"]["items"][0]["source"]["path"],
        json!(encrypted)
    );
    assert_eq!(finished["report"]["outputs"][0], retained);
    assert_eq!(hash(&retained_path), retained["output"]["sha256"]);
    let original = call(&mut c, json!({"action":"open_recent","id":first_id}));
    assert_eq!(original["report"]["status"], "completed");
    assert_eq!(original["report"]["outputs"], finished["report"]["outputs"]);
    assert!(original["report"]["recent_opened"]["continuation"].is_null());
    results.push(json!({"case":"partial_retries_keep_success_and_do_not_repeat_audio","partial":partial,"second_failure":again,"reopened":reopened,"finished":finished,"old_id":original}));
    // A genuinely old frontend leaves its preview after an exit-3 apply. Opening
    // it in the new controller reads the real execution without running audio.
    let state = root.join("old-exit-three");
    let frontend = PathBuf::from(q["legacy_frontend"]["path"].as_str().unwrap());
    assert_eq!(hash(&frontend), q["legacy_frontend"]["sha256"]);
    let request = root.join("legacy-request.json");
    fs::write(&request,serde_json::to_vec(&json!({"schema":"mixtape.dj-headless-actions.v1","backend":backend,"backend_sha256":q["backend"]["sha256"],"state_root":state,"actions":[{"action":"add_files","paths":[encrypted]},{"action":"convert","selected":[0],"preset":"Original"}]})).unwrap()).unwrap();
    let mut command = Command::new(frontend);
    command.args(["--run-actions", request.to_str().unwrap(), "--json"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let old = command.output().unwrap();
    assert_eq!(old.status.code(), Some(3));
    let (mut c, opened) = open(&backend, &state);
    assert_eq!(opened["report"]["status"], "failed");
    assert_eq!(opened["report"]["conversion_items"][0]["state"], "failed");
    call(&mut c, json!({"action":"set_key","kind":"file","path":key}));
    let finished = call(&mut c, json!({"action":"continue_recent"}));
    assert_eq!(finished["report"]["status"], "completed");
    results.push(json!({"case":"old_exit_three_preview_recovers_actual_execution","opened":opened,"finished":finished}));
    // Controlled negative output/source copies. Never modify immutable fixtures
    // or the accepted outputs above. Reopening refuses before another task starts.
    let state = root.join("damaged-retained-output");
    let mut c = Controller::new(Tool::Prepare, backend.clone(), state.clone()).unwrap();
    add(&mut c, &[&ordinary, &encrypted]);
    let partial = call(
        &mut c,
        json!({"action":"convert","selected":[0,1],"preset":"Original"}),
    );
    let out = PathBuf::from(
        partial["report"]["outputs"][0]["output"]["path"]
            .as_str()
            .unwrap(),
    );
    assert!(out.starts_with(&state));
    fs::write(&out, b"owned negative output mutation").unwrap();
    let before = fs::read_dir(&c.output).unwrap().count();
    let refused = c
        .perform(action(json!({"action":"continue_recent"})), &|_| {})
        .unwrap_err();
    assert!(refused.contains("变化") || refused.contains("drift"));
    assert_eq!(fs::read_dir(&c.output).unwrap().count(), before);
    results.push(json!({"case":"changed_success_output_refuses_before_retry","refused":refused,"new_task_created":false}));
    let state = root.join("damaged-original");
    fs::create_dir_all(&state).unwrap();
    let clone = state.join("owned-source.mflac");
    fs::copy(&encrypted, &clone).unwrap();
    let mut c = Controller::new(Tool::Prepare, backend.clone(), state.clone()).unwrap();
    add(&mut c, &[&clone]);
    call(
        &mut c,
        json!({"action":"convert","selected":[0],"preset":"Original"}),
    );
    fs::write(&clone, b"owned negative original mutation").unwrap();
    let before = fs::read_dir(&c.output).unwrap().count();
    let refused = c
        .perform(action(json!({"action":"continue_recent"})), &|_| {})
        .unwrap_err();
    assert_eq!(fs::read_dir(&c.output).unwrap().count(), before);
    results.push(json!({"case":"changed_owned_source_refuses_before_retry","refused":refused,"new_task_created":false}));
    for field in ["ordinary", "encrypted", "key"] {
        assert_eq!(
            hash(Path::new(q[field]["path"].as_str().unwrap())),
            q[field]["sha256"]
        );
    }
    pin.check().unwrap();
    fs::write(root.join("REAL_CONVERSION_RECOVERY_READBACK.json"),serde_json::to_vec_pretty(&json!({"status":"PASS","cases":results,"original_generated_inputs_unchanged":true,"source_write":false,"rb_write":false,"native_window_created":false})).unwrap()).unwrap();
}
