mod common;
use huaidj_identity_cover::{target_audio::*, *};
use std::{
    fs,
    io::{Cursor, Read, Seek, SeekFrom},
};
fn chunk(b: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
    b.extend(id);
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    if data.len() % 2 == 1 {
        b.push(0);
    }
}
fn wav(tags: &[(&str, &str)], image: bool) -> Vec<u8> {
    let mut b = b"RIFF\0\0\0\0WAVE".to_vec();
    let mut fmt = vec![];
    fmt.extend(1u16.to_le_bytes());
    fmt.extend(2u16.to_le_bytes());
    fmt.extend(44100u32.to_le_bytes());
    fmt.extend(176400u32.to_le_bytes());
    fmt.extend(4u16.to_le_bytes());
    fmt.extend(16u16.to_le_bytes());
    chunk(&mut b, b"fmt ", &fmt);
    let mut info = b"INFO".to_vec();
    for (k, v) in tags {
        let mut text = v.as_bytes().to_vec();
        text.push(0);
        chunk(&mut info, k.as_bytes().try_into().unwrap(), &text);
    }
    chunk(&mut b, b"LIST", &info);
    chunk(&mut b, b"data", &vec![0; 176400]);
    if image {
        let mut payload = vec![0];
        payload.extend(b"image/png\0\x03\0");
        payload.extend(common::png());
        let mut frames = b"APIC".to_vec();
        frames.extend((payload.len() as u32).to_be_bytes());
        frames.extend([0, 0]);
        frames.extend(payload);
        let n = frames.len();
        let mut id3 = b"ID3\x03\0\0".to_vec();
        id3.extend([
            (n >> 21) as u8 & 127,
            (n >> 14) as u8 & 127,
            (n >> 7) as u8 & 127,
            n as u8 & 127,
        ]);
        id3.extend(frames);
        chunk(&mut b, b"id3 ", &id3);
    }
    let len = b.len() - 8;
    b[4..8].copy_from_slice(&(len as u32).to_le_bytes());
    b
}
struct DataTrap {
    c: Cursor<Vec<u8>>,
    start: u64,
    end: u64,
}
impl Read for DataTrap {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let p = self.c.position();
        assert!(
            !(p < self.end && p + b.len() as u64 > self.start),
            "read PCM while parsing metadata"
        );
        self.c.read(b)
    }
}
impl Seek for DataTrap {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        self.c.seek(p)
    }
}
#[test]
fn live_fields_cover_duration_and_data_seek_only() {
    let b = wav(
        &[
            ("INAM", "Critical"),
            ("IART", "11th Hour"),
            ("IPRD", "DUPLOC ARTILLERY 2"),
        ],
        true,
    );
    let at = b.windows(4).position(|x| x == b"data").unwrap() as u64 + 8;
    let mut r = DataTrap {
        c: Cursor::new(b.clone()),
        start: at,
        end: at + 176400,
    };
    let f = inspect_wav(&mut r, b.len() as u64).unwrap();
    assert_eq!(f.metadata.title.as_deref(), Some("Critical"));
    assert_eq!(f.metadata.artists, vec!["11th Hour"]);
    assert_eq!(f.metadata.album.as_deref(), Some("DUPLOC ARTILLERY 2"));
    assert_eq!(f.duration_us, 1_000_000);
    assert_eq!(f.artworks.len(), 1);
    assert_eq!(f.artworks[0].width, Some(1));
    assert!(!f.current_db_verified);
    assert!(!f.audio_decoded);
    assert!(f.metadata.music_id.is_none());
}
#[test]
fn empty_unicode_conflicts_padding_and_damage_are_explicit() {
    let b = wav(&[], false);
    let f = inspect_wav(&mut Cursor::new(&b), b.len() as u64).unwrap();
    assert!(f.metadata.title.is_none());
    assert!(f.artworks.is_empty());
    let b = wav(
        &[
            ("INAM", "Cafe\u{301}"),
            ("INAM", "Live"),
            ("IART", "艺术家"),
        ],
        false,
    );
    let f = inspect_wav(&mut Cursor::new(&b), b.len() as u64).unwrap();
    assert_eq!(f.metadata.artists, vec!["艺术家"]);
    assert!(f.conflicts.contains(&"tag_title_conflict".into()));
    let mut bad = b.clone();
    bad[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(inspect_wav(&mut Cursor::new(&bad), bad.len() as u64).is_err());
    for n in [0, 11, b.len() - 1] {
        assert!(inspect_wav(&mut Cursor::new(&b[..n]), n as u64).is_err());
    }
}
#[test]
fn explicit_request_snapshot_anchor_full_hash_and_input_unchanged() {
    let p = std::env::temp_dir().join(format!("target-probe-{}", std::process::id()));
    fs::create_dir(&p).unwrap();
    let b = wav(&[("INAM", "A"), ("IART", "DJ")], false);
    let path = p.join("renamed.wav");
    fs::write(&path, &b).unwrap();
    let t = ExistingTrack {
        track_id: "actual-export-id".into(),
        path: path.to_str().unwrap().into(),
        file_sha256: Some(huaidj_identity_cover::ncm::sha256(&b)),
        ..Default::default()
    };
    let mut q = TargetProbeRequest {
        schema: "mixtape.target-probe-request.v1".into(),
        roots: vec![p.to_str().unwrap().into()],
        entries: vec![TargetProbeEntry {
            track_id: t.track_id.clone(),
            path: t.path.clone(),
        }],
        max_files: 10,
        max_file_bytes: 1024 * 1024,
        page_size: 1,
        full_file_hash_opt_in: true,
        cancel_file: None,
    };
    let f = probe_targets(std::slice::from_ref(&t), &q).unwrap();
    assert_eq!(f[0].full_sha256, t.file_sha256.clone().unwrap());
    assert_eq!(f[0].bytes_hashed, b.len() as u64);
    assert!(!f[0].file_identity.is_empty());
    assert_eq!(fs::read(&path).unwrap(), b);
    q.full_file_hash_opt_in = false;
    assert!(probe_targets(std::slice::from_ref(&t), &q).is_err());
    q.full_file_hash_opt_in = true;
    let mut bad = t.clone();
    bad.file_sha256 = None;
    assert!(probe_targets(&[bad], &q).is_err());
    q.entries.push(q.entries[0].clone());
    assert!(probe_targets(&[t], &q).is_err());
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn target_evidence_is_conservative_and_never_overwrites_snapshot() {
    let mut meta = common::metadata();
    meta["duration"] = serde_json::json!(1000);
    let (ncm, _, _) = common::fixture(Some(meta), &common::png(), 0);
    let source = inspect_ncm(&mut Cursor::new(&ncm), ncm.len() as u64).unwrap();
    let b = wav(&[("INAM", "A"), ("IART", "DJ"), ("IPRD", "Release")], false);
    let mut f = inspect_wav(&mut Cursor::new(&b), b.len() as u64).unwrap();
    f.track_id = "historical-id".into();
    f.snapshot_path = "renamed.wav".into();
    let t = ExistingTrack {
        track_id: f.track_id.clone(),
        path: f.snapshot_path.clone(),
        cue_fingerprint: "unknown".into(),
        metadata: Metadata {
            title: Some("A".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let p = plan_recovery_with_target_evidence(
        std::slice::from_ref(&source),
        std::slice::from_ref(&t),
        &[],
        &[],
        None,
        std::slice::from_ref(&f),
        || false,
    );
    assert_eq!(p.decisions[0].protected_track, t);
    assert!(t.metadata.artists.is_empty());
    assert_eq!(
        p.decisions[0].candidates[0].match_class,
        "metadata_candidate"
    );
    assert_eq!(p.decisions[0].candidates[0].confidence, "needs_review");
    assert!(!p.decisions[0].write_eligible);
    assert_eq!(p.decisions[0].target_observation.as_ref().unwrap(), &f);
    let mut conflict = t.clone();
    conflict.metadata.album = Some("Other release".into());
    conflict.metadata.version = Some("Live".into());
    let p = plan_recovery_with_target_evidence(
        std::slice::from_ref(&source),
        &[conflict],
        &[],
        &[],
        None,
        std::slice::from_ref(&f),
        || false,
    );
    assert_eq!(
        p.decisions[0].candidates[0].match_class,
        "conflicting_candidate"
    );
    let mut ids = t.clone();
    ids.metadata = source.metadata.clone();
    let p = plan_recovery_with_target_evidence(
        std::slice::from_ref(&source),
        &[ids],
        &[],
        &[],
        None,
        std::slice::from_ref(&f),
        || false,
    );
    assert_eq!(
        p.decisions[0].candidates[0].match_class,
        "metadata_candidate"
    );
    assert_eq!(p.decisions[0].candidates[0].confidence, "needs_review");
    let empty = wav(&[], false);
    let mut no = inspect_wav(&mut Cursor::new(&empty), empty.len() as u64).unwrap();
    no.track_id = t.track_id.clone();
    no.snapshot_path = t.path.clone();
    let p = plan_recovery_with_target_evidence(
        std::slice::from_ref(&source),
        std::slice::from_ref(&t),
        &[],
        &[],
        None,
        &[no],
        || false,
    );
    assert_eq!(p.unresolved_count, 1);
    let mut other = t.clone();
    other.track_id = "other-id".into();
    let mut other_f = f.clone();
    other_f.track_id = other.track_id.clone();
    let p = plan_recovery_with_target_evidence(
        &[source],
        &[t, other],
        &[],
        &[],
        None,
        &[f, other_f],
        || false,
    );
    assert_eq!(p.decisions.len(), 2);
    assert!(p.decisions.iter().all(|d| d
        .reasons
        .contains(&"duplicate_path_requires_per_track_review".into())));
}

#[test]
fn id3_v3_v4_conflicting_text_flags_and_metadata_limits() {
    fn with_tag(version: u8, flags: u8, payload: &[u8], size_override: Option<u32>) -> Vec<u8> {
        let mut b = wav(&[("INAM", "A"), ("IART", "DJ")], false);
        let mut frames = b"TIT2".to_vec();
        let n = payload.len() as u32;
        if version == 3 {
            frames.extend(n.to_be_bytes());
        } else {
            frames.extend([
                (n >> 21) as u8 & 127,
                (n >> 14) as u8 & 127,
                (n >> 7) as u8 & 127,
                n as u8 & 127,
            ]);
        }
        frames.extend([0, 0]);
        frames.extend(payload);
        let n = frames.len();
        let mut tag = vec![b'I', b'D', b'3', version, 0, flags];
        tag.extend([
            (n >> 21) as u8 & 127,
            (n >> 14) as u8 & 127,
            (n >> 7) as u8 & 127,
            n as u8 & 127,
        ]);
        tag.extend(frames);
        let at = b.len();
        chunk(&mut b, b"id3 ", &tag);
        if let Some(size) = size_override {
            b[at + 4..at + 8].copy_from_slice(&size.to_le_bytes());
        }
        let n = b.len() - 8;
        b[4..8].copy_from_slice(&(n as u32).to_le_bytes());
        b
    }
    for version in [3, 4] {
        let b = with_tag(version, 0, b"\x03A", None);
        let f = inspect_wav(&mut Cursor::new(&b), b.len() as u64).unwrap();
        assert!(f.conflicts.is_empty());
        assert_eq!(f.observations.len(), 3);
        let b = with_tag(version, 0, b"\x03A (Live)", None);
        let f = inspect_wav(&mut Cursor::new(&b), b.len() as u64).unwrap();
        assert!(f.conflicts.contains(&"tag_title_conflict".into()));
        let b = with_tag(version, 0x80, b"\x03A", None);
        assert_eq!(
            inspect_wav(&mut Cursor::new(&b), b.len() as u64).unwrap_err(),
            "target_id3_flags_unsupported"
        );
    }
    let b = with_tag(3, 0, b"\x03A", Some(u32::MAX));
    assert!(inspect_wav(&mut Cursor::new(&b), b.len() as u64).is_err());
    let mut b = wav(&[], false);
    chunk(&mut b, b"LIST", &vec![0; 4 * 1024 * 1024]);
    let n = b.len() - 8;
    b[4..8].copy_from_slice(&(n as u32).to_le_bytes());
    assert_eq!(
        inspect_wav(&mut Cursor::new(&b), b.len() as u64).unwrap_err(),
        "target_metadata_limit"
    );
}

#[test]
fn target_requests_cancel_and_same_name_wrong_bytes_never_bind() {
    let p = std::env::temp_dir().join(format!("target-boundary-{}", std::process::id()));
    fs::create_dir(&p).unwrap();
    let a = p.join("one");
    let b = p.join("two");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let bytes = wav(&[("INAM", "A"), ("IART", "DJ")], false);
    let other = wav(&[("INAM", "A (Live)"), ("IART", "DJ")], false);
    let path = a.join("same.wav");
    let wrong = b.join("same.wav");
    fs::write(&path, &bytes).unwrap();
    fs::write(&wrong, &other).unwrap();
    let t = ExistingTrack {
        track_id: "same-name".into(),
        path: path.to_str().unwrap().into(),
        file_sha256: Some(ncm::sha256(&bytes)),
        ..Default::default()
    };
    let mut q = TargetProbeRequest {
        schema: "mixtape.target-probe-request.v1".into(),
        roots: vec![p.to_str().unwrap().into()],
        entries: vec![TargetProbeEntry {
            track_id: t.track_id.clone(),
            path: wrong.to_str().unwrap().into(),
        }],
        max_files: 10,
        max_file_bytes: 1048576,
        page_size: 1,
        full_file_hash_opt_in: true,
        cancel_file: None,
    };
    assert!(probe_targets(std::slice::from_ref(&t), &q).is_err());
    q.entries[0].path = t.path.clone();
    let marker = p.join("cancel");
    fs::write(&marker, []).unwrap();
    q.cancel_file = Some(marker.to_str().unwrap().into());
    assert_eq!(
        probe_targets(std::slice::from_ref(&t), &q).unwrap_err(),
        "cancelled"
    );
    q.cancel_file = None;
    let mut altered = t.clone();
    altered.file_sha256 = Some("a".repeat(64));
    assert_eq!(
        probe_targets(&[altered], &q).unwrap_err(),
        "target_snapshot_anchor_conflict"
    );
    assert!(probe_targets(&[t.clone(), t], &q).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(fs::read(&wrong).unwrap(), other);
    fs::remove_dir_all(p).unwrap();
}
