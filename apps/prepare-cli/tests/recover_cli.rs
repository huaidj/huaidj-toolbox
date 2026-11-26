use huaidj_identity_cover::source_index::*;
use huaidj_identity_cover::*;
#[path = "../../../crates/identity-cover/tests/common/mod.rs"]
mod target_fixture;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};
fn root() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!(
        "recover-cli-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&p).unwrap();
    p
}
fn run(p: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_HuaiDJPrepare"))
        .current_dir(p)
        .args(args)
        .output()
        .unwrap()
}
fn stdout(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).expect("stdout must be one JSON value")
}
fn write(p: &Path, v: &impl serde::Serialize) {
    fs::write(p, serde_json::to_vec_pretty(v).unwrap()).unwrap();
}
fn plan(p: &Path) -> RecoveryPlan {
    let original = include_bytes!("../../../fixtures/history/synthetic-v2/original.ncm");
    fs::write(p.join("original.ncm"), original).unwrap();
    let s = inspect_path(&p.join("original.ncm"), 1048576).unwrap();
    let t = ExistingTrack {
        track_id: "101".into(),
        uuid: "uuid101".into(),
        path: "renamed.wav".into(),
        metadata: Metadata {
            title: Some("<script>alert(1)</script> ' & DJ".into()),
            ..s.metadata.clone()
        },
        rating: Some(5),
        cue_fingerprint: "cue".into(),
        playlist_fingerprint: "playlist".into(),
        ..Default::default()
    };
    plan_recovery(&[s], &[t], &[])
}
#[test]
fn help_capabilities_apply_unknown_flags_json_and_exit() {
    let p = root();
    let o = run(&p, &["capabilities", "--json"]);
    assert_eq!(o.status.code(), Some(0));
    let v = stdout(&o);
    assert_eq!(v["network"], "not_run");
    assert_eq!(v["write_backend"], "unsupported_backend");
    let o = run(&p, &["covers", "recover", "apply"]);
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(stdout(&o)["changed_count"], 0);
    let o = run(
        &p,
        &["covers", "recover", "scan", "--database", "master.db"],
    );
    assert_eq!(o.status.code(), Some(2));
    stdout(&o);
    let o = run(&p, &["--help"]);
    assert!(o.status.success());
    assert!(String::from_utf8(o.stdout)
        .unwrap()
        .contains("covers recover"));
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn trailing_json_flag_is_accepted_and_argument_errors_use_family_exit2() {
    let p = root();
    let q = ScanRequest {
        schema: "mixtape.recover-request.v1".into(),
        roots: vec![p.to_str().unwrap().into()],
        files: vec![],
        max_files: 10,
        max_file_bytes: 1024,
        page_size: 1,
        cancel_file: None,
    };
    write(&p.join("request.json"), &q);
    // Family convention: the trailing --json is accepted (and ignored) — Q24/M2.
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "scan",
            "--request",
            "request.json",
            "--out",
            "scan",
            "--json",
        ],
    );
    assert_eq!(o.status.code(), Some(0));
    stdout(&o);
    // Mistyped/odd argument shapes are usage errors and use exit2, not exit3.
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "scan",
            "--request",
            "request.json",
            "--out",
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(stdout(&o)["error"], "invalid_arguments");
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn preview_safe_html_same_candidates_and_modified_plan_rejected() {
    let p = root();
    let mut plan = plan(&p);
    write(&p.join("plan.json"), &plan);
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "preview",
            "--plan",
            "plan.json",
            "--out",
            "preview",
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(stdout(&o)["changed_count"], 0);
    let html = fs::read_to_string(p.join("preview/preview.html")).unwrap();
    assert!(html.contains("&lt;script&gt;"));
    assert!(!html.contains("<script>"));
    assert!(html.contains(&plan.decisions[0].candidates[0].cover_sha256));
    assert!(html.contains("conflicting_candidate"));
    assert!(!html.contains("http://"));
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "preview",
            "--plan",
            "plan.json",
            "--out",
            "preview",
        ],
    );
    assert_eq!(o.status.code(), Some(4));
    plan.decisions[0].candidates[0].cover_sha256 = "b".repeat(64);
    write(&p.join("bad.json"), &plan);
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "preview",
            "--plan",
            "bad.json",
            "--out",
            "bad-preview",
        ],
    );
    assert_eq!(o.status.code(), Some(4));
    assert!(!p.join("bad-preview").exists());
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn scan_no_original_unresolved_plan_and_cancel_stdout_stderr() {
    let p = root();
    let q = ScanRequest {
        schema: "mixtape.recover-request.v1".into(),
        roots: vec![p.to_str().unwrap().into()],
        files: vec![],
        max_files: 100,
        max_file_bytes: 1024,
        page_size: 10,
        cancel_file: None,
    };
    write(&p.join("request.json"), &q);
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "scan",
            "--request",
            "request.json",
            "--out",
            "scan",
        ],
    );
    assert_eq!(o.status.code(), Some(0));
    stdout(&o);
    let snap = json!({"schema":"mixtape.library-snapshot.v1","provenance":"synthetic","app_version":null,"schema_hash":null,"tracks":[ExistingTrack{track_id:"1".into(),..Default::default()}],"lineage":[]});
    write(&p.join("tracks.json"), &snap);
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "plan",
            "--scan",
            "scan/scan.json",
            "--library-snapshot",
            "tracks.json",
            "--out",
            "plan",
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(stdout(&o)["unresolved_count"], 1);
    assert!(!o.stderr.is_empty());
    fs::write(p.join("cancel"), []).unwrap();
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "plan",
            "--scan",
            "scan/scan.json",
            "--library-snapshot",
            "tracks.json",
            "--out",
            "cancelled",
            "--cancel-file",
            "cancel",
        ],
    );
    assert_eq!(o.status.code(), Some(130));
    assert_eq!(stdout(&o)["changed_count"], 0);
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn dangerous_unknown_request_field_rejected_without_secret_echo() {
    let p = root();
    let v = json!({"schema":"mixtape.recover-request.v1","roots":[],"files":[],"max_files":1,"max_file_bytes":100,"page_size":1,"cancel_file":null,"key":"DO_NOT_ECHO"});
    write(&p.join("bad.json"), &v);
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "scan",
            "--request",
            "bad.json",
            "--out",
            "output",
        ],
    );
    assert_eq!(o.status.code(), Some(3));
    assert!(!String::from_utf8(o.stdout).unwrap().contains("DO_NOT_ECHO"));
    assert!(!String::from_utf8(o.stderr).unwrap().contains("DO_NOT_ECHO"));
    assert!(!p.join("output").exists());
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn changed_source_between_scan_and_plan_is_conflict() {
    let p = root();
    let original = include_bytes!("../../../fixtures/history/synthetic-v2/original.ncm");
    fs::write(p.join("original.ncm"), original).unwrap();
    let q = ScanRequest {
        schema: "mixtape.recover-request.v1".into(),
        roots: vec![p.to_str().unwrap().into()],
        files: vec![SourceEntry {
            path: p.join("original.ncm").to_str().unwrap().into(),
            expected_prefix_sha256: None,
            expected_file_identity: None,
        }],
        max_files: 10,
        max_file_bytes: 1048576,
        page_size: 1,
        cancel_file: None,
    };
    write(&p.join("request.json"), &q);
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "scan",
            "--request",
            "request.json",
            "--out",
            "scan",
        ],
    );
    assert_eq!(o.status.code(), Some(0));
    let mut modified = original.to_vec();
    modified[14] ^= 1;
    fs::write(p.join("original.ncm"), modified).unwrap();
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "plan",
            "--scan",
            "scan/scan.json",
            "--library-snapshot",
            "tracks.json",
            "--out",
            "plan",
        ],
    );
    assert_eq!(o.status.code(), Some(4));
    assert_eq!(stdout(&o)["status"], "changed_source");
    assert!(!p.join("plan").exists());
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn partial_preview_returns_130_and_exposes_unprocessed_scope() {
    let p = root();
    let initial = plan(&p);
    let sources = initial.matching_sources.clone();
    let mut tracks = initial.matching_tracks.clone();
    for id in ["102", "103"] {
        let mut t = tracks[0].clone();
        t.track_id = id.into();
        t.path = id.into();
        tracks.push(t);
    }
    let mut n = 0;
    let mut partial = plan_recovery_with_cancel(&sources, &tracks, &[], || {
        n += 1;
        n > 1
    });
    partial.scope_count = 3;
    partial.unprocessed_count = 2;
    partial.complete = false;
    seal_plan(&mut partial);
    write(&p.join("partial.json"), &partial);
    if let Ok(output) = std::env::var("RECOVER_PARTIAL_FIXTURE") {
        use std::io::Write;
        let output = PathBuf::from(output);
        local_absolute(&output).unwrap();
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        assert!(output.starts_with(workspace));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)
            .unwrap();
        file.write_all(&serde_json::to_vec_pretty(&partial).unwrap())
            .unwrap();
    }
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "preview",
            "--plan",
            "partial.json",
            "--out",
            "preview",
        ],
    );
    assert_eq!(o.status.code(), Some(130));
    let v = stdout(&o);
    assert_eq!(v["status"], "partial_preview");
    assert_eq!(v["complete"], false);
    assert_eq!(v["processed_count"], 1);
    assert_eq!(v["unprocessed_count"], 2);
    assert_eq!(v["scope_count"], 3);
    assert_eq!(v["changed_count"], 0);
    assert!(!o.stderr.is_empty());
    let html = fs::read_to_string(p.join("preview/preview.html")).unwrap();
    assert!(html.contains("complete=false"));
    assert!(html.contains("unprocessed_count=2"));
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn cli_opt_in_full_lineage_and_payload_change_recheck() {
    use huaidj_identity_cover::lineage::*;
    let p = root();
    let original = include_bytes!("../../../fixtures/history/synthetic-v2/original.ncm");
    let source = p.join("source.ncm");
    let target = p.join("renamed.mp3");
    let receipt_path = p.join("receipt.json");
    fs::write(&source, original).unwrap();
    fs::write(&target, b"ID3SYNTHETIC TARGET").unwrap();
    let receipt = ConversionReceipt {
        schema: "mixtape.conversion-lineage.v1".into(),
        source_path: "old/source.ncm".into(),
        target_path: "old/song.mp3".into(),
        source_sha256: huaidj_identity_cover::ncm::sha256(original),
        target_sha256: huaidj_identity_cover::ncm::sha256(b"ID3SYNTHETIC TARGET"),
    };
    write(&receipt_path, &receipt);
    let q = ScanRequest {
        schema: "mixtape.recover-request.v1".into(),
        roots: vec![p.to_str().unwrap().into()],
        files: vec![SourceEntry {
            path: source.to_str().unwrap().into(),
            expected_prefix_sha256: None,
            expected_file_identity: None,
        }],
        max_files: 10,
        max_file_bytes: 1048576,
        page_size: 1,
        cancel_file: None,
    };
    write(&p.join("request.json"), &q);
    assert_eq!(
        run(
            &p,
            &[
                "covers",
                "recover",
                "scan",
                "--request",
                "request.json",
                "--out",
                "scan"
            ]
        )
        .status
        .code(),
        Some(0)
    );
    let t = ExistingTrack {
        track_id: "keep-this-ID".into(),
        path: target.to_str().unwrap().into(),
        cue_fingerprint: "keep-cue".into(),
        playlist_fingerprint: "keep-playlist".into(),
        rating: Some(4),
        ..Default::default()
    };
    write(
        &p.join("tracks.json"),
        &json!({"schema":"mixtape.library-snapshot.v1","provenance":"synthetic","app_version":null,"schema_hash":null,"tracks":[t.clone()],"lineage":[]}),
    );
    let l = LineageRequest {
        schema: "mixtape.lineage-verification-request.v1".into(),
        source_roots: vec![p.to_str().unwrap().into()],
        target_roots: vec![p.to_str().unwrap().into()],
        entries: vec![LineageEntry {
            source_path: source.to_str().unwrap().into(),
            target_path: target.to_str().unwrap().into(),
            receipt_path: receipt_path.to_str().unwrap().into(),
            expected_receipt_sha256: huaidj_identity_cover::ncm::sha256(
                &fs::read(&receipt_path).unwrap(),
            ),
        }],
        max_file_bytes: 1048576,
        cancel_file: None,
    };
    write(&p.join("lineage.json"), &l);
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "plan",
            "--scan",
            "scan/scan.json",
            "--library-snapshot",
            "tracks.json",
            "--lineage-request",
            "lineage.json",
            "--out",
            "plan",
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(stdout(&o)["full_lineage_verified_count"], 1);
    let p1: RecoveryPlan =
        serde_json::from_slice(&fs::read(p.join("plan/plan.json")).unwrap()).unwrap();
    assert_eq!(p1.decisions[0].protected_track, t);
    let c = &p1.decisions[0].candidates[0];
    assert_eq!(c.match_class, "verified_lineage");
    assert_eq!(
        c.full_lineage.as_ref().unwrap().source_sha256,
        receipt.source_sha256
    );
    assert!(!p1.decisions[0].write_eligible);
    let mut changed = original.to_vec();
    let at = changed.len() - 1;
    changed[at] ^= 1;
    fs::write(&source, changed).unwrap();
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "preview",
            "--plan",
            "plan/plan.json",
            "--out",
            "preview",
        ],
    );
    assert_eq!(o.status.code(), Some(4));
    assert!(!p.join("preview").exists());
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn resealed_scan_and_plan_identity_forgery_are_rejected() {
    let p = root();
    let original = include_bytes!("../../../fixtures/history/synthetic-v2/original.ncm");
    fs::write(p.join("source.ncm"), original).unwrap();
    let s = inspect_path(&p.join("source.ncm"), 1048576).unwrap();
    let t = ExistingTrack {
        track_id: "preserve-ID".into(),
        metadata: Metadata {
            title: Some("<script>alert(1)</script> ' & DJ".into()),
            ..s.metadata.clone()
        },
        cue_fingerprint: "cue".into(),
        playlist_fingerprint: "playlists".into(),
        rating: Some(4),
        ..Default::default()
    };
    let valid = plan_recovery(std::slice::from_ref(&s), std::slice::from_ref(&t), &[]);
    write(&p.join("valid.json"), &valid);
    assert_eq!(
        run(
            &p,
            &[
                "covers",
                "recover",
                "preview",
                "--plan",
                "valid.json",
                "--out",
                "valid"
            ]
        )
        .status
        .code(),
        Some(2)
    );
    for field in [
        "title",
        "artists",
        "music_id",
        "album_id",
        "id_namespace",
        "match_class",
        "source_path",
    ] {
        let mut v = serde_json::to_value(&valid).unwrap();
        let c = &mut v["decisions"][0]["candidates"][0];
        match field {
            "artists" => c["source_metadata"][field] = json!(["FORGED"]),
            "match_class" => c[field] = json!("verified_lineage"),
            "source_path" => c[field] = Value::Null,
            _ => c["source_metadata"][field] = json!("FORGED"),
        }
        let mut forged: RecoveryPlan = serde_json::from_value(v).unwrap();
        seal_plan(&mut forged);
        write(&p.join("forged.json"), &forged);
        let o = run(
            &p,
            &[
                "covers",
                "recover",
                "preview",
                "--plan",
                "forged.json",
                "--out",
                "forged",
            ],
        );
        assert_eq!(o.status.code(), Some(4), "accepted resealed {field}");
        assert_eq!(stdout(&o)["changed_count"], 0);
        assert!(!p.join("forged").exists());
    }
    // Recompute both input_sha256 and plan_sha256 using the normal planner after
    // forging input and output together. Also exercise partial replay and ID/version conflicts.
    for partial in [false, true] {
        let mut changed = s.clone();
        changed.metadata.title = Some("FORGED".into());
        changed.metadata.music_id = Some("999".into());
        let mut tracks = vec![t.clone(), t.clone()];
        tracks[1].track_id = "other-track".into();
        tracks[1].metadata.version = Some("Live".into());
        let mut n = 0;
        let forged = plan_recovery_with_cancel(&[changed], &tracks, &[], || {
            n += 1;
            partial && n > 1
        });
        write(&p.join("forged.json"), &forged);
        let o = run(
            &p,
            &[
                "covers",
                "recover",
                "preview",
                "--plan",
                "forged.json",
                "--out",
                "forged",
            ],
        );
        assert_eq!(o.status.code(), Some(4));
        assert_eq!(stdout(&o)["changed_count"], 0);
        assert!(!p.join("forged").exists());
    }
    let mut scan = ScanResult {
        schema: "mixtape.recover-scan.v1".into(),
        scan_sha256: String::new(),
        scope_count: 1,
        processed_count: 1,
        complete: true,
        sources: vec![s],
        rejected: vec![],
        page_size: 1,
        pages_processed: 1,
        changed_count: 0,
        network: "not_run".into(),
    };
    scan.sources[0].metadata.title = Some("FORGED".into());
    seal_scan(&mut scan);
    write(&p.join("scan.json"), &scan);
    write(
        &p.join("tracks.json"),
        &json!({"schema":"mixtape.library-snapshot.v1","provenance":"synthetic","app_version":null,"schema_hash":null,"tracks":[t],"lineage":[]}),
    );
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "plan",
            "--scan",
            "scan.json",
            "--library-snapshot",
            "tracks.json",
            "--out",
            "bad-plan",
        ],
    );
    assert_eq!(o.status.code(), Some(4));
    assert_eq!(stdout(&o)["changed_count"], 0);
    assert!(!p.join("bad-plan").exists());
    fs::remove_dir_all(p).unwrap();
}

