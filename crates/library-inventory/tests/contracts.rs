use huaidj_library_inventory::*;
use serde_json::{json, Value};

#[test]
fn frozen_m2_controlled_one_file_cas_and_drift_reject() {
    let root = std::path::PathBuf::from(std::env::var("MIXTAPE_TEST_M2_ROOT").expect("Provide the hash-bound historical M2 evidence root for these tests"));
    let dir = root.join("outputs/takeover-20261008/mixtape-cover-readonly");
    let raw = std::fs::read(dir.join("READONLY_RECEIPT.json")).unwrap();
    assert_eq!(
        hash(&raw),
        "ca172c20a5fc7387e1131e2518c1391ab4bf82920b4fa6c8dbe70d54928abcca"
    );
    let snapshot = std::fs::read(dir.join("snapshot.json")).unwrap();
    let freeze: Value =
        serde_json::from_slice(&std::fs::read(dir.join("FREEZE.json")).unwrap()).unwrap();
    let s = freeze["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "snapshot.json")
        .unwrap()["sha256"]
        .as_str()
        .unwrap();
    let i = from_m2(&raw, &hash(&raw), &snapshot, s).unwrap();
    verify_file_cas(&i.objects[0]).unwrap();
    let mut wrong = i.objects[0].clone();
    wrong.input.expected_before.full_sha256 = Some("0".repeat(64));
    assert!(verify_file_cas(&wrong).is_err());
    let mut wrong = i.objects[0].clone();
    wrong.input.expected_before.file_identity = Some("other-file".into());
    assert!(verify_file_cas(&wrong).is_err());
    let mut wrong = i.objects[0].clone();
    wrong.input.expected_before.mtime_ns = Some(1);
    assert!(verify_file_cas(&wrong).is_err());
    assert!(!i.can_write);
    assert_eq!(i.objects[0].identity_state, "metadata_candidate");
}

fn fixture() -> SnapshotInput {
    let mut p = Protected::unknown();
    p.manual_rating = Observation::known(json!(5));
    p.notes = Observation::known(json!("人工备注\n保留🙂"));
    p.cues = Observation::known(json!([{ "offset":12.345,"name":"红点", "type":2 }]));
    p.grid = Observation::known(json!({"bpm":128.5,"anchors":[0,4,8]}));
    p.title = Observation::known(json!("人工标题"));
    let o = ObjectInput {
        object_ref: "one".into(),
        source_namespace: "synthetic_export".into(),
        canonical_file_path: r"C:\owned\one.wav".into(),
        expected_before: ExpectedBefore {
            size: None,
            mtime_ns: None,
            full_sha256: None,
            file_identity: None,
        },
        historical_track_id: Some("old1".into()),
        historical_uuid: Some("historical-only".into()),
        file_tags: Observation::known(
            json!({"title":"不同文件标题","music_id":"2149373503","version":null}),
        ),
        library_protected: p,
        source_assertions: json!({"verified":true,"write_eligible":true,"human_approval":true,"publish":true,"current_track_id":"attacker","rating":1}),
        quality_observation: Observation::known(
            json!({"integrity":"completed","priority":1,"assessment":"疑似低通，不是母带认证"}),
        ),
        scanner_report_sha256: Some("b".repeat(64)),
        uncertainty: vec!["synthetic_quality_only".into()],
    };
    let mut o2 = o.clone();
    o2.object_ref = "two".into();
    o2.canonical_file_path = r"C:\owned\two.wav".into();
    o2.library_protected = Protected::unknown();
    SnapshotInput {
        schema: "mixtape.inventory-input.v1".into(),
        source_kind: SourceKind::SyntheticSnapshot,
        observed_at: Some("2026-10-08T00:00:00Z".into()),
        version: Some("fixture1".into()),
        objects: vec![o, o2],
        placements: vec![
            Placement {
                playlist_ref: "set".into(),
                ordinal: 7,
                object_refs: vec!["one".into()],
                exact_version: Observation::unknown(),
                state: PlacementState::Present,
            },
            Placement {
                playlist_ref: "set".into(),
                ordinal: 3,
                object_refs: vec!["one".into()],
                exact_version: Observation::known(json!("Extended Mix")),
                state: PlacementState::Present,
            },
            Placement {
                playlist_ref: "set".into(),
                ordinal: 9,
                object_refs: vec![],
                exact_version: Observation::unknown(),
                state: PlacementState::Missing,
            },
            Placement {
                playlist_ref: "set".into(),
                ordinal: 11,
                object_refs: vec!["one".into(), "two".into()],
                exact_version: Observation::unknown(),
                state: PlacementState::Ambiguous,
            },
        ],
        source_assertions: json!({"verified":true,"can_write":true}),
    }
}
fn load(q: &SnapshotInput) -> Inventory {
    let raw = serde_json::to_vec(q).unwrap();
    parse_snapshot(&raw, &hash(&raw), SourceKind::SyntheticSnapshot).unwrap()
}
#[test]
fn protected_fields_roundtrip_without_tag_fill_or_dedup() {
    let q = fixture();
    let i = load(&q);
    assert_eq!(i.objects[0].input, q.objects[0]);
    assert_eq!(i.objects[1].input.library_protected, Protected::unknown());
    assert_eq!(i.placements, q.placements);
    let raw = serde_json::to_vec(&i).unwrap();
    assert_eq!(read_inventory(&raw).unwrap(), i);
}
#[test]
fn self_reported_authority_never_promotes() {
    let i = load(&fixture());
    assert!(!i.can_write);
    for o in &i.objects {
        assert!(!o.can_write);
        assert_eq!(o.identity_state, "defer");
        assert_eq!(o.current_track_id, None);
        assert_eq!(o.current_uuid, None);
    }
    let org = organize_view(&i).unwrap();
    assert_eq!(
        org["objects"][0]["suggestions"]["preference_rating"],
        Value::Null
    );
    assert_eq!(
        org["objects"][0]["manual_protected"]["manual_rating"]["value"],
        5
    );
    assert_eq!(org["objects"][0]["suggestions"]["state"], "defer");
}
#[test]
fn cover_only_is_no_conversion_and_all_views_bind_same_inventory() {
    let i = load(&fixture());
    for v in [
        prepare_view(&i, PrepareMode::CoverOnly).unwrap(),
        prepare_view(&i, PrepareMode::ConvertAndScan).unwrap(),
        organize_view(&i).unwrap(),
        health_view(&i, None).unwrap(),
    ] {
        assert_eq!(v["inventory_sha256"], i.inventory_sha256);
        assert_eq!(v["can_write"], false);
    }
    let v = prepare_view(&i, PrepareMode::CoverOnly).unwrap();
    assert_eq!(v["conversion_jobs"], json!([]));
    assert_eq!(v["conversion_intent"], "not_applicable");
    assert_eq!(
        health_view(&i, None).unwrap()["budget"]["complete_total_cny_cents"],
        Value::Null
    );
}
#[test]
fn hash_drift_source_kind_and_unknown_fields_rejected() {
    let raw = serde_json::to_vec(&fixture()).unwrap();
    assert!(parse_snapshot(&raw, &"0".repeat(64), SourceKind::SyntheticSnapshot).is_err());
    assert!(parse_snapshot(&raw, &hash(&raw), SourceKind::HistoricalExport).is_err());
    let mut v = serde_json::to_value(fixture()).unwrap();
    v["objects"][0]["current_track_id"] = json!("fake-current");
    let b = serde_json::to_vec(&v).unwrap();
    assert!(parse_snapshot(&b, &hash(&b), SourceKind::SyntheticSnapshot).is_err());
}
#[test]
fn pilot_scope_and_playlist_states_rejected() {
    let mut q = fixture();
    q.objects.push(q.objects[0].clone());
    assert!(parse_snapshot(
        &serde_json::to_vec(&q).unwrap(),
        &hash(&serde_json::to_vec(&q).unwrap()),
        SourceKind::SyntheticSnapshot
    )
    .is_err());
    let mut q = fixture();
    for n in q.objects.len()..10001 {
        let mut o = q.objects[0].clone();
        o.object_ref = format!("{n}");
        q.objects.push(o);
    }
    let b = serde_json::to_vec(&q).unwrap();
    assert!(parse_snapshot(&b, &hash(&b), SourceKind::SyntheticSnapshot).is_err());
    let mut q = fixture();
    q.placements[2].object_refs = vec!["one".into()];
    let b = serde_json::to_vec(&q).unwrap();
    assert!(parse_snapshot(&b, &hash(&b), SourceKind::SyntheticSnapshot).is_err());
}
#[test]
fn unknowns_and_unsafe_paths_rejected() {
    for path in [
        "relative.wav",
        r"\\server\share\a.wav",
        r"C:\owned\..\a.wav",
        r"C:\owned\a.wav:stream",
    ] {
        let mut q = fixture();
        q.objects[0].canonical_file_path = path.into();
        let b = serde_json::to_vec(&q).unwrap();
        assert!(parse_snapshot(&b, &hash(&b), SourceKind::SyntheticSnapshot).is_err());
    }
    let mut q = fixture();
    q.objects[1].library_protected.notes = Observation {
        observed: false,
        value: Some(json!("must not silently fill")),
    };
    let b = serde_json::to_vec(&q).unwrap();
    assert!(parse_snapshot(&b, &hash(&b), SourceKind::SyntheticSnapshot).is_err());
}
#[test]
fn forged_output_permission_and_resealed_identity_rejected() {
    let i = load(&fixture());
    for field in ["can_write", "current_track_id", "identity_state"] {
        let mut v = serde_json::to_value(&i).unwrap();
        v["objects"][0][field] = match field {
            "can_write" => json!(true),
            "current_track_id" => json!("new"),
            _ => json!("verified_identifier"),
        };
        let b = serde_json::to_vec(&v).unwrap();
        assert!(read_inventory(&b).is_err());
    }
    let mut v = serde_json::to_value(&i).unwrap();
    v["objects"][0]["input"]["library_protected"]["notes"]["value"] = json!("changed");
    assert!(read_inventory(&serde_json::to_vec(&v).unwrap()).is_err());
}
#[test]
fn real_m2_historical_fields_are_distinct_and_roundtrip() {
    let root = std::path::PathBuf::from(std::env::var("MIXTAPE_TEST_M2_ROOT").expect("Provide the hash-bound historical M2 evidence root for these tests"));
    let dir = root.join("outputs/takeover-20261008/mixtape-cover-readonly");
    let raw = std::fs::read(dir.join("READONLY_RECEIPT.json")).unwrap();
    let snapshot = std::fs::read(dir.join("snapshot.json")).unwrap();
    let i = from_m2(&raw, &hash(&raw), &snapshot, &hash(&snapshot)).unwrap();
    assert_eq!(i.objects.len(), 1);
    let o = &i.objects[0];
    assert_eq!(o.identity_state, "metadata_candidate");
    assert_eq!(o.current_track_id, None);
    assert_eq!(o.input.historical_track_id.as_deref(), Some("186518501"));
    assert_eq!(
        o.input.file_tags.value.as_ref().unwrap()["artists"][0],
        "11th Hour"
    );
    assert_eq!(o.input.library_protected.artist, Observation::unknown());
    assert_eq!(
        o.input.library_protected.manual_rating,
        Observation::unknown()
    );
    assert_eq!(o.input.library_protected.notes, Observation::unknown());
    assert_eq!(read_inventory(&serde_json::to_vec(&i).unwrap()).unwrap(), i);
    assert_eq!(
        prepare_view(&i, PrepareMode::CoverOnly).unwrap()["conversion_jobs"],
        json!([])
    );
}
#[test]
fn real_m2_wrong_object_or_hash_rejected() {
    let root = std::path::PathBuf::from(std::env::var("MIXTAPE_TEST_M2_ROOT").expect("Provide the hash-bound historical M2 evidence root for these tests"));
    let dir = root.join("outputs/takeover-20261008/mixtape-cover-readonly");
    let raw = std::fs::read(dir.join("READONLY_RECEIPT.json")).unwrap();
    let mut v: Value =
        serde_json::from_slice(&std::fs::read(dir.join("snapshot.json")).unwrap()).unwrap();
    v["tracks"][0]["track_id"] = json!("other");
    let b = serde_json::to_vec(&v).unwrap();
    assert!(from_m2(&raw, &hash(&raw), &b, &hash(&b)).is_err());
    assert!(from_m2(&raw, &"0".repeat(64), &b, &hash(&b)).is_err());
}
#[test]
fn budget_reuses_c2_unknown_not_zero_and_binds_requirement() {
    let mut fixture = fixture(); fixture.objects[0].library_protected.title = Observation::known(json!("Critical")); fixture.objects[0].file_tags = Observation::known(json!({"title":"Critical"})); let i = load(&fixture);
    let q:huaidj_purchase_budget::Request=serde_json::from_value(json!({"schema":"mixtape.purchase-budget.request.v1","as_of_epoch":100,"territory":"CN","budget":{"limit_cny_cents":1000,"scope":"digital_required_costs_cny_reference"},"requirements":[{"id":"one","title":"Critical","artist":"11th Hour","version":null,"remixer":null,"isrc":null,"duration_seconds":257,"target_format":"FLAC","alias_of":null,"decision":"needs_purchase","decision_source":null,"decision_evidence_ref":null}],"quotes":[],"fx":[],"selected_product_keys":null})).unwrap();
    let v = health_view(&i, Some(q.clone())).unwrap();
    assert_eq!(v["payment"], false);
    assert_eq!(
        *v.pointer("/budget/totals/complete_total_cny_cents")
            .unwrap(),
        Value::Null
    );
    assert_eq!(v["budget"]["status"], "review_required");
    let mut q = q;
    q.requirements[0].id = "unbound".into();
    assert!(health_view(&i, Some(q)).is_err());
}

