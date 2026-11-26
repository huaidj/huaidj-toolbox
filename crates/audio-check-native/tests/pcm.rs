use huaidj_audio_check_native::PcmAccumulator;
use huaidj_job_core::ErrorCode;
fn bytes(values: &[f64]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}
#[test]
fn split_samples_retain_v42_overload_peak_rms_and_count() {
    let b = bytes(&[1.25, -0.5, 0.000001, 0.0]);
    let mut a = PcmAccumulator::new(44100, 1, 4).unwrap();
    for c in b.chunks(3) {
        a.push(c).unwrap();
    }
    let f = a.finish().unwrap();
    assert_eq!(f.samples, 4);
    assert_eq!(f.sample_frames, 4);
    assert_eq!(f.clipped_samples, 1);
    assert_eq!(f.sample_peak_linear, 1.25);
    assert!((f.rms_linear.unwrap() - (1.812500000001_f64 / 4.0).sqrt()).abs() < 1e-12);
    assert!((f.peak_dbfs.unwrap() - 20.0 * 1.25_f64.log10()).abs() < 1e-12);
    assert!((f.decoded_seconds - 4.0 / 44100.0).abs() < 1e-12);
}
#[test]
fn silence_uses_null_db_and_explicit_state() {
    let mut a = PcmAccumulator::new(48000, 2, 4).unwrap();
    a.push(&bytes(&[0.0; 4])).unwrap();
    let f = a.finish().unwrap();
    assert_eq!(f.samples, 4);
    assert_eq!(f.sample_frames, 2);
    assert!(f.silent);
    assert!(f.peak_dbfs.is_none() && f.rms_dbfs.is_none());
    assert_eq!(f.rms_linear, Some(0.0));
    assert_eq!(f.rms_zero_reason.as_deref(), Some("silent"));
    assert!(serde_json::to_string(&f).unwrap().contains("null"));
}
#[test]
fn nonfinite_input_poison_cannot_be_ignored() {
    for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut a = PcmAccumulator::new(44100, 1, 4).unwrap();
        a.push(&bytes(&[0.5])).unwrap();
        assert_eq!(
            a.push(&bytes(&[v])).unwrap_err().code,
            ErrorCode::IntegrityFailure
        );
        assert_eq!(a.finish().unwrap_err().code, ErrorCode::IntegrityFailure);
    }
}
#[test]
fn finite_energy_overflow_is_rejected() {
    let mut a = PcmAccumulator::new(44100, 1, 1).unwrap();
    assert_eq!(
        a.push(&bytes(&[f64::MAX])).unwrap_err().code,
        ErrorCode::IntegrityFailure
    );
    assert!(a.finish().is_err());
}
#[test]
fn empty_and_trailing_partial_samples_are_not_statistics() {
    assert!(PcmAccumulator::new(44100, 1, 4).unwrap().finish().is_err());
    let mut a = PcmAccumulator::new(44100, 1, 4).unwrap();
    a.push(&bytes(&[0.5])).unwrap();
    a.push(&[0; 7]).unwrap();
    assert!(a.finish().is_err());
}
#[test]
fn incomplete_interleaved_channel_frame_is_rejected() {
    let mut a = PcmAccumulator::new(44100, 2, 4).unwrap();
    a.push(&bytes(&[0.1, 0.2, 0.3])).unwrap();
    assert!(a.finish().is_err());
}
#[test]
fn sample_limit_poison_is_inspection_limit_not_complete() {
    let mut a = PcmAccumulator::new(44100, 1, 2).unwrap();
    assert_eq!(
        a.push(&bytes(&[0.1, 0.2, 0.3])).unwrap_err().code,
        ErrorCode::LimitExceeded
    );
    assert_eq!(a.finish().unwrap_err().code, ErrorCode::LimitExceeded);
}
#[test]
fn invalid_source_parameters_and_policy_are_rejected() {
    for (rate, ch, cap) in [
        (0, 1, 4),
        (44100, 0, 4),
        (384001, 1, 4),
        (44100, 9, 4),
        (44100, 1, 0),
        (44100, 1, 384000 * 8 * 86400 + 1),
    ] {
        assert_eq!(
            PcmAccumulator::new(rate, ch, cap).unwrap_err().code,
            ErrorCode::InvalidRequest
        );
    }
}
#[test]
fn squared_underflow_does_not_turn_nonzero_source_into_silence() {
    let mut a = PcmAccumulator::new(44100, 1, 1).unwrap();
    a.push(&bytes(&[1e-300])).unwrap();
    let f = a.finish().unwrap();
    assert!(!f.silent && f.peak_dbfs.is_some());
    assert!(f.rms_linear.is_none() && f.rms_dbfs.is_none());
    assert_eq!(
        f.rms_zero_reason.as_deref(),
        Some("below_f64_squared_precision")
    );
}