fn target_wav(tags: &[(&str, &str)]) -> Vec<u8> {
    fn chunk(b: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
        b.extend(id);
        b.extend((data.len() as u32).to_le_bytes());
        b.extend(data);
        if data.len() % 2 == 1 {
            b.push(0);
        }
    }
    let mut b = b"RIFF\0\0\0\0WAVE".to_vec();
    let mut fmt = vec![];
    for n in [1u16, 2] {
        fmt.extend(n.to_le_bytes());
    }
    fmt.extend(44100u32.to_le_bytes());
    fmt.extend(176400u32.to_le_bytes());
    for n in [4u16, 16] {
        fmt.extend(n.to_le_bytes());
    }
    chunk(&mut b, b"fmt ", &fmt);
    let mut info = b"INFO".to_vec();
    for (k, v) in tags {
        let mut v = v.as_bytes().to_vec();
        v.push(0);
        chunk(&mut info, k.as_bytes().try_into().unwrap(), &v);
    }
    chunk(&mut b, b"LIST", &info);
    chunk(&mut b, b"data", &vec![0; 176400]);
    let len = b.len() - 8;
    b[4..8].copy_from_slice(&(len as u32).to_le_bytes());
    b
}
#[test]
fn cli_target_probe_preserves_snapshot_and_rejects_resealed_evidence() {
    use huaidj_identity_cover::target_audio::*;
    let p = root();
    let source = p.join("original.ncm");
    let target = p.join("renamed.wav");
    let mut meta = target_fixture::metadata();
    meta["duration"] = json!(1000);
    let (ncm, _, _) = target_fixture::fixture(Some(meta), &target_fixture::png(), 0);
    fs::write(&source, &ncm).unwrap();
    let wav = target_wav(&[("INAM", "A"), ("IART", "DJ"), ("IPRD", "Release")]);
    fs::write(&target, &wav).unwrap();
    let s = inspect_path(&source, 1048576).unwrap();
    let mut scan = ScanResult {
        schema: "mixtape.recover-scan.v1".into(),
        scan_sha256: String::new(),
        scope_count: 1,
        processed_count: 1,
        complete: true,
        sources: vec![s],
        rejected: vec![],
        page_size: 1,
        pages_processed: 1,
        changed_count: 0,
        network: "not_run".into(),
    };
    seal_scan(&mut scan);
    write(&p.join("scan.json"), &scan);
    let t = ExistingTrack {
        track_id: "synthetic-target-1".into(),
        path: target.to_str().unwrap().into(),
        file_sha256: Some(ncm::sha256(&wav)),
        metadata: Metadata {
            title: Some("A".into()),
            ..Default::default()
        },
        cue_fingerprint: "preserve cue".into(),
        grid_fingerprint: "preserve grid".into(),
        playlist_fingerprint: "preserve playlists".into(),
        rating: Some(4),
        ..Default::default()
    };
    write(
        &p.join("tracks.json"),
        &json!({"schema":"mixtape.library-snapshot.v1","provenance":"synthetic","app_version":null,"schema_hash":null,"tracks":[t.clone()],"lineage":[]}),
    );
    let q = TargetProbeRequest {
        schema: "mixtape.target-probe-request.v1".into(),
        roots: vec![p.to_str().unwrap().into()],
        entries: vec![TargetProbeEntry {
            track_id: t.track_id.clone(),
            path: t.path.clone(),
        }],
        max_files: 10,
        max_file_bytes: 1048576,
        page_size: 1,
        full_file_hash_opt_in: true,
        cancel_file: None,
    };
    write(&p.join("targets.json"), &q);
    let args = [
        "covers",
        "recover",
        "plan",
        "--scan",
        "scan.json",
        "--library-snapshot",
        "tracks.json",
        "--target-probe-request",
        "targets.json",
        "--out",
        "plan",
    ];
    let o = run(&p, &args);
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(stdout(&o)["target_observed_count"], 1);
    let valid: RecoveryPlan =
        serde_json::from_slice(&fs::read(p.join("plan/plan.json")).unwrap()).unwrap();
    assert_eq!(valid.decisions[0].protected_track, t);
    assert_eq!(
        valid.decisions[0].candidates[0].match_class,
        "metadata_candidate"
    );
    assert_eq!(valid.decisions[0].candidates[0].confidence, "needs_review");
    assert!(!valid.decisions[0].write_eligible);
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "preview",
            "--plan",
            "plan/plan.json",
            "--out",
            "preview",
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    let html = fs::read_to_string(p.join("preview/preview.html")).unwrap();
    assert!(html.contains("wav_riff_info"));
    assert!(html.contains("current_db_verified=false"));
    for field in [
        "metadata",
        "full_sha256",
        "file_identity",
        "snapshot_path",
        "duration_us",
        "provider",
    ] {
        let mut facts = valid.target_observations.clone();
        match field {
            "metadata" => facts[0].metadata.title = Some("FORGED".into()),
            "full_sha256" => facts[0].full_sha256 = "a".repeat(64),
            "file_identity" => facts[0].file_identity = "FORGED".into(),
            "snapshot_path" => facts[0].snapshot_path = "FORGED".into(),
            "duration_us" => facts[0].duration_us += 1,
            _ => facts[0].observations[0].provider = "FORGED".into(),
        };
        let forged = plan_recovery_with_target_evidence(
            &valid.matching_sources,
            &valid.matching_tracks,
            &[],
            &[],
            Some(&q),
            &facts,
            || false,
        );
        write(&p.join("forged.json"), &forged);
        let o = run(
            &p,
            &[
                "covers",
                "recover",
                "preview",
                "--plan",
                "forged.json",
                "--out",
                "forged",
            ],
        );
        assert_eq!(
            o.status.code(),
            Some(4),
            "accepted {field} after rebuilding all hashes"
        );
        assert_eq!(stdout(&o)["changed_count"], 0);
        assert!(!p.join("forged").exists());
    }
    assert_eq!(fs::read(&source).unwrap(), ncm);
    assert_eq!(fs::read(&target).unwrap(), wav);
    let mut changed = wav.clone();
    let last = changed.len() - 1;
    changed[last] ^= 1;
    fs::write(&target, changed).unwrap();
    let o = run(
        &p,
        &[
            "covers",
            "recover",
            "preview",
            "--plan",
            "plan/plan.json",
            "--out",
            "changed",
        ],
    );
    assert_eq!(o.status.code(), Some(4));
    assert!(!p.join("changed").exists());
    fs::remove_dir_all(p).unwrap();
}
