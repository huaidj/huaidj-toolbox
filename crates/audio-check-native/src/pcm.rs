//! Derived from sealed v42 audio_check::pcm_stats and its sample-domain dB calculation.
//! Exact original source/notice files are retained in reference/, with differing
//! generated GPL and original MIT/Apache declarations recorded in REUSE_INTAKE.
//! Adapter changes: chunks, typed/latched errors, actual-rate limit, channel frames,
//! explicit zero-energy precision. No true-peak/LUFS or source-quality inference.
use crate::error;
use huaidj_job_core::{ErrorCode, JobError};
use serde::Serialize;
pub const ORIGINAL_SAMPLE_LIMIT: u64 = 384000 * 8 * 86400;

#[derive(Debug, Serialize)]
pub struct PcmFacts {
    pub sample_rate_hz: u32,
    pub channels: u32,
    pub samples: u64,
    pub sample_frames: u64,
    pub sample_peak_linear: f64,
    pub peak_dbfs: Option<f64>,
    pub rms_linear: Option<f64>,
    pub rms_dbfs: Option<f64>,
    pub rms_zero_reason: Option<String>,
    pub clipped_samples: u64,
    pub silent: bool,
    pub decoded_seconds: f64,
    pub statistics_scope: String,
    pub clipping_definition: String,
    pub max_samples: u64,
}
#[derive(Debug)]
pub struct PcmAccumulator {
    samples: u64,
    peak: f64,
    sum_squares: f64,
    clipped: u64,
    carry: Vec<u8>,
    sample_rate_hz: u32,
    channels: u32,
    max_samples: u64,
    failed: Option<JobError>,
}
impl PcmAccumulator {
    pub fn new(rate: u32, channels: u32, max_samples: u64) -> Result<Self, JobError> {
        if !(1..=384000).contains(&rate)
            || !(1..=8).contains(&channels)
            || !(1..=ORIGINAL_SAMPLE_LIMIT).contains(&max_samples)
        {
            return Err(error(
                ErrorCode::InvalidRequest,
                "PCM source parameters or sample policy outside supported limits",
            ));
        }
        Ok(Self {
            samples: 0,
            peak: 0.0,
            sum_squares: 0.0,
            clipped: 0,
            carry: Vec::with_capacity(8),
            sample_rate_hz: rate,
            channels,
            max_samples: max_samples.min(u64::from(rate) * u64::from(channels) * 86400),
            failed: None,
        })
    }
    fn reject<T>(&mut self, code: ErrorCode, detail: &str) -> Result<T, JobError> {
        let e = error(code, detail);
        self.failed = Some(e.clone());
        Err(e)
    }
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), JobError> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        // This byte-carry/finite/checked-count/peak/energy/threshold loop is adapted
        // directly from the retained sealed algorithm, rather than replacing it.
        for byte in chunk {
            self.carry.push(*byte);
            if self.carry.len() == 8 {
                let value = f64::from_le_bytes(
                    self.carry
                        .as_slice()
                        .try_into()
                        .expect("eight-byte PCM carry"),
                );
                self.carry.clear();
                if !value.is_finite() {
                    return self.reject(
                        ErrorCode::IntegrityFailure,
                        "decoder yielded nonfinite PCM sample",
                    );
                }
                self.samples = match self.samples.checked_add(1) {
                    Some(n) => n,
                    None => {
                        return self
                            .reject(ErrorCode::LimitExceeded, "PCM sample counter overflow");
                    }
                };
                if self.samples > self.max_samples {
                    return self.reject(
                        ErrorCode::LimitExceeded,
                        "PCM sample inspection bound reached; complete statistics unknown",
                    );
                }
                self.peak = self.peak.max(value.abs());
                self.sum_squares += value * value;
                if !self.sum_squares.is_finite() {
                    return self.reject(ErrorCode::IntegrityFailure, "PCM energy is not finite");
                }
                self.clipped += u64::from(value.abs() >= 1.0);
            }
        }
        Ok(())
    }
    pub fn finish(self) -> Result<PcmFacts, JobError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        if !self.carry.is_empty()
            || self.samples == 0
            || !self.samples.is_multiple_of(u64::from(self.channels))
        {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "PCM is empty, has partial samples or incomplete channel frames",
            ));
        }
        let silent = self.peak == 0.0;
        let rms = (self.sum_squares / self.samples as f64).sqrt();
        let zero_reason = if rms > 0.0 {
            None
        } else if silent {
            Some("silent".into())
        } else {
            Some("below_f64_squared_precision".into())
        };
        let db = |v: f64| (v > 0.0).then(|| 20.0 * v.log10());
        Ok(PcmFacts {
            sample_rate_hz: self.sample_rate_hz,
            channels: self.channels,
            samples: self.samples,
            sample_frames: self.samples / u64::from(self.channels),
            sample_peak_linear: self.peak,
            peak_dbfs: db(self.peak),
            rms_linear: if rms > 0.0 || silent { Some(rms) } else { None },
            rms_dbfs: db(rms),
            rms_zero_reason: zero_reason,
            clipped_samples: self.clipped,
            silent,
            decoded_seconds: self.samples as f64
                / f64::from(self.channels)
                / f64::from(self.sample_rate_hz),
            statistics_scope:
                "first_audio_stream_interleaved_sample_peak_rms_not_true_peak_lufs_or_master".into(),
            clipping_definition: "abs(sample)>=1.0_threshold_count_not_flat_top_or_true_peak"
                .into(),
            max_samples: self.max_samples,
        })
    }
}
