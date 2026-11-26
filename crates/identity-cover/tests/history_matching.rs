mod common;
use huaidj_identity_cover::*;
use std::io::Cursor;
fn source() -> SourceFacts {
    let (b, _, _) = common::fixture(Some(common::metadata()), &common::png(), 0);
    inspect_ncm(&mut Cursor::new(&b), b.len() as u64).unwrap()
}
fn track(id: usize) -> ExistingTrack {
    ExistingTrack {
        track_id: id.to_string(),
        uuid: format!("uuid-{id}"),
        path: format!("renamed-{id}.wav"),
        file_identity: Some(format!("volume:file-{id}")),
        file_sha256: Some("a".repeat(64)),
        metadata: Metadata {
            title: Some("A".into()),
            artists: vec!["DJ".into()],
            album: Some("Release".into()),
            duration_ms: Some(180000),
            ..Default::default()
        },
        cue_fingerprint: "cue".into(),
        grid_fingerprint: "grid".into(),
        playlist_fingerprint: "playlist".into(),
        rating: Some(5),
        ..Default::default()
    }
}
#[test]
fn renamed_cross_format_metadata_is_review_not_filename() {
    let s = source();
    let mut t = track(1);
    t.path = "converted.mp3".into();
    let p = plan_recovery(std::slice::from_ref(&s), &[track(0), t.clone()], &[]);
    assert_eq!(p.scope_count, 2);
    assert_eq!(p.review_count, 2);
    assert_eq!(p.decisions[1].protected_track, t);
    assert!(!p.decisions[0].write_eligible);
    assert_eq!(
        p.decisions[0].candidates[0].match_class,
        "metadata_candidate"
    );
    let mut t = track(3);
    t.metadata = Metadata::default();
    t.path = "A - DJ.wav".into();
    assert_eq!(plan_recovery(&[s], &[t], &[]).unresolved_count, 1);
}
#[test]
fn ids_conflicts_versions_albums_and_duration_cannot_override() {
    let s = source();
    for field in ["version", "album", "duration", "song_id"] {
        let mut t = track(1);
        match field {
            "version" => t.metadata.version = Some("radio edit".into()),
            "album" => t.metadata.album = Some("Other release".into()),
            "duration" => t.metadata.duration_ms = Some(240000),
            _ => t.metadata.music_id = Some("102".into()),
        };
        let p = plan_recovery(std::slice::from_ref(&s), &[t], &[]);
        assert_eq!(p.decisions[0].status, "review_required");
        assert!(!p.decisions[0].write_eligible);
        assert!(p.decisions[0]
            .reasons
            .iter()
            .any(|r| r.contains("conflict")));
    }
}
#[test]
fn lineage_requires_exact_hashes_and_file_identity() {
    let s = source();
    let t = track(1);
    let l = VerifiedLineage {
        source_prefix_sha256: s.prefix_sha256.clone(),
        target_sha256: t.file_sha256.clone().unwrap(),
        target_file_identity: t.file_identity.clone().unwrap(),
        target_path: t.path.clone(),
        receipt_sha256: "b".repeat(64),
        hash_scope: "ncm_prefix_and_target_file".into(),
    };
    let p = plan_recovery(
        std::slice::from_ref(&s),
        std::slice::from_ref(&t),
        std::slice::from_ref(&l),
    );
    assert_eq!(
        p.decisions[0].candidates[0].match_class,
        "prefix_lineage_candidate"
    );
    let mut changed = l;
    changed.target_sha256 = "c".repeat(64);
    assert_eq!(
        plan_recovery(&[s], &[t], &[changed]).decisions[0].candidates[0].match_class,
        "metadata_candidate"
    );
}
#[test]
fn identifier_requires_song_and_album_release_no_conflict() {
    let s = source();
    let mut t = track(1);
    t.metadata.music_id = Some("101".into());
    t.metadata.album_id = Some("10".into());
    t.metadata.id_namespace = Some("netease_music".into());
    let p = plan_recovery(&[s], &[t], &[]);
    assert_eq!(
        p.decisions[0].candidates[0].match_class,
        "verified_identifier"
    );
    assert_eq!(p.decisions[0].status, "review_required");
}
#[test]
fn duplicates_path_id_sources_and_protected_fields() {
    let s = source();
    let mut t = track(2);
    t.path = track(1).path;
    let p = plan_recovery(&[s.clone(), s], &[track(1), t], &[]);
    assert_eq!(p.decisions.len(), 2);
    assert_eq!(p.decisions[0].candidates.len(), 1);
    assert!(p
        .decisions
        .iter()
        .all(|d| !d.write_eligible && d.status == "review_required"));
    assert!(p.decisions[0]
        .reasons
        .contains(&"duplicate_path_requires_per_track_review".into()));
}
#[test]
fn no_original_no_cover_and_corrupt_meta_unresolved() {
    let mut s = source();
    s.cover_bytes.clear();
    s.cover_sha256 = None;
    s.status = "no_cover".into();
    assert_eq!(plan_recovery(&[s], &[track(1)], &[]).unresolved_count, 1);
    assert_eq!(plan_recovery(&[], &[track(1)], &[]).unresolved_count, 1);
}
#[test]
fn scope_10001_conservation_and_hash_tamper() {
    let s = source();
    let tracks = (0..10001).map(track).collect::<Vec<_>>();
    let p = plan_recovery(&[s], &tracks, &[]);
    assert_eq!(p.scope_count, 10001);
    assert_eq!(p.processed_count, 10001);
    assert_eq!(p.review_count + p.unresolved_count, 10001);
    verify_plan(&p).unwrap();
    let mut bad = p;
    bad.decisions[0].protected_track.rating = Some(1);
    assert!(verify_plan(&bad).is_err());
}
#[test]
fn unicode_normalization_keeps_version_semantics() {
    assert_eq!(normalize("Cafe\u{301}  DJ"), normalize("CAFÉ DJ"));
    assert_ne!(normalize("A remix"), normalize("A radio"));
}
#[test]
fn shared_artwork_is_stored_once_for_many_tracks() {
    let p = plan_recovery(&[source()], &(0..10001).map(track).collect::<Vec<_>>(), &[]);
    assert_eq!(p.artworks.len(), 1);
}
#[test]
fn unknown_or_other_platform_id_namespace_never_verifies() {
    let s = source();
    let mut t = track(1);
    t.metadata.music_id = Some("101".into());
    t.metadata.album_id = Some("10".into());
    let p = plan_recovery(std::slice::from_ref(&s), std::slice::from_ref(&t), &[]);
    assert_eq!(
        p.decisions[0].candidates[0].match_class,
        "metadata_candidate"
    );
    t.metadata.id_namespace = Some("qq_music".into());
    let p = plan_recovery(&[s], &[t], &[]);
    assert!(p.decisions[0]
        .reasons
        .contains(&"id_namespace_conflict".into()));
}
#[test]
fn candidate_contains_reviewable_source_ids_and_metadata() {
    let p = plan_recovery(&[source()], &[track(1)], &[]);
    let c = &p.decisions[0].candidates[0];
    assert_eq!(c.source_metadata.music_id.as_deref(), Some("101"));
    assert_eq!(
        c.source_metadata.id_namespace.as_deref(),
        Some("netease_music")
    );
    assert_eq!(c.source_metadata.duration_ms, Some(180000));
    assert_eq!(c.cover_width, Some(1));
}
#[test]
fn mid_plan_cancellation_preserves_full_scope_and_partial_counts() {
    let mut calls = 0;
    let p = plan_recovery_with_cancel(
        &[source()],
        &(0..11).map(track).collect::<Vec<_>>(),
        &[],
        || {
            calls += 1;
            calls > 3
        },
    );
    assert!(!p.complete);
    assert_eq!(p.scope_count, 11);
    assert_eq!(p.processed_count, 3);
    assert_eq!(p.unprocessed_count, 8);
    assert_eq!(
        p.review_count + p.unresolved_count + p.unprocessed_count,
        11
    );
    verify_plan(&p).unwrap();
}
