mod common;
use huaidj_identity_cover::{lineage::*, source_index::*, *};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
fn root() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!(
        "recover-full-lineage-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&p).unwrap();
    p
}
fn setup() -> (PathBuf, SourceFacts, ExistingTrack, LineageRequest) {
    let p = root();
    let (b, _, _) = common::fixture(Some(common::metadata()), &common::png(), 0);
    let source = p.join("old.ncm");
    let target = p.join("renamed.wav");
    let receipt = p.join("receipt.json");
    fs::write(&source, &b).unwrap();
    fs::write(&target, b"RIFF\x10\0\0\0WAVEfmt SYNTHETIC").unwrap();
    let r = ConversionReceipt {
        schema: "mixtape.conversion-lineage.v1".into(),
        source_path: "historical/original.ncm".into(),
        target_path: "historical/old-name.wav".into(),
        source_sha256: ncm::sha256(&b),
        target_sha256: ncm::sha256(&fs::read(&target).unwrap()),
    };
    let bytes = serde_json::to_vec(&r).unwrap();
    fs::write(&receipt, &bytes).unwrap();
    let s = inspect_path(&source, 1048576).unwrap();
    let t = ExistingTrack {
        track_id: "same-existing-ID".into(),
        path: target.to_str().unwrap().into(),
        file_sha256: Some(r.target_sha256),
        metadata: s.metadata.clone(),
        rating: Some(5),
        cue_fingerprint: "same-cue".into(),
        grid_fingerprint: "same-grid".into(),
        playlist_fingerprint: "same-playlist".into(),
        ..Default::default()
    };
    let q = LineageRequest {
        schema: "mixtape.lineage-verification-request.v1".into(),
        source_roots: vec![p.to_str().unwrap().into()],
        target_roots: vec![p.to_str().unwrap().into()],
        entries: vec![LineageEntry {
            source_path: source.to_str().unwrap().into(),
            target_path: target.to_str().unwrap().into(),
            receipt_path: receipt.to_str().unwrap().into(),
            expected_receipt_sha256: ncm::sha256(&bytes),
        }],
        max_file_bytes: 1048576,
        cancel_file: None,
    };
    (p, s, t, q)
}
#[test]
fn whole_source_and_target_verified_without_decrypt_or_writes() {
    let (p, s, t, q) = setup();
    let before = fs::read(&q.entries[0].source_path).unwrap();
    let proof =
        verify_full_lineage(std::slice::from_ref(&s), std::slice::from_ref(&t), &q).unwrap();
    let e = proof[0].evidence();
    assert_eq!(e.source_sha256, ncm::sha256(&before));
    assert_ne!(e.source_sha256, s.prefix_sha256);
    assert_eq!(e.source_bytes_hashed, before.len() as u64);
    assert_eq!(e.target_bytes_hashed, fs::metadata(&t.path).unwrap().len());
    assert_eq!(e.hash_scope, "full_source_and_target_file");
    assert_eq!(fs::read(&q.entries[0].source_path).unwrap(), before);
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn payload_change_same_prefix_is_rejected_by_full_sha() {
    let (p, s, t, q) = setup();
    let path = &q.entries[0].source_path;
    let mut b = fs::read(path).unwrap();
    let last = b.len() - 1;
    b[last] ^= 1;
    fs::write(path, &b).unwrap();
    let current = inspect_path(&PathBuf::from(path), 1048576).unwrap();
    assert_eq!(current.prefix_sha256, s.prefix_sha256);
    assert_eq!(
        verify_full_lineage(&[s], &[t], &q).unwrap_err(),
        "source_full_sha_conflict"
    );
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn target_and_receipt_mismatch_are_rejected() {
    let (p, s, t, mut q) = setup();
    q.entries[0].expected_receipt_sha256 = "b".repeat(64);
    assert_eq!(
        verify_full_lineage(std::slice::from_ref(&s), std::slice::from_ref(&t), &q).unwrap_err(),
        "receipt_sha_conflict"
    );
    q.entries[0].expected_receipt_sha256 =
        ncm::sha256(&fs::read(&q.entries[0].receipt_path).unwrap());
    fs::write(&t.path, b"RIFF\x10\0\0\0WAVEchanged").unwrap();
    assert_eq!(
        verify_full_lineage(&[s], &[t], &q).unwrap_err(),
        "target_full_sha_conflict"
    );
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn explicit_roots_size_and_cancel_are_enforced() {
    let (p, s, t, mut q) = setup();
    q.target_roots = vec![p.join("not-a-root").to_str().unwrap().into()];
    assert!(verify_full_lineage(std::slice::from_ref(&s), std::slice::from_ref(&t), &q).is_err());
    q.target_roots = vec![p.to_str().unwrap().into()];
    q.max_file_bytes = 1;
    assert!(verify_full_lineage(std::slice::from_ref(&s), std::slice::from_ref(&t), &q).is_err());
    q.max_file_bytes = 1048576;
    let marker = p.join("cancel");
    fs::write(&marker, []).unwrap();
    q.cancel_file = Some(marker.to_str().unwrap().into());
    assert_eq!(
        verify_full_lineage(&[s], &[t], &q).unwrap_err(),
        "cancelled"
    );
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn full_lineage_binds_renamed_track_and_retains_conflicts() {
    let (p, s, mut t, q) = setup();
    let proof =
        verify_full_lineage(std::slice::from_ref(&s), std::slice::from_ref(&t), &q).unwrap();
    let protected = t.clone();
    t.metadata = Metadata::default();
    let plan = plan_recovery_with_full_lineage(
        std::slice::from_ref(&s),
        std::slice::from_ref(&t),
        &[],
        &proof,
        || false,
    );
    assert_eq!(
        plan.decisions[0].candidates[0].match_class,
        "verified_lineage"
    );
    assert_eq!(plan.decisions[0].protected_track, t);
    assert!(plan.decisions[0].candidates[0].full_lineage.is_some());
    assert!(!plan.decisions[0].write_eligible);
    t.metadata = protected.metadata;
    t.metadata.version = Some("radio edit".into());
    let plan = plan_recovery_with_full_lineage(&[s], &[t], &[], &proof, || false);
    assert_eq!(
        plan.decisions[0].candidates[0].match_class,
        "conflicting_candidate"
    );
    fs::remove_dir_all(p).unwrap();
}
