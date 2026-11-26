use huaidj_library_inventory::{hash, parse_snapshot, Inventory, SourceKind};
use serde_json::{json, Value};
fn inventory() -> Inventory {
    let unknown = json!({"observed":false,"value":null});
    let known = |v: Value| json!({"observed":true,"value":v});
    let obj = |id: &str, version: &str| json!({"object_ref":id,"source_namespace":"fixture","canonical_file_path":format!(r"C:\owned\{id}.wav"),"expected_before":{"size":null,"mtime_ns":null,"full_sha256":null,"file_identity":null},"historical_track_id":id,"historical_uuid":"db-fixture","file_tags":unknown,"library_protected":{"title":known(json!("Critical")),"artist":known(json!("11th Hour")),"album":unknown,"version":known(json!(version)),"cues":known(json!([1,2])),"grid":known(json!([128])),"manual_rating":known(json!(4)),"notes":known(json!("manual note")),"genre":known(json!("Dubstep"))},"source_assertions":{},"quality_observation":unknown,"scanner_report_sha256":null,"uncertainty":[]});
    let q = json!({"schema":"mixtape.inventory-input.v1","source_kind":"synthetic_snapshot","observed_at":null,"version":"test","objects":[obj("one","Original"),obj("two","Remix")],"placements":[],"source_assertions":{}});
    let raw = serde_json::to_vec(&q).unwrap();
    parse_snapshot(&raw, &hash(&raw), SourceKind::SyntheticSnapshot).unwrap()
}
#[test]
fn manual_star_learning_counts_independent_files_and_holds_conflicting_aliases() {
    let mut i=inventory();let mut target=i.objects[0].clone();target.input.object_ref="target".into();target.input.canonical_file_path=r"C:\owned\target.wav".into();
    let mut peers=vec![];for n in 0..4{let mut o=target.clone();o.input.object_ref=format!("alias-{n}");o.input.canonical_file_path=r"C:\owned\peer.wav".into();peers.push(o);}i.objects=vec![target];i.objects.extend(peers);
    let mut profile=json!({"schema":"mixtape.library-assistant-request.v1","profile_source":"manual","preferred_genres":{},"derive_from_manual_stars":true,"min_manual_examples":3});
    let p=huaidj_library_inventory::workflow::assistant(&i,&profile).unwrap();assert!(p["objects"][0]["suggestions"]["taste_rating"].is_null());assert_eq!(p["objects"][0]["suggestions"]["peer_evidence_count"],1);
    profile["min_manual_examples"]=json!(1);i.objects[2].input.library_protected.manual_rating=huaidj_library_inventory::Observation::known(json!(1));let p=huaidj_library_inventory::workflow::assistant(&i,&profile).unwrap();assert!(p["objects"][0]["suggestions"]["taste_rating"].is_null());
    for o in &mut i.objects{o.input.canonical_file_path=r"C:\owned\same.wav".into();o.input.library_protected.manual_rating=huaidj_library_inventory::Observation::known(json!(4));}let p=huaidj_library_inventory::workflow::assistant(&i,&profile).unwrap();assert!(p["objects"][0]["suggestions"]["taste_rating"].is_null());
}
#[test]
fn unicode_original_remix_live_edit_never_default_or_rewrite_raw_fields() {
    use huaidj_library_inventory::organization_review::{plan,Decision};
    let base=inventory();let mut objects=vec![];
    for (id,version) in [("original","Original"),("remix","Remix"),("live","Live"),("edit","Edit")] {
        let mut o=base.objects[0].input.clone();o.object_ref=id.into();o.historical_track_id=Some(id.into());o.canonical_file_path=format!(r"C:\owned\中文 é\{id}.wav");
        o.library_protected.title=huaidj_library_inventory::Observation::known(json!("中文 Café, \"原文\""));
        o.library_protected.artist=huaidj_library_inventory::Observation::known(json!("艺人 & A"));
        o.library_protected.version=huaidj_library_inventory::Observation::known(json!(version));
        o.library_protected.notes=huaidj_library_inventory::Observation::known(json!("手工备注, \"引号\"\n第二行 é"));objects.push(o);
    }
    let snapshot=json!({"schema":"mixtape.inventory-input.v1","source_kind":"synthetic_snapshot","observed_at":null,"version":"boundary","objects":objects,"placements":[],"source_assertions":{}});
    let raw=serde_json::to_vec(&snapshot).unwrap();let i=parse_snapshot(&raw,&hash(&raw),SourceKind::SyntheticSnapshot).unwrap();let before=serde_json::to_value(&i).unwrap();
    let mut entries=vec![json!({"title":"中文 Café, \"原文\"","artist":"艺人 & A"})];
    for v in ["Original","Remix","Live","Edit","Extended"] {entries.push(json!({"title":"中文 Café, \"原文\"","artist":"艺人 & A","version":v}));}
    let q=json!({"schema":"mixtape.playlist-migration-request.v1","playlist":"中文","entries":entries});let r=huaidj_library_inventory::workflow::playlist(&i,&q).unwrap();assert_eq!(r["entries"][0]["state"],"ambiguous");assert_eq!(r["entries"][0]["candidates"].as_array().unwrap().len(),4);
    for (at,id)in ["original","remix","live","edit"].iter().enumerate(){assert_eq!(r["entries"][at+1]["object_refs"],json!([id]));}assert_eq!(r["entries"][5]["state"],"missing");
    let d=Decision{key:"entry:0:0".into(),action:"select".into(),candidate:Some("live".into()),reason:"明确选择 Live，非原录音".into()};let p=plan(&i,"playlist",&r,&[d]).unwrap();assert_eq!(p["objects"][0]["protected"],before["objects"][2]["input"]["library_protected"]);assert_eq!(serde_json::to_value(&i).unwrap(),before);
    let profile=json!({"schema":"mixtape.library-assistant-request.v1","profile_source":"explicit","preferred_genres":{"Dubstep":2}});let s=huaidj_library_inventory::workflow::assistant(&i,&profile).unwrap();let mut q=i.clone();for o in &mut q.objects{o.input.quality_observation=huaidj_library_inventory::Observation::known(json!({"score":100,"source_claim":"unsupported authenticity"}));}
    let altered=huaidj_library_inventory::workflow::assistant(&q,&profile).unwrap();assert_eq!(s["objects"][0]["suggestions"],altered["objects"][0]["suggestions"]);
}
#[test]
fn accepted_workflows_snapshot_remains_readable_without_resealing_or_field_changes() {
    let mut i=inventory();i.module_version="0.1.0-workflows.1".into();i.inventory_sha256.clear();
    i.inventory_sha256=hash(&serde_json::to_vec(&i).unwrap());
    let raw=serde_json::to_vec(&i).unwrap();let decoded=huaidj_library_inventory::read_inventory(&raw).unwrap();assert_eq!(decoded,i);
    let mut invalid=i;invalid.module_version="future_unknown".into();assert!(huaidj_library_inventory::read_inventory(&serde_json::to_vec(&invalid).unwrap()).is_err());
}
#[test]
fn saved_preferences_accept_only_overlay_and_keep_manual_identity() {
    use huaidj_library_inventory::organization_review::{plan,Decision};
    let i=inventory();let before=serde_json::to_value(&i).unwrap();
    let q=json!({"schema":"mixtape.library-assistant-request.v1","profile_source":"用户","preferred_genres":{"Dubstep":1},"use_context":"暖场；中文, \"原文\""});
    let ds=vec![Decision{key:"object:one".into(),action:"accept".into(),candidate:None,reason:"本人的局部偏好方案".into()}];
    let p=plan(&i,"preferences",&q,&ds).unwrap();
    assert_eq!(p["objects"][0]["proposal_overlay"]["taste_rating"],1);
    assert_eq!(p["objects"][0]["manual_rating"],4);
    assert_eq!(p["objects"][0]["protected"],before["objects"][0]["input"]["library_protected"]);
    assert_eq!(serde_json::to_value(&i).unwrap(),before);
    let mut bad=ds.clone();bad[0].key="object:unknown".into();assert!(plan(&i,"preferences",&q,&bad).is_err());
    bad=ds.clone();bad[0].candidate=Some("one".into());assert!(plan(&i,"preferences",&q,&bad).is_err());
    let mut duplicate=ds.clone();duplicate.extend(ds);assert!(plan(&i,"preferences",&q,&duplicate).is_err());
}
#[test]
fn migration_review_requires_explicit_candidate_preserves_missing_and_duplicates() {
    use huaidj_library_inventory::organization_review::{plan,Decision,export};
    let i=inventory();let q=json!({"schema":"mixtape.playlist-migration-request.v1","playlist":"中文/原文","entries":[{"path":r"C:\owned\one.wav"},{"title":"Critical","artist":"11th Hour"},{"title":"缺曲 Live edit","artist":"艺人"},{"path":r"C:\owned\one.wav"}]});
    let migrated=huaidj_library_inventory::workflow::playlist(&i,&q).unwrap();
    let base=plan(&i,"playlist",&migrated,&[]).unwrap();assert_eq!(base["pending"],2);assert_eq!(base["actionable"].as_array().unwrap().len(),2);
    let d=Decision{key:"entry:0:1".into(),action:"select".into(),candidate:Some("two".into()),reason:"确认要 Remix，保留原始歧义请求".into()};
    let p=plan(&i,"playlist",&migrated,&[d.clone()]).unwrap();assert_eq!(p["objects"][1]["resolved_object_ref"],"two");assert_eq!(p["objects"][1]["migration_state"],"ambiguous");
    let (_,m3u)=export(&p).unwrap();assert_eq!(m3u.lines().filter(|s|*s==r"C:\owned\one.wav").count(),2);assert!(m3u.contains("#UNRESOLVED_OR_EXCLUDED"));
    let mut bad=d.clone();bad.candidate=None;assert!(plan(&i,"playlist",&migrated,&[bad]).is_err());
    bad=d.clone();bad.candidate=Some("unknown".into());assert!(plan(&i,"playlist",&migrated,&[bad]).is_err());
    bad=d;bad.action="map".into();assert!(plan(&i,"playlist",&migrated,&[bad]).is_err());
    let map=Decision{key:"entry:0:2".into(),action:"map".into(),candidate:Some("one".into()),reason:"缺曲以已知 Original 替代，非精确匹配".into()};
    let p=plan(&i,"playlist",&migrated,&[map]).unwrap();assert_eq!(p["objects"][2]["manual_mapping_is_exact_match"],false);
    let mut forged=migrated;forged["entries"][1]["state"]=json!("matched");assert!(plan(&i,"playlist",&forged,&[]).is_err());
}
#[test]
fn playlist_preserves_repeats_and_never_merges_remix() {
    let i = inventory();
    let q = json!({"schema":"mixtape.playlist-migration-request.v1","playlist":"SET","entries":[{"title":"Critical","artist":"11th Hour","version":"Original"},{"title":"Critical","artist":"11th Hour","version":"Original"},{"title":"Missing","artist":"A","version":"Original"},{"title":"Critical","artist":"11th Hour"}]});
    let r = huaidj_library_inventory::workflow::playlist(&i, &q).unwrap();
    assert_eq!(r["entries"][0]["object_refs"], json!(["one"]));
    assert_eq!(r["entries"][1]["object_refs"], json!(["one"]));
    assert_eq!(r["entries"][2]["state"], "missing");
    assert_eq!(r["entries"][3]["state"], "ambiguous");
    assert_eq!(r["entries"].as_array().unwrap().len(), 4);
}
#[test]
fn suggestions_preserve_manual_fields_and_keep_taste_separate() {
    let i = inventory();
    let before = serde_json::to_value(&i).unwrap();
    let q = json!({"schema":"mixtape.library-assistant-request.v1","profile_source":"user local preferences","preferred_genres":{"Dubstep":5},"use_context":"opening SET"});
    let r = huaidj_library_inventory::workflow::assistant(&i, &q).unwrap();
    assert_eq!(r["objects"][0]["protected"]["manual_rating"]["value"], 4);
    assert_eq!(r["objects"][0]["suggestions"]["taste_rating"], 5);
    assert_eq!(serde_json::to_value(&i).unwrap(), before);
    assert_eq!(r["can_write"], false);
}
#[test]
fn learned_suggestions_exclude_self_and_defer_without_enough_peers() {
    let original=inventory();let mut objects=vec![];
    for n in 0..3 {let mut o=original.objects[0].input.clone();o.object_ref=format!("peer-{n}");o.canonical_file_path=format!(r"C:\owned\peer-{n}.wav");o.library_protected.manual_rating=huaidj_library_inventory::Observation::known(json!(if n==0{5}else{1}));objects.push(o);}
    let snapshot=huaidj_library_inventory::SnapshotInput {schema:"mixtape.inventory-input.v1".into(),source_kind:SourceKind::SyntheticSnapshot,observed_at:None,version:None,objects,placements:vec![],source_assertions:json!({})};
    let raw=serde_json::to_vec(&snapshot).unwrap();let i=parse_snapshot(&raw,&hash(&raw),SourceKind::SyntheticSnapshot).unwrap();let before=serde_json::to_value(&i).unwrap();
    let mut request=json!({"schema":"mixtape.library-assistant-request.v1","profile_source":"frozen manual stars","preferred_genres":{},"use_context":null,"derive_from_manual_stars":true,"min_manual_examples":2});
    let result=huaidj_library_inventory::workflow::assistant(&i,&request).unwrap();assert_eq!(result["objects"][0]["suggestions"]["taste_rating"],1);assert_eq!(result["objects"][0]["suggestions"]["peer_evidence"].as_array().unwrap().len(),2);assert_eq!(result["objects"][0]["protected"]["manual_rating"]["value"],5);assert_eq!(serde_json::to_value(&i).unwrap(),before);
    request["min_manual_examples"]=json!(3);let result=huaidj_library_inventory::workflow::assistant(&i,&request).unwrap();assert!(result["objects"][0]["suggestions"]["taste_rating"].is_null());
}
#[test]
fn full_inventory_exceeds_old_pilot_cap_and_matches_explicit_paths() {
    let i = inventory();
    let mut objects = Vec::new();
    for n in 0..10000 {
        let mut o = i.objects[0].input.clone();
        o.object_ref = format!("track-{n}");
        o.canonical_file_path = format!(r"C:\owned\track-{n}.wav");
        o.historical_track_id = Some(o.object_ref.clone());
        objects.push(o);
    }
    let snapshot = huaidj_library_inventory::SnapshotInput {
        schema: "mixtape.inventory-input.v1".into(),
        source_kind: SourceKind::SyntheticSnapshot,
        observed_at: None,
        version: None,
        objects,
        placements: vec![],
        source_assertions: json!({"synthetic":true}),
    };
    let raw = serde_json::to_vec(&snapshot).unwrap();
    let full = parse_snapshot(&raw, &hash(&raw), SourceKind::SyntheticSnapshot).unwrap();
    assert_eq!(full.objects.len(), 10000);
    let q = json!({"schema":"mixtape.playlist-migration-request.v1","playlist":"paths","entries":[{"path":r"C:\owned\track-9999.wav"}]});
    let r = huaidj_library_inventory::workflow::playlist(&full, &q).unwrap();
    assert_eq!(r["entries"][0]["object_refs"], json!(["track-9999"]));
}
#[test]
fn supplied_path_and_scoped_id_must_agree_without_merging_databases() {
    let i = inventory();
    let q = json!({"schema":"mixtape.playlist-migration-request.v1","playlist":"ids","entries":[
        {"path":r"C:\owned\one.wav","track_id":"one","source_namespace":"fixture","database_uuid":"db-fixture"},
        {"path":r"C:\owned\one.wav","track_id":"one","source_namespace":"fixture","database_uuid":"different-db"},
        {"path":r"C:\owned\missing.wav","title":"Critical","artist":"11th Hour","version":"Original"}]});
    let r = huaidj_library_inventory::workflow::playlist(&i, &q).unwrap();
    assert_eq!(r["entries"][0]["state"], "matched");
    assert_eq!(r["entries"][1]["state"], "ambiguous");
    assert_eq!(r["entries"][2]["state"], "ambiguous");
}
#[test] fn scoped_identity_selects_exact_record_while_path_only_remains_ambiguous() {
    let i=inventory();let mut snapshot=huaidj_library_inventory::SnapshotInput {schema:"mixtape.inventory-input.v1".into(),source_kind:SourceKind::SyntheticSnapshot,observed_at:None,version:None,objects:i.objects.iter().map(|o|o.input.clone()).collect(),placements:vec![],source_assertions:json!({})};
    snapshot.objects[1].canonical_file_path=snapshot.objects[0].canonical_file_path.clone();let bytes=serde_json::to_vec(&snapshot).unwrap();let i=parse_snapshot(&bytes,&hash(&bytes),SourceKind::SyntheticSnapshot).unwrap();
    let q=json!({"schema":"mixtape.playlist-migration-request.v1","playlist":"exact existing ID","entries":[{"path":r"C:\owned\one.wav","track_id":"one","source_namespace":"fixture","database_uuid":"db-fixture"},{"path":r"C:\owned\one.wav"}]});
    let r=huaidj_library_inventory::workflow::playlist(&i,&q).unwrap();assert_eq!(r["entries"][0]["state"],"matched");assert_eq!(r["entries"][0]["object_refs"],json!(["one"]));assert_eq!(r["entries"][1]["state"],"ambiguous");
}
#[test]
fn m3u_normalizes_relative_paths_but_rejects_drive_escape_and_urls() {
    use std::path::Path;
    let r = huaidj_library_inventory::workflow::m3u(
        "#EXTM3U\n../audio/one.wav\n../audio/one.wav\n",
        Path::new(r"F:\music\lists"),
        "demo",
    )
    .unwrap();
    assert_eq!(r["entries"][0]["path"], r"F:\music\audio\one.wav");
    assert_eq!(r["entries"][1]["path"], r["entries"][0]["path"]);
    for text in [
        "../../../../escape.wav",
        "https://example.com/audio.wav",
        r"\\server\share\one.wav",
    ] {
        assert!(huaidj_library_inventory::workflow::m3u(
            text,
            Path::new(r"F:\music\lists"),
            "demo"
        )
        .is_err());
    }
}
