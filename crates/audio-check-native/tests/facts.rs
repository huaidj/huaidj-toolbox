use huaidj_audio_check_native::{container_consistency, probe_facts, riff_integrity};
use huaidj_job_core::ErrorCode;
use std::io::Cursor;
#[test]
fn renamed_mp3_and_wrapped_mp3_are_distinct() {
    assert_eq!(
        container_consistency("wav", "mp3", "mp3"),
        "extension_mismatch"
    );
    assert_eq!(
        container_consistency("wav", "wav", "mp3"),
        "lossy_codec_in_lossless_container"
    );
    assert_eq!(
        container_consistency("mp3", "mp3", "mp3"),
        "lossy_codec_in_native_container"
    );
    assert_eq!(container_consistency("weird", "mp3", "mp3"), "unchecked");
}
#[test]
fn actual_probe_keeps_provenance_unknown() {
    let f=probe_facts(br#"{"format":{"format_name":"wav","duration":"3.0"},"streams":[{"index":0,"codec_type":"audio","codec_name":"pcm_s16le","sample_rate":"44100","channels":1}]}"#).unwrap();
    assert_eq!(f.container, "wav");
    assert_eq!(f.streams[0].codec, "pcm_s16le");
    assert_eq!(f.source_authenticity, "unknown");
    assert_eq!(f.streams[0].compression, "lossless_family");
}
#[test]
fn malformed_or_non_audio_probe_is_not_healthy() {
    for b in [b"garbage".as_slice(),br#"{"format":{"format_name":"wav"},"streams":[]}"#,br#"{"format":{"format_name":"wav"},"streams":[{"codec_type":"video","codec_name":"h264"}]}"#]{assert!(probe_facts(b).is_err());}
}
#[test]
fn probe_limits_and_missing_codec_cannot_fabricate_facts() {
    let many = serde_json::json!({"format":{"format_name":"wav"},"streams":(0..33).map(|i|serde_json::json!({"index":i,"codec_type":"audio","codec_name":"mp3"})).collect::<Vec<_>>()});
    assert_eq!(
        probe_facts(&serde_json::to_vec(&many).unwrap())
            .unwrap_err()
            .code,
        ErrorCode::LimitExceeded
    );
    assert!(
        probe_facts(br#"{"format":{"format_name":"wav"},"streams":[{"codec_type":"audio"}]}"#)
            .is_err()
    );
}
#[test]
fn wave_declared_length_and_chunk_length_are_bounded() {
    let mut b = b"RIFF\x10\0\0\0WAVEdata\x04\0\0\0test".to_vec();
    assert_eq!(
        riff_integrity(&mut Cursor::new(&b), b.len() as u64).unwrap(),
        "bounded_riff_lengths"
    );
    b.pop();
    assert_eq!(
        riff_integrity(&mut Cursor::new(&b), b.len() as u64)
            .unwrap_err()
            .code,
        ErrorCode::IntegrityFailure
    );
    let mut b = b"RIFF\x10\0\0\0WAVEdata\xff\xff\xff\x7ftest".to_vec();
    assert!(riff_integrity(&mut Cursor::new(&b), b.len() as u64).is_err());
    b[0] = b'x';
    assert_eq!(
        riff_integrity(&mut Cursor::new(&b), b.len() as u64).unwrap(),
        "not_riff"
    );
}
