use huaidj_library_inventory::{hash, parse_snapshot, SourceKind};
use serde_json::json;
#[test]
fn official_page_quote_unknown_version_and_tax_never_become_zero_total() {
    let u = json!({"observed":false,"value":null});
    let known = |v| json!({"observed":true,"value":v});
    let input = json!({"schema":"mixtape.inventory-input.v1","source_kind":"synthetic_snapshot","observed_at":null,"version":null,"objects":[{"object_ref":"one","source_namespace":"fixture","canonical_file_path":r"C:\owned\one.wav","expected_before":{"size":null,"mtime_ns":null,"full_sha256":null,"file_identity":null},"historical_track_id":"one","historical_uuid":"uuid","file_tags":u,"library_protected":{"title":known(json!("Critical")),"artist":known(json!("11th Hour")),"album":u,"version":u,"cues":u,"grid":u,"manual_rating":u,"notes":u,"genre":u},"source_assertions":{},"quality_observation":u,"scanner_report_sha256":null,"uncertainty":[]}],"placements":[],"source_assertions":{}});
    let raw = serde_json::to_vec(&input).unwrap();
    let i = parse_snapshot(&raw, &hash(&raw), SourceKind::SyntheticSnapshot).unwrap();
    let dir = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!(
            "merchant-unit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("page.json");
    let mut page = json!({"schema":"mixtape.public-merchant-page.v1","url":"https://11thour.bandcamp.com/track/critical","provider":"Bandcamp","title":"Critical","artist":"11th Hour","album":"Wayfinder EP","version":null,"duration_seconds":257,"formats":["FLAC","MP3"],"sample_rate":48000,"bits":16,"amount":"1.00","currency":"USD","price_kind":"minimum_or_more","observed_epoch":100,"observation_source":"official_public_product_page","tax_state":"unknown_checkout","territory_eligibility":"unknown"});
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    page["observed_epoch"] = json!(now);
    let request = |sha: String| json!({"schema":"mixtape.merchant-review-request.v1","observed_epoch":now,"territory":"CN","budget_limit_cny_cents":null,"pages":[{"object_ref":"one","path":path,"sha256":sha}]});
    let bytes = serde_json::to_vec(&page).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let r = huaidj_library_inventory::merchant_review::review(&i, &request(hash(&bytes))).unwrap();
    assert_eq!(
        r["products"][0]["recording_match_state"],
        "recording_version_unknown"
    );
    assert!(r["budget"]["complete_total_cny_cents"].is_null());
    assert_eq!(r["unknown_price_is_zero"], false);
    let mut stale = request(hash(&bytes));
    stale["observed_epoch"] = json!(100);
    assert!(huaidj_library_inventory::merchant_review::review(&i, &stale).is_err());
    page["amount"] = json!("0");
    let bytes = serde_json::to_vec(&page).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    assert!(
        huaidj_library_inventory::merchant_review::review(&i, &request(hash(&bytes))).is_err()
    );
    page["amount"] = json!("1.00");
    page["url"] = json!("https://11thour.bandcamp.com.attacker.example/track/critical");
    let bytes = serde_json::to_vec(&page).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    assert!(
        huaidj_library_inventory::merchant_review::review(&i, &request(hash(&bytes))).is_err()
    );
}
