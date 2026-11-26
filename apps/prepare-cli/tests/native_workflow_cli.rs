//! Opt-in execution of the exact native request mapper, without creating a window.
use huaidj_prepare_cli::{
    desktop::{self, workflows as ui},
    guided,
};
use serde_json::{json, Value};
use std::os::windows::process::CommandExt;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
fn read(p: &Path) -> Value {
    serde_json::from_slice(&fs::read(p).unwrap()).unwrap()
}
fn hash(p: &Path) -> String {
    huaidj_batch_workflow::file_hash(p).unwrap()
}
fn run(f: &Value, label: &str, op: &str, root: &Path, opts: Vec<String>, expected: i32) -> Value {
    let exe = Path::new(f["exe"]["path"].as_str().unwrap());
    assert_eq!(hash(exe), f["exe"]["sha256"].as_str().unwrap());
    let mut args = vec![
        "guided".into(),
        op.into(),
        "--workdir".into(),
        root.to_string_lossy().into_owned(),
        "--json".into(),
    ];
    args.extend(opts);
    let mut child = Command::new(exe)
        .args(&args)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut raw = vec![];
    child
        .stdout
        .take()
        .unwrap()
        .take(64 * 1024 * 1024 + 1)
        .read_to_end(&mut raw)
        .unwrap();
    assert!(raw.len() <= 64 * 1024 * 1024);
    let exit = child.wait().unwrap().code().unwrap();
    let v: Value = serde_json::from_slice(&raw).unwrap();
    let log = Path::new(f["evidence"].as_str().unwrap());
    fs::write(
        log.join(format!("{label}.json")),
        serde_json::to_vec_pretty(&json!({"args":args,"exit":exit,"result":v,"exe":f["exe"]}))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(exit, expected, "{label}: {}", v["error"]);
    v
}
fn options(kv: &[(&str, &str)]) -> Vec<String> {
    kv.iter()
        .flat_map(|(k, v)| [k.to_string(), v.to_string()])
        .collect()
}
fn scope(f: &Value, label: &str, op: &str, root: &Path, v: &Value, r: ui::Range) -> Value {
    let field = if op == "history-scope" {
        "history_session"
    } else {
        "quality_session"
    };
    let mut args = options(&[("--run", v[field].as_str().unwrap())]);
    args.extend(ui::scope_args(&r));
    run(f, label, op, root, args, 0)
}
#[test]
#[ignore = "explicit pinned own-domain fixture; background CLI only, no native GUI"]
fn native_mapper_saved_scopes_progress_and_recovery_use_shared_services() {
    let fixture = PathBuf::from(std::env::var("MIXTAPE_NATIVE_FIXTURE").unwrap());
    let f = read(&fixture);
    let root = Path::new(f["root"].as_str().unwrap());
    let evidence = Path::new(f["evidence"].as_str().unwrap());
    for pin in f["inputs"].as_array().unwrap() {
        assert_eq!(
            hash(Path::new(pin["path"].as_str().unwrap())),
            pin["sha256"].as_str().unwrap()
        );
    }
    let h = run(
        &f,
        "history-open",
        "history",
        root,
        options(&[
            ("--inventory", f["inventory"].as_str().unwrap()),
            ("--coverage-audit", f["audit"].as_str().unwrap()),
            ("--artwork-root", f["artwork_root"].as_str().unwrap()),
        ]),
        0,
    );
    assert_eq!(ui::rows(&h).unwrap().len(), 5289);
    assert_eq!(ui::whole_count(&h), 5289);
    let mut h = scope(
        &f,
        "history-playlist",
        "history-scope",
        root,
        &h,
        ui::Range::Playlist("1181327174".into()),
    );
    assert_eq!(ui::rows(&h).unwrap().len(), 763);
    let target = "268074626";
    let source = "230651375";
    run(
        &f,
        "exact-existing-image",
        "history-candidate",
        root,
        options(&[
            ("--run", h["history_session"].as_str().unwrap()),
            ("--track-id", target),
            ("--candidate", source),
        ]),
        0,
    );
    let statement="已查看 LUMEN/AMOR SATYR 来源图；只按相同音频 ID/UUID/SHA 用于隔离库 source_image，发行/front 未认证。";
    h = run(
        &f,
        "saved-review",
        "history-review",
        root,
        options(&[
            ("--run", h["history_session"].as_str().unwrap()),
            ("--track-id", target),
            ("--candidate", source),
            ("--decision", "correct"),
            ("--role", "source_image"),
            ("--review", statement),
        ]),
        0,
    );
    let reopened = run(
        &f,
        "saved-review-open",
        "status",
        root,
        options(&[("--run", h["history_session"].as_str().unwrap())]),
        0,
    );
    assert_eq!(
        desktop::selected_session(&reopened, None),
        Some(PathBuf::from(h["history_session"].as_str().unwrap()))
    );
    assert!(
        desktop::read_session_actions(Path::new(h["history_session"].as_str().unwrap())).status
    );
    let mixed = scope(
        &f,
        "history-mixed",
        "history-scope",
        root,
        &h,
        ui::Range::Playlist("170186521".into()),
    );
    let rows = ui::rows(&mixed).unwrap();
    assert_eq!(rows.len(), 254);
    assert_eq!(mixed["outside_scope_decisions"], 1);
    assert!(ui::execution_args(&mixed, &ui::Range::All, &rows, &[], false, true).is_err());
    assert!(ui::execution_args(
        &mixed,
        &ui::Range::Playlist("170186521".into()),
        &rows,
        &[],
        true,
        true
    )
    .is_err());
    let mut args = options(&[("--run", mixed["history_session"].as_str().unwrap())]);
    args.extend(
        ui::execution_args(
            &mixed,
            &ui::Range::Playlist("170186521".into()),
            &rows,
            &[],
            false,
            true,
        )
        .unwrap(),
    );
    let blocked = run(&f, "outside-correct-held", "history-preview", root, args, 0);
    assert_eq!(blocked["eligible"], 0);
    h = scope(
        &f,
        "history-return",
        "history-scope",
        root,
        &mixed,
        ui::Range::Playlist("1181327174".into()),
    );
    assert_eq!(h["decisions"][0]["decision"], "correct");
    let rows = ui::rows(&h).unwrap();
    let chosen = rows.iter().position(|r| r["track_id"] == target).unwrap();
    let mut args = options(&[("--run", h["history_session"].as_str().unwrap())]);
    args.extend(
        ui::execution_args(
            &h,
            &ui::Range::Playlist("1181327174".into()),
            &rows,
            &[chosen],
            false,
            true,
        )
        .unwrap(),
    );
    let preview = run(&f, "exact-saved-preview", "history-preview", root, args, 0);
    assert_eq!(preview["eligible"], 1);
    let dir = Path::new(preview["preview"].as_str().unwrap());
    run(
        &f,
        "cancel-preview",
        "cancel",
        root,
        options(&[("--run", dir.to_str().unwrap())]),
        0,
    );
    let cancelled = run(
        &f,
        "cancel-before-apply",
        "apply",
        root,
        options(&[
            ("--preview", dir.to_str().unwrap()),
            ("--review", statement),
            ("--role", "source_image"),
        ]),
        5,
    );
    assert_eq!(cancelled["result"]["completed"], 0);
    let receipt = read(&dir.join("preview-receipt.json"));
    let new_root = root.join("would-be-new-root");
    let actual = ui::recovery_root(dir, &receipt, &new_root).unwrap();
    assert_eq!(actual, root);
    assert!(!new_root.exists());
    let resumed = run(
        &f,
        "cover-native-resume",
        "resume",
        &actual,
        options(&[("--run", dir.to_str().unwrap())]),
        4,
    );
    assert_eq!(resumed["result"]["completed"], 1);
    let resumed_dir = desktop::selected_session(&resumed, None).unwrap();
    let verified = run(
        &f,
        "cover-resume-status",
        "status",
        root,
        options(&[("--run", resumed_dir.to_str().unwrap())]),
        0,
    );
    assert_eq!(verified["status"], "verified_isolated_only");
    let restored = run(
        &f,
        "cover-complete-restore",
        "restore",
        root,
        options(&[("--run", resumed_dir.to_str().unwrap())]),
        0,
    );
    assert_eq!(restored["whole_database_logical_restored"], true);
    let q = run(
        &f,
        "quality-open",
        "quality",
        root,
        options(&[
            ("--inventory", f["inventory"].as_str().unwrap()),
            ("--coverage-audit", f["audit"].as_str().unwrap()),
            ("--cache", f["historical"].as_str().unwrap()),
        ]),
        0,
    );
    let q = scope(
        &f,
        "quality-playlist",
        "quality-scope",
        root,
        &q,
        ui::Range::Playlist("1181327174".into()),
    );
    let rows = ui::rows(&q).unwrap();
    assert_eq!(rows.len(), 763);
    let at = rows.iter().position(|r| r["track_id"] == target).unwrap();
    assert!(ui::execution_args(&q, &ui::Range::Selected, &rows, &[], false, false).is_err());
    let mut args = options(&[
        ("--run", q["quality_session"].as_str().unwrap()),
        ("--cache", f["historical"].as_str().unwrap()),
    ]);
    args.extend(
        ui::execution_args(
            &q,
            &ui::Range::Playlist("1181327174".into()),
            &rows,
            &[at],
            false,
            false,
        )
        .unwrap(),
    );
    let measured = run(&f, "quality-exact-cache", "quality-scan", root, args, 0);
    assert_eq!(measured["result"]["fresh_scanner_batches"], 0);
    assert_eq!(measured["result"]["cache_reused"], 1);
    let scan = Path::new(measured["quality_session"].as_str().unwrap());
    let before = fs::read_dir(scan).unwrap().count();
    let observed = guided::quality_progress_metadata(scan).unwrap();
    assert_eq!(observed["processed_paths"], 1);
    assert_eq!(observed["audio_read_attempts"], 0);
    assert_eq!(observed["verified"], false);
    assert_eq!(fs::read_dir(scan).unwrap().count(), before);
    let terminal = run(
        &f,
        "quality-status",
        "status",
        root,
        options(&[("--run", scan.to_str().unwrap())]),
        0,
    );
    assert_eq!(terminal["verified"], true);
    assert_eq!(
        desktop::selected_session(&terminal, None),
        Some(scan.into())
    );
    let mut rows = ui::rows(&terminal).unwrap();
    let identities=rows.iter().map(|r|json!({"object_ref":r["object_ref"],"track_id":r["track_id"],"uuid":r["uuid"],"manual_rating":r["manual_rating"],"notes":r["notes"]})).collect::<Vec<_>>();
    ui::merge_progress(&mut rows, &observed);
    assert_eq!(identities,rows.iter().map(|r|json!({"object_ref":r["object_ref"],"track_id":r["track_id"],"uuid":r["uuid"],"manual_rating":r["manual_rating"],"notes":r["notes"]})).collect::<Vec<_>>());
    let moved = root.join("quality-new-workroot");
    fs::create_dir(&moved).unwrap();
    let actual = ui::recovery_root(
        scan,
        &json!({"schema":"mixtape.quality-session.v1"}),
        &moved,
    )
    .unwrap();
    let recovered = run(
        &f,
        "quality-native-newroot",
        "resume",
        &actual,
        options(&[("--run", scan.to_str().unwrap())]),
        0,
    );
    assert_eq!(recovered["result"]["fresh_scanner_batches"], 0);
    assert_eq!(recovered["result"]["cache_reused"], 1);
    let cancelled_scan = Path::new(f["cancelled_quality"].as_str().unwrap());
    let cancel_before = fs::read_dir(cancelled_scan).unwrap().count();
    let p = guided::quality_progress_metadata(cancelled_scan).unwrap();
    assert_eq!(p["task_state"], "cancelled");
    assert_eq!(p["processed_paths"], 16);
    assert_eq!(p["pending_paths"], 48);
    assert_eq!(fs::read_dir(cancelled_scan).unwrap().count(), cancel_before);
    for pin in f["inputs"].as_array().unwrap() {
        assert_eq!(
            hash(Path::new(pin["path"].as_str().unwrap())),
            pin["sha256"].as_str().unwrap()
        );
    }
    fs::write(evidence.join("NATIVE_REQUEST_READBACK.json"),serde_json::to_vec_pretty(&json!({"version":desktop::VERSION,"backend":f["exe"],"same_native_mapper":true,"shared_services_actual_cli":true,"whole_cover_rows":5289,"mixed_cover_rows":254,"playlist_rows":763,"scope_decisions_preserved":true,"outside_scope_correct_held":true,"missing_selection_and_search_only_rejected":true,"cover_same_root_resume_completed":1,"whole_logical_restore":true,"quality_fresh_batches":0,"quality_cache_reused":1,"new_workroot_cache_reused":1,"progress_metadata_only":true,"observer_writes":0,"cancelled_checkpoint_processed":16,"cancelled_checkpoint_pending":48,"manual_fields_unchanged":true,"formal_database_write":false,"native_window_created":false,"native_GUI_UAT":"NOT_RUN"})).unwrap()).unwrap();
}
