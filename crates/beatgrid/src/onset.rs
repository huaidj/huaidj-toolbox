//! 起音强度包络（onset strength envelope）：短时傅里叶频谱通量。
//!
//! 经典做法（Dixon 2006 起）：对每帧幅度谱取"正差分之和"作为起音强度，再减去局部均值
//! 得到零均值的 novelty。本模块只负责产出包络，节拍/相位估计在 [`crate::tempo`]。
//!
//! 参数：FFT 1024、跳步 256（22.05 kHz 下约 11.6 ms/帧、约 86 帧/秒），Hann 窗。
//! **时间戳取帧中心**（`(frame·hop + N/2)/sr`）：这是相位不受窗长系统性偏移的关键，
//! 否则"自算首拍"会整体偏早约半个窗长（真机验证时约 30 ms）。
//!
//! 该帧率对 60–200 BPM（拍周期 0.3–1.0 s，即 26–86 帧）的相位分辨率足够（1 帧 ≈ 1.5% 拍）。

use rustfft::num_complex::Complex32;
use rustfft::FftPlanner;

/// 起音包络（时间戳 = 帧中心）。
#[derive(Debug, Clone)]
pub struct OnsetEnvelope {
    /// 原始频谱通量（未去均值）。
    pub raw: Vec<f32>,
    /// 帧跳步（源样本数）。
    pub hop: usize,
    /// FFT 窗长（源样本数）。
    pub window: usize,
    /// 处理用采样率（等于传入的采样率）。
    pub sample_rate: u32,
}

impl OnsetEnvelope {
    /// 帧率（帧/秒）。
    pub fn fps(&self) -> f64 {
        self.sample_rate as f64 / self.hop as f64
    }

    /// 帧索引（浮点）→ 秒（帧中心时间戳）。
    pub fn frame_time_secs(&self, frame: f64) -> f64 {
        (frame * self.hop as f64 + self.window as f64 * 0.5) / self.sample_rate as f64
    }

    /// 秒 → 帧索引（浮点，帧中心时间戳口径）。
    pub fn frame_of_time(&self, secs: f64) -> f64 {
        (secs * self.sample_rate as f64 - self.window as f64 * 0.5) / self.hop as f64
    }

    /// 第一帧/最后一帧的时间戳（秒）。
    pub fn first_frame_secs(&self) -> f64 {
        self.frame_time_secs(0.0)
    }

    pub fn last_frame_secs(&self) -> f64 {
        self.frame_time_secs(self.raw.len().saturating_sub(1) as f64)
    }

    /// 局部均值去势 + 半波整流后的 novelty（`window_secs` 为局部均值窗长）。
    pub fn novelty(&self, window_secs: f64) -> Vec<f32> {
        centered_rectified(
            &self.raw,
            (window_secs * self.fps()).round().max(1.0) as usize,
        )
    }

    /// 时间 `secs`（秒）处的 novelty 值（线性插值，越界返回 0）。
    pub fn novelty_at(&self, novelty: &[f32], secs: f64) -> f32 {
        interp(novelty, self.frame_of_time(secs))
    }
}

/// 计算频谱通量起音包络。`samples` 应为单声道、归一化 [-1,1] 的 PCM。
pub fn onset_envelope(samples: &[f32], sample_rate: u32) -> OnsetEnvelope {
    let n_fft = 1024usize;
    let hop = 256usize;
    let window: Vec<f32> = (0..n_fft)
        .map(|i| {
            let x = std::f32::consts::PI * 2.0 * i as f32 / (n_fft as f32 - 1.0);
            0.5 - 0.5 * x.cos()
        })
        .collect();

    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n_fft);
    let mut buffer = vec![Complex32::new(0.0, 0.0); n_fft];
    let bins = n_fft / 2;

    let n_frames = if samples.len() >= n_fft {
        (samples.len() - n_fft) / hop + 1
    } else {
        0
    };

    let mut prev: Vec<f32> = vec![0.0; bins];
    let mut mag: Vec<f32> = vec![0.0; bins];
    let mut flux = Vec::with_capacity(n_frames);

    for f in 0..n_frames {
        let start = f * hop;
        for i in 0..n_fft {
            buffer[i] = Complex32::new(samples[start + i] * window[i], 0.0);
        }
        fft.process(&mut buffer);
        for k in 0..bins {
            // k+1：跳掉 DC，避免直流漂移主导通量。
            mag[k] = buffer[k + 1].norm();
        }
        let mut sum = 0.0f32;
        for k in 0..bins {
            let d = mag[k] - prev[k];
            if d > 0.0 {
                sum += d;
            }
        }
        flux.push(sum / bins as f32);
        std::mem::swap(&mut prev, &mut mag);
    }

    OnsetEnvelope {
        raw: flux,
        hop,
        window: n_fft,
        sample_rate,
    }
}

/// 局部均值去势 + 半波整流（novelty）。
pub fn centered_rectified(raw: &[f32], window: usize) -> Vec<f32> {
    let n = raw.len();
    if n == 0 {
        return Vec::new();
    }
    let window = window.max(1);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let lo = i.saturating_sub(window / 2);
        let hi = (i + window / 2 + 1).min(n);
        let mut acc = 0.0f32;
        for v in &raw[lo..hi] {
            acc += *v;
        }
        let mean = acc / (hi - lo) as f32;
        let v = raw[i] - mean;
        out.push(if v > 0.0 { v } else { 0.0 });
    }
    out
}

/// 线性插值取值（越界返回 0）。
pub fn interp(values: &[f32], idx: f64) -> f32 {
    if values.is_empty() || idx < 0.0 {
        return 0.0;
    }
    let i0 = idx.floor() as usize;
    if i0 + 1 >= values.len() {
        return *values.last().unwrap_or(&0.0);
    }
    let frac = (idx - i0 as f64) as f32;
    values[i0] * (1.0 - frac) + values[i0 + 1] * frac
}
