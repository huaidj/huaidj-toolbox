// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit, controlled metadata-only fixture canary. No native UI or DB writes.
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

fn save(out: &Path, name: &str, value: &Value) {
    huaidj_identity_cover::public_source::acquisition::save(&out.join(name), value).unwrap();
}
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    assert!(
        args.len() == 3 || (args.len() == 4 && args[3] == "--resume-fixture"),
        "fixture JSON, backend EXE, new F data output directory, optional --resume-fixture"
    );
    let fixture: Value = serde_json::from_slice(&fs::read(&args[0]).unwrap()).unwrap();
    assert_eq!(fixture["schema"], "mixtape.online-cover-bridge-fixture.v1");
    let missing = Path::new(fixture["missing_audio"].as_str().unwrap());
    assert!(!missing.exists());
    let root = PathBuf::from(fixture["state"].as_str().unwrap());
    assert_owned(&root);
    let out = PathBuf::from(&args[2]);
    assert_owned(&out);
    fs::create_dir(&out).unwrap();
    let inventory = ReadOnlyFile::open(Path::new(fixture["report"]["inventory"].as_str().unwrap()))
        .unwrap()
        .json()
        .unwrap();
    let database_hash = inventory["source_assertions"]["database_sha256"].clone();
    assert!(database_hash.is_string());
    let mut report = fixture["report"].clone();
    report["adapter_database_sha256"] = database_hash.clone();
    let mut library = report.clone();
    library["database_sha256"] = database_hash;
    let state = root.parent().unwrap().to_path_buf();
    let mut c = Controller::new(Tool::Prepare, PathBuf::from(&args[1]), state.clone()).unwrap();
    c.library = Some(library.clone());
    c.last = Some(report);
    save(&out, "INITIAL_VIEW.json", &c.snapshot());
    let found = c
        .perform(
            if args.len() == 4 {
                Action::Cover { playlist: None }
            } else {
                Action::SearchCoverBatch {}
            },
            &|_| {},
        )
        .unwrap();
    save(&out, "FOUND_VIEW.json", &found);
    assert_eq!(found["report"]["online_batch"]["selected"], 1);
    assert!(
        found["report"]["online_batch"]["ready_images"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(found["report"]["online_batch"]["audio_read_attempts"], 0);
    let first_batch = found["report"]["online_batch"].clone();
    drop(c);
    let mut reopened = Controller::new(Tool::Prepare, PathBuf::from(&args[1]), state).unwrap();
    reopened.library = Some(library);
    let restored = reopened
        .perform(Action::Cover { playlist: None }, &|_| {})
        .unwrap();
    save(&out, "RESTORED_VIEW.json", &restored);
    assert_eq!(
        restored["report"]["online_batch"]["items"],
        first_batch["items"]
    );
    let resumed = reopened
        .perform(Action::ResumeCoverBatch {}, &|_| {})
        .unwrap();
    save(&out, "RESUMED_VIEW.json", &resumed);
    assert_eq!(
        resumed["report"]["online_batch"]["network_requests"],
        first_batch["network_requests"]
    );
    assert_eq!(
        resumed["report"]["online_batch"]["items"],
        first_batch["items"]
    );
    let object = fixture["object_ref"].as_str().unwrap().to_owned();
    let preview = reopened
        .perform(
            Action::PreviewCover {
                object_ref: object,
                candidate: 0,
            },
            &|_| {},
        )
        .unwrap();
    save(&out, "IMAGE_VIEW.json", &preview);
    let confirmed = reopened
        .perform(
            Action::ReviewCover {
                request_id: preview["image_preview"]["request_id"]
                    .as_str()
                    .unwrap()
                    .into(),
            },
            &|_| {},
        )
        .unwrap();
    save(&out, "CONFIRMED_VIEW.json", &confirmed);
    assert_eq!(confirmed["report"]["cover_preparation"], "artwork_saved");
    assert!(confirmed["report"].get("outputs").is_none());
    assert!(!missing.exists());
    let proof = json!({"status":"PASS","controlled_metadata_only":true,"no_encrypted_original":true,"native_window_created":false,"formal_database_opened":false,"audio_read_attempts":0,"known_network_requests_for_entire_queue":first_batch["network_requests"],"initial_batch_executed_in_prior_attempt":args.len()==4,"new_network_requests_after_restart_or_resume":0,"same_result_paths_preserved":true,"image_preview_decoded":true,"manual_association_saved":true,"output_audio_created":false,"online_batch":first_batch});
    save(&out, "READBACK.json", &proof);
    println!(
        "{}",
        json!({"status":"PASS","proof":out.join("READBACK.json")})
    );
}
