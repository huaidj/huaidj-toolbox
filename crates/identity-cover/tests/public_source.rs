//! Synthetic provider contract tests; explicitly not live cover correctness evidence.
use huaidj_identity_cover::{
    inspect_ncm,
    public_source::{acquisition::*, transport::*},
    Metadata,
};
use serde_json::{json, Value};
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
const REC: &str = "c31a5e2b-0bf8-32e0-8aeb-ef4ba9973932";
const REL: &str = "76df3287-6cda-33eb-8e9a-044b5e15ffdd";
#[test]
fn catalog_suffix_requires_matching_title_and_exact_release_label_number() {
    let mut target=Metadata{title:Some("Press F".into()),artists:vec!["Doctor Jeep".into()],album:Some("Mozambique EP [DRX003]".into()),..Default::default()};
    let rec=json!({"id":REC,"title":"Press F","artist-credit":[{"name":"Doctor Jeep"}]});
    let release=json!({"title":"Mozambique EP","label-info":[{"catalog-number":"DRX003"}],"media":[{"tracks":[{"recording":rec}]}]});
    let supported=huaidj_identity_cover::public_source::assess(&target,&rec,Some(&release));
    assert_eq!(supported["state"],"identityUncertain");assert_eq!(supported["raw_target"],json!(target));assert_eq!(supported["verified_identifier"],false);
    for album in ["Mozambique EP [Wrong]","Other EP [DRX003]","Mozambique EP [Deluxe]","Mozambique EP / Other"] {target.album=Some(album.into());assert_eq!(huaidj_identity_cover::public_source::assess(&target,&rec,Some(&release))["state"],"wrong");}
    target.album=Some("Mozambique EP [DRX003]".into());let mut no_label=release.clone();no_label["label-info"]=json!([]);assert_eq!(huaidj_identity_cover::public_source::assess(&target,&rec,Some(&no_label))["state"],"wrong");
}
#[test]
fn explicit_multi_artist_credit_matches_slash_metadata_without_verifying_identity() {
    let target=Metadata{title:Some("Dorado".into()),artists:vec!["doctor jeep/Fixate".into()],duration_ms:Some(330000),..Default::default()};
    let raw=target.clone();let recording=json!({"id":REC,"title":"Dorado","length":330100,"artist-credit":[{"name":"Doctor Jeep","joinphrase":" & "},{"name":"Fixate"}]});
    let good=huaidj_identity_cover::public_source::assess(&target,&recording,None);
    assert_eq!(good["state"],"identityUncertain");assert_eq!(good["verified_identifier"],false);assert_eq!(good["raw_target"],json!(raw));
    let mut wrong=recording.clone();wrong["artist-credit"][1]["name"]=json!("Other Artist");assert_eq!(huaidj_identity_cover::public_source::assess(&target,&wrong,None)["state"],"wrong");
    let mut wrong=recording.clone();wrong["length"]=json!(341000);assert!(huaidj_identity_cover::public_source::assess(&target,&wrong,None)["reasons"].as_array().unwrap().contains(&json!("duration_conflict")));
    let mut wrong=recording.clone();wrong["title"]=json!("Dorado (Live)");assert_eq!(huaidj_identity_cover::public_source::assess(&target,&wrong,None)["state"],"wrong");
}
fn dir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let p = std::env::temp_dir().join(format!(
        "source-contract-{}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&p).unwrap();
    p
}
fn fixture_png() -> Vec<u8> {
    let b = include_bytes!("../../../fixtures/history/synthetic-v2/original.ncm");
    inspect_ncm(&mut Cursor::new(b), b.len() as u64)
        .unwrap()
        .cover_bytes
}
fn req(root: &Path) -> Request {
    Request {
        previous_source: None,
        schema: "mixtape.public-cover-request.v1".into(),
        target: Target {
            track_id: "synthetic-only".into(),
            uuid: "synthetic-only".into(),
            raw_path: "C:\\合成 中文 space\\Beyonce\u{301} Ａ 😀.mp3".into(),
            metadata: Metadata {
                title: Some("Synthetic Song (Radio Edit)".into()),
                artists: vec!["Beyoncé 中文 Ａ 😀".into()],
                album: Some("Synthetic Single".into()),
                ..Default::default()
            },
            protected: json!({"notes":"手工原值 e\u{301} Ａ 😀","stars":4}),
            inventory: root.join("synthetic-inventory"),
            inventory_sha256: "synthetic".into(),
        },
        route: Route::Direct,
        cache: root.join("cache"),
        recording: Some(REC.into()),
        release: Some(REL.into()),
        cancel_marker: root.join("cancel.json"),
    }
}
struct Provider {
    mode: &'static str,
    calls: usize,
}
impl Transport for Provider {
    fn get(&mut self, url: &str, _: usize, _: &Path) -> Result<Reply, Fault> {
        self.calls += 1;
        if ["timeout", "unreachable", "refusal", "rateLimit"].contains(&self.mode) {
            return Err(fault(self.mode, "synthetic_transport"));
        }
        let r = json!({"id":REC,"title":if self.mode=="wrong_version"{"Synthetic Song (Live)"}else{"Synthetic Song (Radio Edit)"},"artist-credit":[{"name":"Beyoncé 中文 Ａ 😀"}],"releases":[{"id":REL,"title":"Synthetic Single"}]});
        let mut status = 200;
        let mut mime = "application/json";
        let body = if self.mode == "no_candidate" {
            status = 404;
            b"{}".to_vec()
        } else if url.contains("recording?") {
            serde_json::to_vec(&json!({"recordings":[r]})).unwrap()
        } else if url.contains("release?recording=") {
            serde_json::to_vec(&json!({"release-count":1,"release-offset":0,"releases":[{"id":REL,"title":"Synthetic Single"}]})).unwrap()
        } else if url.contains("musicbrainz.org/ws/2/release/") {
            serde_json::to_vec(&json!({"id":REL,"title":"Synthetic Single","media":[{"tracks":[{"recording":r}]}]})).unwrap()
        } else if url.ends_with("-500.jpg") {
            mime = "image/png";
            fixture_png()
        } else {
            serde_json::to_vec(&json!({"release":format!("https://musicbrainz.org/release/{REL}"),"images":[{"id":"100","approved":true,"front":true,"types":["Front"]},{"id":"101","approved":true,"front":false,"types":["Back"]}]})).unwrap()
        };
        Ok(Reply {
            status,
            content_type: mime.into(),
            redirects: vec![],
            final_url: url.into(), redirect_evidence:vec![],
            body,
        })
    }
}
fn run_new(root: &Path, r: &Request, t: &mut impl Transport, label: &str) -> Value {
    let out = root.join(label);
    fs::create_dir(&out).unwrap();
    run(r, &out, root, t).unwrap()
}
#[test]
fn recording_release_browse_is_explicit_bounded_and_offline_reusable() {
    let p=dir();let mut r=req(&p);r.release=None;
    let mut provider=Provider{mode:"good",calls:0};
    let first=run_new(&p,&r,&mut provider,"browse");
    assert_eq!(provider.calls,2);assert!(first["images"].as_array().unwrap().is_empty());
    assert_eq!(first["recordings"][0]["release_list"]["provider_count"],1);
    assert_eq!(first["recordings"][0]["release_list"]["complete"],true);
    r.route=Route::Offline;let mut never=Provider{mode:"refusal",calls:0};
    let saved=run_new(&p,&r,&mut never,"browse-offline");assert_eq!(never.calls,0);assert_eq!(saved["recordings"],first["recordings"]);
    r.release=Some("00000000-0000-0000-0000-000000000000".into());
    let wrong=run_new(&p,&r,&mut never,"outside");assert_eq!(wrong["fault"]["stage"],"release_not_in_recording_candidates");assert_eq!(never.calls,0);
    assert!(wrong["images"].as_array().unwrap().is_empty());
}
#[test]
fn complete_synthetic_acquisition_offline_reuse_raw_preservation_and_tamper() {
    let p = dir();
    let mut r = req(&p);
    let mut provider = Provider {
        mode: "good",
        calls: 0,
    };
    let v = run_new(&p, &r, &mut provider, "first");
    assert_eq!(provider.calls, 4);
    assert_eq!(v["status"], "identityUncertain");
    assert_eq!(v["images"].as_array().unwrap().len(), 1);
    assert_eq!(v["images"][0]["provider_front_asserted"], true);
    assert_eq!(v["images"][0]["front_role_verified"], false);
    assert_eq!(v["verified_identifier"], false);
    assert_eq!(v["target"], json!(&r.target));
    r.route = Route::Offline;
    let mut blocked = Provider {
        mode: "refusal",
        calls: 0,
    };
    let offline = run_new(&p, &r, &mut blocked, "offline");
    assert_eq!(blocked.calls, 0);
    assert_eq!(offline["images"][0]["sha256"], v["images"][0]["sha256"]);
    assert!(offline["observations"]
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v["mode"] == "cache"));
    let url = query_url(&r.target.metadata).unwrap();
    let meta = p
        .join("cache")
        .join(format!("{}.json", hash(url.as_bytes())));
    let entry: Value = serde_json::from_slice(&fs::read(meta).unwrap()).unwrap();
    fs::write(
        p.join("cache")
            .join(format!("{}.body", entry["body_sha256"].as_str().unwrap())),
        b"tamper",
    )
    .unwrap();
    let changed = run_new(&p, &r, &mut blocked, "tampered");
    assert_eq!(changed["status"], "cacheTamper");
    assert_eq!(blocked.calls, 0);
}
#[test]
fn wrong_version_has_no_download_and_no_front_promotion() {
    let p = dir();
    let mut t = Provider {
        mode: "wrong_version",
        calls: 0,
    };
    let v = run_new(&p, &req(&p), &mut t, "wrong");
    assert_eq!(v["status"], "wrong");
    assert_eq!(t.calls, 2);
    assert!(v["images"].as_array().unwrap().is_empty());
}
#[test]
fn no_candidate_is_cacheable_but_refusal_rate_limit_timeout_and_unreachable_are_distinct() {
    for mode in [
        "no_candidate",
        "refusal",
        "rateLimit",
        "timeout",
        "unreachable",
    ] {
        let p = dir();
        let r = req(&p);
        let mut t = Provider { mode, calls: 0 };
        let v = run_new(&p, &r, &mut t, "failure");
        assert_eq!(
            v["status"],
            if mode == "no_candidate" {
                "noCandidate"
            } else {
                mode
            }
        );
        assert!(v["images"].as_array().unwrap().is_empty());
        assert_eq!(t.calls, 1);
    }
}
#[test]
fn cancellation_stops_before_provider_and_resume_is_fresh() {
    let p = dir();
    let r = req(&p);
    fs::write(&r.cancel_marker, b"{\"cancel_requested\":true}").unwrap();
    let mut t = Provider {
        mode: "good",
        calls: 0,
    };
    let v = run_new(&p, &r, &mut t, "cancelled");
    assert_eq!(v["status"], "cancelled");
    assert_eq!(t.calls, 0);
    let mut next = r.clone();
    next.cancel_marker = p.join("new-not-cancelled.json");
    let resumed = run_new(&p, &next, &mut t, "resume");
    assert_eq!(resumed["status"], "identityUncertain");
    assert_eq!(t.calls, 4);
    assert!(r.cancel_marker.exists());
}
#[test]
fn actual_unicode_files_and_raw_manual_metadata_survive_offline_reports() {
    let p = dir();
    let names = [
        "中文 space Beyoncé Ａ 😀.mp3",
        "中文 space Beyonce\u{301} A 😀.mp3",
    ];
    for (n, name) in names.iter().enumerate() {
        let path = p.join(name);
        fs::write(&path, b"synthetic path fixture, not audio").unwrap();
        let mut r = req(&p);
        r.target.raw_path = path.to_str().unwrap().into();
        r.target.metadata.title = Some(format!("中文 title e\u{301} Ａ 😀 {n}"));
        r.target.metadata.version = Some("混合 Radio Edit e\u{301} Ａ 😀".into());
        r.target.protected = json!({"raw_path":r.target.raw_path,"manual_notes":"原值 e\u{301} Beyoncé Ａ 😀","stars":5});
        r.route = Route::Offline;
        let mut t = Provider {
            mode: "refusal",
            calls: 0,
        };
        let v = run_new(&p, &r, &mut t, &format!("raw-{n}"));
        assert_eq!(v["status"], "cacheMiss");
        assert_eq!(v["target"], json!(r.target));
        assert_eq!(t.calls, 0);
        assert_eq!(
            fs::read(&path).unwrap(),
            b"synthetic path fixture, not audio"
        );
    }
    assert_ne!(names[0], names[1]);
    assert!(p.join(names[0]).exists() && p.join(names[1]).exists());
}

