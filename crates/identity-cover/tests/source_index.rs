mod common;
use huaidj_identity_cover::source_index::*;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
fn root() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!(
        "recover-index-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&p).unwrap();
    p
}
fn request(p: &std::path::Path) -> ScanRequest {
    ScanRequest {
        schema: "mixtape.recover-request.v1".into(),
        roots: vec![p.to_str().unwrap().into()],
        files: vec![SourceEntry {
            path: p.join("x.ncm").to_str().unwrap().into(),
            expected_prefix_sha256: None,
            expected_file_identity: None,
        }],
        max_files: 100,
        max_file_bytes: 1024 * 1024,
        page_size: 1,
        cancel_file: None,
    }
}
#[test]
fn manifest_identity_pages_and_preservation() {
    let p = root();
    let (b, _, _) = common::fixture(Some(common::metadata()), &common::png(), 0);
    fs::write(p.join("x.ncm"), &b).unwrap();
    let mut q = request(&p);
    let s = scan(&q).unwrap();
    assert!(s.complete);
    assert_eq!(s.processed_count, 1);
    assert_eq!(s.pages_processed, 1);
    assert!(s.sources[0]
        .source_identity
        .as_deref()
        .unwrap()
        .contains(':'));
    q.files[0].expected_prefix_sha256 = Some("a".repeat(64));
    let bad = scan(&q).unwrap();
    assert!(bad.sources.is_empty());
    assert_eq!(bad.rejected[0].status, "changed_source");
    assert_eq!(fs::read(p.join("x.ncm")).unwrap(), b);
    fs::remove_dir_all(&p).unwrap();
}
#[test]
fn root_escape_missing_and_limits_are_explicit() {
    let p = root();
    let mut q = request(&p);
    q.files[0].path = p
        .parent()
        .unwrap()
        .join("outside.ncm")
        .to_str()
        .unwrap()
        .into();
    let s = scan(&q).unwrap();
    assert_eq!(s.rejected[0].status, "outside_explicit_roots");
    q.max_files = 0;
    assert!(scan(&q).is_err());
    fs::remove_dir_all(&p).unwrap();
}
#[test]
fn cancellation_partial_not_complete() {
    let p = root();
    let mut q = request(&p);
    let marker = p.join("cancel");
    fs::write(&marker, []).unwrap();
    q.cancel_file = Some(marker.to_str().unwrap().into());
    let s = scan(&q).unwrap();
    assert!(!s.complete);
    assert_eq!(s.processed_count, 0);
    fs::remove_dir_all(&p).unwrap();
}

#[test]
fn resealed_scan_cannot_forge_any_live_source_fact_or_remove_path() {
    let p = root();
    let (bytes, _, _) = common::fixture(Some(common::metadata()), &common::png(), 0);
    fs::write(p.join("x.ncm"), bytes).unwrap();
    let original = scan(&request(&p)).unwrap();
    verify_sources(&original.sources).unwrap();
    let mutations = [
        "title",
        "artists",
        "album",
        "version",
        "music_id",
        "album_id",
        "artist_ids",
        "id_namespace",
        "duration_ms",
        "album_pic_url",
        "metadata_status",
        "provider",
        "format",
        "audio_offset",
        "cover_width",
        "cover_validation",
        "reasons",
        "source_path",
    ];
    for field in mutations {
        let mut value = serde_json::to_value(&original).unwrap();
        let f = &mut value["sources"][0];
        match field {
            "artists" | "artist_ids" => f["metadata"][field] = serde_json::json!(["FORGED"]),
            "duration_ms" => f["metadata"][field] = serde_json::json!(1),
            "metadata_status" | "provider" | "format" | "cover_validation" => {
                f[field] = serde_json::json!("FORGED")
            }
            "audio_offset" | "cover_width" => f[field] = serde_json::json!(999),
            "reasons" => f[field] = serde_json::json!(["FORGED"]),
            "source_path" => f[field] = serde_json::Value::Null,
            _ => f["metadata"][field] = serde_json::json!("FORGED"),
        }
        let mut forged: ScanResult = serde_json::from_value(value).unwrap();
        seal_scan(&mut forged);
        verify_scan(&forged).unwrap(); // checksum validity does not establish authenticity
        assert!(
            verify_sources(&forged.sources).is_err(),
            "accepted forged {field}"
        );
    }
    fs::remove_dir_all(p).unwrap();
}
