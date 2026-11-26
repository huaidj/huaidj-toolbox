use huaidj_library_inventory::*;
use serde_json::{json, Value};
fn fixture() -> (Vec<u8>, Value) {
    let o = ObjectInput {
        object_ref: "one".into(),
        source_namespace: "synthetic".into(),
        canonical_file_path: r"C:\owned\one.wav".into(),
        expected_before: ExpectedBefore {
            size: Some(42),
            mtime_ns: Some(1),
            full_sha256: Some("a".repeat(64)),
            file_identity: Some("synthetic-id".into()),
        },
        historical_track_id: Some("186518501".into()),
        historical_uuid: None,
        file_tags: Observation::unknown(),
        library_protected: Protected::unknown(),
        source_assertions: json!({"note":"unknown retained"}),
        quality_observation: Observation::unknown(),
        scanner_report_sha256: None,
        uncertainty: vec!["synthetic".into()],
    };
    let q = SnapshotInput {
        schema: "mixtape.inventory-input.v1".into(),
        source_kind: SourceKind::SyntheticSnapshot,
        observed_at: None,
        version: None,
        objects: vec![o],
        placements: vec![],
        source_assertions: json!({}),
    };
    let b = serde_json::to_vec(&q).unwrap();
    let i = parse_snapshot(&b, &hash(&b), SourceKind::SyntheticSnapshot).unwrap();
    (
        serde_json::to_vec(&i).unwrap(),
        json!({"schema":"mixtape.inventory-prepare-plan-options.v1","object_refs":["one"],"mode":"convert_and_scan","preset":"Original","analyze_quality":false,"owned_workdir":r"C:\owned","planned_output":r"C:\owned\out"}),
    )
}
fn run(b: &[u8], v: &Value) -> Result<Value> {
    let q = serde_json::to_vec(v).unwrap();
    prepare_plan::plan(b, &hash(b), &q, &hash(&q))
}
#[test]
fn owned_candidate_is_unverified_and_preserves_full_object() {
    let (b, v) = fixture();
    let p = run(&b, &v).unwrap();
    assert_eq!(p["items"][0]["readiness"], "structurally_valid_unverified");
    assert_eq!(
        p["items"][0]["request_candidate"]["sources"][0],
        r"C:\owned\one.wav"
    );
    assert_eq!(
        p["items"][0]["original_object"],
        serde_json::from_slice::<Value>(&b).unwrap()["objects"][0]
    );
    assert_eq!(p["source_cas"], "not_run");
    assert_eq!(p["can_write"], false);
    assert_eq!(p["execution_authorized"], false);
    assert_eq!(p["media_read"], false);
    assert_eq!(p["conversion_jobs"], json!([]));
}
#[test]
fn outside_owned_source_is_blocked() {
    let (b, mut v) = fixture();
    v["owned_workdir"] = json!(r"D:\other");
    v["planned_output"] = json!(r"D:\other\out");
    let p = run(&b, &v).unwrap();
    assert_eq!(p["items"][0]["readiness"], "needs_owned_source");
    assert!(p["items"][0]["request_candidate"].is_null());
}
#[test]
fn additional_presets_keep_unverified_scope_and_full_original_object() {
    let (b, base) = fixture();
    for preset in ["Aiff16", "Ogg", "Opus", "Wma", "Wavpack", "Caf"] {
        let mut v=base.clone();v["preset"]=json!(preset);
        let p=run(&b,&v).unwrap();let item=&p["items"][0];
        assert_eq!(item["request_candidate"]["schema"],"mixtape.audio-prepare-request.v2");
        assert_eq!(item["request_candidate"]["conversion"]["preset"],preset);
        assert_eq!(item["original_object"],serde_json::from_slice::<Value>(&b).unwrap()["objects"][0]);
        assert_eq!(item["readiness"],"structurally_valid_unverified");
        assert_eq!(p["can_write"],false);assert_eq!(p["execution_authorized"],false);assert_eq!(p["media_read"],false);
    }
}
#[test]
fn cover_only_never_has_conversion_candidate() {
    let (b, mut v) = fixture();
    v["mode"] = json!("cover_only");
    let p = run(&b, &v).unwrap();
    assert_eq!(p["items"][0]["conversion_intent"], "not_applicable");
    assert!(p["items"][0]["request_candidate"].is_null());
}
#[test]
fn sha_checks_cover_both_documents() {
    let (b, v) = fixture();
    let q = serde_json::to_vec(&v).unwrap();
    assert!(prepare_plan::plan(&b, &"0".repeat(64), &q, &hash(&q)).is_err());
    assert!(prepare_plan::plan(&b, &hash(&b), &q, &"0".repeat(64)).is_err());
}
#[test]
fn selection_count_duplicate_unknown_reject() {
    let (b, v) = fixture();
    for refs in [
        json!([]),
        json!(["one", "one"]),
        json!(["unknown"]),
        json!(["1", "2", "3", "4"]),
    ] {
        let mut x = v.clone();
        x["object_refs"] = refs;
        assert!(run(&b, &x).is_err());
    }
}
#[test]
fn strict_schema_preset_bool_and_authority_reject() {
    let (b, v) = fixture();
    for (k, val) in [
        ("schema", json!("bad")),
        ("preset", json!("bad")),
        ("analyze_quality", json!("true")),
        ("execution_authorized", json!(true)),
        ("mode", json!("execute")),
    ] {
        let mut x = v.clone();
        x[k] = val;
        assert!(run(&b, &x).is_err());
    }
}
#[test]
fn lexical_scope_escape_reject() {
    let (b, v) = fixture();
    for path in [
        r"C:\owned\..\escape",
        r"D:\out",
        r"C:\owned",
        r"\\server\share\out",
        r"C:\owned\NUL",
    ] {
        let mut x = v.clone();
        x["planned_output"] = json!(path);
        assert!(run(&b, &x).is_err());
    }
}
#[test]
fn missing_anchor_defers_without_inference() {
    let (b, v) = fixture();
    let mut i: Inventory = read_inventory(&b).unwrap();
    i.objects[0].input.expected_before.file_identity = None;
    i.inventory_sha256.clear();
    i.inventory_sha256 = hash(&serde_json::to_vec(&i).unwrap());
    let p = run(&serde_json::to_vec(&i).unwrap(), &v).unwrap();
    assert_eq!(p["items"][0]["readiness"], "defer");
    assert!(p["items"][0]["request_candidate"].is_null());
}
#[test]
fn forged_identity_or_permission_reject() {
    let (b, v) = fixture();
    let mut i: Value = serde_json::from_slice(&b).unwrap();
    i["objects"][0]["can_write"] = json!(true);
    assert!(run(&serde_json::to_vec(&i).unwrap(), &v).is_err());
}
#[test]
fn shared_native_presets_have_readonly_candidates() {
    let (b, v) = fixture();
    for preset in ["Wav24", "Mp3", "M4a", "Aac"] {
        let mut x = v.clone();
        x["preset"] = json!(preset);
        let r = run(&b, &x).unwrap();
        assert_eq!(
            r["items"][0]["request_candidate"]["conversion"]["preset"],
            preset
        );
        assert_eq!(r["can_write"], false);
        assert_eq!(r["media_read"], false);
    }
}