#[test]
fn unverified_cache_provenance_never_becomes_authenticated_acquisition() {
    let p = dir();
    let mut r = req(&p);
    let mut t = Provider {
        mode: "good",
        calls: 0,
    };
    let original = run_new(&p, &r, &mut t, "initial");
    assert_eq!(original["acquisition_evidence"], "synthetic_fixture");
    for entry in fs::read_dir(&r.cache).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|v| v.to_str()) == Some("json") {
            let mut v: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            v["network_evidence"] = json!("retained_real_http_reply_offline_fixture");
            fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
        }
    }
    r.route = Route::Offline;
    let mut blocked = Provider {
        mode: "refusal",
        calls: 0,
    };
    let replay = run_new(&p, &r, &mut blocked, "unverified");
    assert_eq!(
        replay["acquisition_evidence"],
        "unverified_cache_or_no_candidate"
    );
    assert_eq!(blocked.calls, 0);
    assert_eq!(replay["verified_identifier"], false);
}

#[test]
fn edited_cached_https_labels_cannot_promote_synthetic_origin() {
    let p = dir();
    let mut r = req(&p);
    let mut t = Provider {
        mode: "good",
        calls: 0,
    };
    let original = run_new(&p, &r, &mut t, "initial");
    assert_eq!(original["images"].as_array().unwrap().len(), 1);
    for entry in fs::read_dir(&r.cache).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|x| x.to_str()) == Some("json") {
            let mut v: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            v["network_evidence"] = json!("authenticated_https");
            fs::write(path, serde_json::to_vec(&v).unwrap()).unwrap();
        }
    }
    r.route = Route::Offline;
    let mut blocked = Provider {
        mode: "refusal",
        calls: 0,
    };
    let changed = run_new(&p, &r, &mut blocked, "edited");
    assert_ne!(
        changed["acquisition_evidence"],
        "public_https_or_no_candidate"
    );
    assert_eq!(blocked.calls, 0);
}

#[test]
fn cached_foreign_final_or_intermediate_release_never_exposes_image() {
    for intermediate in [false, true] {
        let p = dir();
        let mut r = req(&p);
        let mut t = Provider {
            mode: "good",
            calls: 0,
        };
        let original = run_new(&p, &r, &mut t, "initial");
        assert_eq!(original["images"].as_array().unwrap().len(), 1);
        let url = format!("https://coverartarchive.org/release/{REL}/100-500.jpg");
        let metadata = r.cache.join(format!("{}.json", hash(url.as_bytes())));
        let mut v: Value = serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
        let foreign =
            "https://archive.org/download/mbid-00000000-0000-0000-0000-000000000099/foreign.jpg";
        v["reply"]["redirects"] = if intermediate {
            json!([foreign, url])
        } else {
            json!([foreign])
        };
        v["reply"]["final_url"] = json!(if intermediate { url.as_str() } else { foreign });
        fs::write(metadata, serde_json::to_vec(&v).unwrap()).unwrap();
        r.route = Route::Offline;
        let mut blocked = Provider {
            mode: "refusal",
            calls: 0,
        };
        let changed = run_new(&p, &r, &mut blocked, "edited");
        assert!(changed["images"].as_array().unwrap().is_empty());
        assert_eq!(blocked.calls, 0);
    }
}

#[test]
fn transport_label_is_not_an_actual_https_capability() {
    struct Claimed(Provider);
    impl Transport for Claimed {
        fn evidence_kind(&self) -> &'static str {
            "authenticated_https"
        }
        fn get(&mut self, u: &str, n: usize, c: &Path) -> Result<Reply, Fault> {
            self.0.get(u, n, c)
        }
    }
    let p = dir();
    let r = req(&p);
    let mut t = Claimed(Provider {
        mode: "good",
        calls: 0,
    });
    let v = run_new(&p, &r, &mut t, "claimed");
    assert_ne!(v["acquisition_evidence"], "public_https_or_no_candidate");
}

#[test]
fn saved_result_request_and_image_rebinding_cannot_reuse_integrity() {
    let p = dir();
    let r = req(&p);
    let mut t = Provider {
        mode: "good",
        calls: 0,
    };
    let original = run_new(&p, &r, &mut t, "saved");
    let out = p.join("saved");
    validate_saved(&p, &out, &r, &original).unwrap();
    let mut changed = original.clone();
    changed["acquisition_evidence"] = json!("public_https_or_no_candidate");
    for o in changed["observations"].as_array_mut().unwrap() {
        o["origin_verified"] = json!(true);
    }
    assert!(validate_saved(&p, &out, &r, &changed).is_err());
    let mut target = r.clone();
    target.target.metadata.version = Some("new remix".into());
    changed = original.clone();
    changed["target"] = json!(target.target);
    changed["request_sha256"] = json!(hash(&serde_json::to_vec(&target).unwrap()));
    assert!(validate_saved(&p, &out, &target, &changed).is_err());
    let image = Path::new(original["images"][0]["path"].as_str().unwrap());
    fs::write(image, b"edited").unwrap();
    changed = original.clone();
    changed["images"][0]["sha256"] = json!(hash(b"edited"));
    assert!(validate_saved(&p, &out, &r, &changed).is_err());
    assert!(validate_saved(&p, &out, &r, &original).is_err());
}
