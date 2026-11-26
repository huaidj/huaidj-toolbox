//! 单文件分析：解码 → 频谱/包络/位深统计 → 数值指标（不含判决）。
//!
//! 判决在 `detect.rs`。本模块只管"数"：PSD、墙（wall）、频带电平、分带立体声相关、
//! 镜像相关、HF 平坦度、块状度、包络相关、瞬态/pre-echo、有效位深。

use crate::dsp::{self, Fft};
use crate::pcm::{self, Tools};
use anyhow::{bail, Result};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct AnalyzeOptions {
    pub tools: Tools,
    /// 只分析前 N 秒（None = 全部）。
    pub max_seconds: Option<f64>,
    /// 最多分析多少个 FFT 窗（跨全曲均匀取样）。
    pub max_windows: usize,
    /// 位深统计使用的最大样本数。
    pub max_bitdepth_samples: usize,
    pub compute_sha256: bool,
}

impl AnalyzeOptions {
    pub fn new(tools: Tools) -> Self {
        Self {
            tools,
            max_seconds: None,
            max_windows: 600,
            max_bitdepth_samples: 2_000_000,
            compute_sha256: true,
        }
    }
}

/// 阈值集中处：所有阈值都在 T1–T8 夹具上校准（见 findings 报告 §夹具与阈值来源）。
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Thresholds {
    /// 墙最小落差（低于此不算墙）。
    pub wall_drop_db: f32,
    /// 判定"空心洞"的深度（墙上方相对 ref）。
    pub hole_db: f32,
    /// 墙陡度（dB/kHz），用于区分砖墙与自然衰减。
    pub wall_steep_db_per_khz: f32,
    /// 近奈奎斯特 2 kHz 内有内容（相对 ref）→ 视为延伸至奈奎斯特。
    pub top_content_rel_db: f32,
    /// 镜像相关的"疑似"阈值。
    pub mirror_r: f32,
    /// HF 平坦度"疑似噪声填充"阈值。
    pub hf_flatness: f32,
    /// pre-echo 疑似阈值（dB）。
    pub pre_echo_db: f32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            wall_drop_db: 22.0,
            hole_db: 40.0,
            wall_steep_db_per_khz: 150.0,
            top_content_rel_db: -50.0,
            mirror_r: 0.6,
            hf_flatness: 0.6,
            pre_echo_db: -12.0,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WallInfo {
    pub wall_hz: f32,
    pub drop_db: f32,
    pub steep_db_per_khz: f32,
    pub transition_lo_hz: f32,
    pub transition_hi_hz: f32,
    pub above_median_rel_db: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct BitDepthFacts {
    pub declared_bits: Option<u32>,
    pub grid_bits: u32,
    pub samples_checked: u64,
    pub integral_frac_by_bits: BTreeMap<String, f32>,
    pub low8_zero_frac: Option<f32>,
    pub effective_bits: u32,
    pub plausible_wrap: bool,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StereoFacts {
    pub is_mono: bool,
    pub band_corr: BTreeMap<String, f32>,
    pub hf_corr: Option<f32>,
    pub mid_corr: Option<f32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MirrorFacts {
    pub metric: String,
    pub best_axis_hz: f32,
    pub best_r: f32,
    pub top_axes: Vec<(f32, f32)>,
    pub compare_band_hz: (f32, f32),
    pub windows: usize,
    /// 命中的帧相位（0..3，值为 W/4 的整数倍偏移）。
    pub phase: u32,
    pub probe_windows: usize,
    pub probe_seconds: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BlockinessFacts {
    pub best_r: f32,
    pub best_lag_hz: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct TransientFacts {
    pub onsets: usize,
    pub pre_echo_ratio_db: Option<f32>,
    pub pre_echo_p90_db: Option<f32>,
    pub attack_slope_db: Option<f32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Metrics {
    pub decoded_seconds: f64,
    pub window_len: usize,
    pub df_hz: f64,
    pub nyquist_hz: f64,
    pub windows_used: usize,
    pub rms_dbfs: f32,
    pub peak_dbfs: f32,
    pub ref_db: f32,
    pub band_levels_rel_db: BTreeMap<String, f32>,
    pub noise_floor_rel_db: f32,
    pub top_content_rel_db: Option<f32>,
    /// 14–16.4 kHz 相对电平（dB，rel 800–6000 Hz）——第一代有损编码器截止下方的"健康段"。
    pub hf_low_band_rel_db: Option<f32>,
    /// 16.8–19.5 kHz 相对电平（dB，rel 800–6000 Hz）——若比上一段低 ≥20 dB 且上一段健康，
    /// 说明 16.6–18.7 kHz 附近存在**第一代编码器的低通悬崖**（二次编码的正证据）。
    pub hf_hole_band_rel_db: Option<f32>,
    pub wall: Option<WallInfo>,
    pub cutoff_hz: Option<f32>,
    pub cutoff_at_nyquist: bool,
    pub hf_floor_rel_db: Option<f32>,
    pub bitdepth: BitDepthFacts,
    pub stereo: StereoFacts,
    pub mirror: Option<MirrorFacts>,
    pub hf_flatness: Option<f32>,
    pub core_flatness: f32,
    pub envelope_corr: Option<f32>,
    pub blockiness: Option<BlockinessFacts>,
    pub transient: TransientFacts,
}

const BAND_EDGES_HZ: &[f64] = &[
    0.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 4000.0, 6000.0, 8000.0, 11000.0, 14000.0, 16000.0,
    18000.0, 20000.0, 21000.0, 22050.0, 24000.0, 28000.0, 32000.0, 40000.0, 48000.0, 96000.0,
];

const STEREO_EDGES_HZ: &[f64] = &[
    100.0, 500.0, 2000.0, 6000.0, 10000.0, 14000.0, 17000.0, 20000.0, 48000.0, 96000.0,
];

const ENV_EDGES_HZ: &[f64] = &[
    300.0, 1500.0, 3000.0, 6000.0, 9000.0, 12000.0, 15000.0, 17000.0, 19000.0, 21000.0, 23000.0,
    26000.0, 30000.0, 34000.0, 38000.0, 42000.0, 48000.0, 96000.0,
];

fn band_label(lo: f64, hi: f64) -> String {
    let f = |v: f64| -> String {
        if v >= 1000.0 {
            let k = v / 1000.0;
            if (k - k.round()).abs() < 1e-9 {
                format!("{}k", k.round() as i64)
            } else {
                format!("{:.2}", k).trim_end_matches('0').trim_end_matches('.').to_string() + "k"
            }
        } else {
            format!("{}", v as i64)
        }
    };
    format!("{}-{}", f(lo), f(hi))
}

fn stereo_bands(nyq: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for w in STEREO_EDGES_HZ.windows(2) {
        if w[0] >= nyq - 200.0 {
            break;
        }
        out.push((w[0], w[1].min(nyq - 100.0)));
    }
    out
}

/// 给定频带，返回包络网格中与之最匹配的 band 下标（按中点归属）。
fn env_band_index(lo: f64, hi: f64) -> Option<usize> {
    let mid = 0.5 * (lo + hi);
    ENV_EDGES_HZ
        .windows(2)
        .position(|w| mid >= w[0] && mid < w[1])
}

struct Analyzer {
    ch: usize,
    window_len: usize,
    hop: usize,
    bins: usize,
    df: f64,
    nyq: f64,
    block: usize,
    max_bitdepth_samples: usize,
    fft: Option<Fft>,
    windows: Vec<Vec<f32>>,
    env_bands: Vec<Vec<f32>>,
    stereo_idx: Vec<(f64, f64)>,
    stereo_acc: Vec<(f64, f64, f64, f64)>,
    mirror_axes: Vec<f64>,
    /// 每轴 (ΣRe, ΣIm, Σ|X(k)|², Σ|X(2a−k)|², 有效窗数)
    mirror_acc: Vec<(f64, f64, f64, f64, u64)>,
    /// 相位扫描折叠探针（窗口与主分析同长、hop = W/4，4 个相位各累积一份）：
    /// 真实的 STFT 折叠工具按固定帧栅格合成，相位不对齐时主分析的窗会跨帧，看不到关系；
    /// 扫 4 个相位等价于对齐任意 4 的倍数帧栅格。
    probe: FoldProbe,
    integral_counts: Vec<u64>,
    low8_zero: u64,
    low8_total: u64,
    samples_checked: u64,
    env: Vec<f32>,
    env_acc: f64,
    env_n: usize,
    sum_sq: f64,
    peak: f32,
    total_samples: u64,
    acc: Vec<f32>,
    acc_start: u64,
    frames_seen: u64,
    next_window: u64,
}

impl Analyzer {
    fn new(fs: f64, ch: usize, window_len: usize, hop: usize, max_bitdepth_samples: usize) -> Self {
        let bins = window_len / 2 + 1;
        let df = fs / window_len as f64;
        let nyq = fs / 2.0;
        Self {
            ch,
            window_len,
            hop,
            bins,
            df,
            nyq,
            block: (fs / 1000.0).round().max(1.0) as usize,
            max_bitdepth_samples,
            fft: Some(Fft::new(window_len)),
            windows: Vec::new(),
            env_bands: vec![Vec::new(); ENV_EDGES_HZ.len() - 1],
            stereo_idx: stereo_bands(nyq),
            stereo_acc: vec![(0.0, 0.0, 0.0, 0.0); stereo_bands(nyq).len()],
            mirror_axes: mirror_candidates(nyq),
            mirror_acc: vec![(0.0, 0.0, 0.0, 0.0, 0); mirror_candidates(nyq).len()],
            probe: FoldProbe::new(
                fs,
                ch,
                window_len,
                mirror_candidates(nyq),
                nyq,
                60.0,
            ),
            integral_counts: vec![0; 25],
            low8_zero: 0,
            low8_total: 0,
            samples_checked: 0,
            env: Vec::new(),
            env_acc: 0.0,
            env_n: 0,
            sum_sq: 0.0,
            peak: 0.0,
            total_samples: 0,
            acc: Vec::new(),
            acc_start: 0,
            frames_seen: 0,
            next_window: 0,
        }
    }

    fn feed(&mut self, samples: &[f32]) {
        let usable = samples.len() - samples.len() % self.ch;
        if usable == 0 {
            return;
        }
        let added = &samples[..usable];
        // 逐样本统计（mid 声道 RMS/峰值/1ms 包络/位深网格）
        for frame in added.chunks_exact(self.ch) {
            let a = frame[0];
            let b = if self.ch > 1 { frame[1] } else { a };
            let mid = 0.5 * (a + b) as f64;
            self.sum_sq += mid * mid;
            self.total_samples += 1;
            let am = a.abs().max(b.abs());
            if am > self.peak {
                self.peak = am;
            }
            self.env_acc += mid * mid;
            self.env_n += 1;
            if self.env_n >= self.block {
                self.env.push((self.env_acc / self.env_n as f64).sqrt() as f32);
                self.env_acc = 0.0;
                self.env_n = 0;
            }
            if self.samples_checked < self.max_bitdepth_samples as u64 {
                let x = a as f64;
                for bits in 1..=24usize {
                    let y = x * ((1u64 << bits) as f64);
                    // 网格判定：偏离 < 0.2% 步长即视为落在 2^-bits 网格上（含零样本）。
                    if (y - y.round()).abs() < 2e-3 {
                        self.integral_counts[bits] += 1;
                    }
                }
                if x != 0.0 {
                    let y = (x.abs() * ((1u64 << 23) as f64)).round() as u64;
                    self.low8_total += 1;
                    if y % 256 == 0 {
                        self.low8_zero += 1;
                    }
                }
                self.samples_checked += 1;
            }
        }
        self.acc.extend_from_slice(added);
        self.frames_seen += (usable / self.ch) as u64;
        self.probe.feed(added);
        while self.frames_seen >= self.next_window + self.window_len as u64 {
            let off = (self.next_window - self.acc_start) as usize * self.ch;
            let end = off + self.window_len * self.ch;
            let mut fft = self.fft.take().expect("fft present");
            process_window(
                &self.acc[off..end],
                self.ch,
                &mut fft,
                self.bins,
                self.df,
                self.window_len,
                self.nyq,
                &mut self.windows,
                &mut self.env_bands,
                &self.stereo_idx,
                &mut self.stereo_acc,
                &self.mirror_axes,
                &mut self.mirror_acc,
            );
            self.fft = Some(fft);
            self.next_window += self.hop as u64;
        }
        // 丢掉不会再用的前缀
        if self.next_window > self.acc_start {
            let drop_samples = (self.next_window - self.acc_start) as usize * self.ch;
            if drop_samples <= self.acc.len() {
                self.acc.drain(..drop_samples);
                self.acc_start = self.next_window;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn process_window(
    win: &[f32],
    ch: usize,
    fft: &mut Fft,
    bins: usize,
    df: f64,
    window_len: usize,
    nyq: f64,
    windows: &mut Vec<Vec<f32>>,
    env_bands: &mut [Vec<f32>],
    stereo_idx: &[(f64, f64)],
    stereo_acc: &mut [(f64, f64, f64, f64)],
    mirror_axes: &[f64],
    mirror_acc: &mut [(f64, f64, f64, f64, u64)],
) {
    let n = window_len;
    let mut mid = vec![0.0f32; n];
    let mut l = vec![0.0f32; n];
    let mut r = vec![0.0f32; n];
    for i in 0..n {
        let a = win[i * ch];
        let b = if ch > 1 { win[i * ch + 1] } else { a };
        l[i] = a;
        r[i] = b;
        mid[i] = 0.5 * (a + b);
    }
    let spec = fft.spectrum(&mid);
    let psd = fft.power_from(&spec);
    // K5：折叠镜像相位一致性（主分析，相位 0）
    for (ai, axis) in mirror_axes.iter().enumerate() {
        let axis = *axis;
        let slot = &mut mirror_acc[ai];
        fold_axis_accum(&spec, df, bins, nyq, axis, slot);
    }
    for (b, slot) in env_bands.iter_mut().enumerate() {
        let lo = ENV_EDGES_HZ[b];
        let hi = ENV_EDGES_HZ[b + 1];
        let (i0, i1) = dsp::bin_range(df, bins, lo, hi);
        let mut s = 0.0f64;
        for v in &psd[i0..=i1] {
            s += *v as f64;
        }
        slot.push(10.0 * ((s / (i1 - i0 + 1) as f64).max(1e-30)).log10() as f32);
    }
    let (pxx, pyy, pre, pim) = fft.cross_spectrum(&l, &r);
    for (bi, (lo, hi)) in stereo_idx.iter().enumerate() {
        let (i0, i1) = dsp::bin_range(df, bins, *lo, *hi);
        let (mut a, mut b, mut re, mut im) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for k in i0..=i1 {
            a += pxx[k] as f64;
            b += pyy[k] as f64;
            re += pre[k] as f64;
            im += pim[k] as f64;
        }
        let slot = &mut stereo_acc[bi];
        slot.0 += a;
        slot.1 += b;
        slot.2 += re;
        slot.3 += im;
    }
    windows.push(psd);
}

pub fn analyze_file(path: &Path, opts: &AnalyzeOptions) -> Result<Metrics> {
    let stream = pcm::probe(&opts.tools, path)?;
    let params = StreamParams {
        sample_rate_hz: stream.sample_rate_hz,
        channels: stream.channels,
        declared_bits: stream.declared_bits,
        native_float: stream.native_float,
        duration_s: stream.duration_s,
    };
    analyze_with(&params, opts.max_windows, opts.max_bitdepth_samples, |an| {
        pcm::decode_f32(&opts.tools, path, None, opts.max_seconds, |chunk| an.feed(chunk))
            .map(|_| ())
    })
}

/// 直接从内存 PCM（交错 f32）分析：供单测与 `selftest` 使用（不需要 ffmpeg）。
pub fn analyze_samples(
    samples: &[f32],
    channels: usize,
    sample_rate_hz: u32,
    declared_bits: Option<u32>,
    native_float: bool,
    max_windows: usize,
    max_bitdepth_samples: usize,
) -> Result<Metrics> {
    let frames = samples.len() / channels.max(1);
    let params = StreamParams {
        sample_rate_hz,
        channels,
        declared_bits,
        native_float,
        duration_s: Some(frames as f64 / sample_rate_hz as f64),
    };
    analyze_with(&params, max_windows, max_bitdepth_samples, |an| {
        an.feed(samples);
        Ok(())
    })
}

struct StreamParams {
    sample_rate_hz: u32,
    channels: usize,
    declared_bits: Option<u32>,
    native_float: bool,
    duration_s: Option<f64>,
}

fn analyze_with(
    stream: &StreamParams,
    max_windows: usize,
    max_bitdepth_samples: usize,
    run: impl FnOnce(&mut Analyzer) -> Result<()>,
) -> Result<Metrics> {
    let fs = stream.sample_rate_hz as f64;
    let ch = stream.channels.max(1);
    let nyq = fs / 2.0;
    // 窗长：保持 ~5.5 Hz 分辨率（44.1/48k → 8192；88.2/96k → 16384；192k → 32768）
    let mult = ((fs / 48000.0).round() as usize).max(1);
    let window_len = 8192 * mult;
    let duration = stream.duration_s.unwrap_or(240.0).max(1.0);
    let total_frames_est = (duration * fs) as u64;
    let stride_k = {
        let per_window = total_frames_est / window_len.max(1) as u64;
        (per_window as f64 / max_windows.max(1) as f64)
            .ceil()
            .max(1.0) as u64
    };
    let hop = window_len.saturating_mul(stride_k as usize);

    let mut an = Analyzer::new(fs, ch, window_len, hop, max_bitdepth_samples);
    run(&mut an)?;
    if an.windows.is_empty() {
        bail!("no FFT window analyzed (file too short or silent)");
    }

    let nwin = an.windows.len();
    let bins = an.bins;
    let df = an.df;
    let mut mean_psd = vec![0.0f64; bins];
    for w in &an.windows {
        for (k, v) in w.iter().enumerate() {
            mean_psd[k] += *v as f64;
        }
    }
    for v in mean_psd.iter_mut() {
        *v /= nwin as f64;
    }
    let mean_db: Vec<f32> = mean_psd.iter().map(|v| dsp::db(*v as f32)).collect();
    let mut per_bin_p10 = vec![0.0f32; bins];
    {
        let mut col: Vec<f32> = vec![0.0; nwin];
        for (k, slot) in per_bin_p10.iter_mut().enumerate() {
            for (i, w) in an.windows.iter().enumerate() {
                col[i] = w[k];
            }
            *slot = dsp::db(dsp::percentile(&col, 0.10));
        }
    }

    let th = Thresholds::default();
    let smooth_bins = ((120.0 / df).round() as usize).max(2);
    let sm_db = dsp::smooth(&mean_db, smooth_bins);
    let sm_p10_db = dsp::smooth(&per_bin_p10, smooth_bins);

    let ref_db = dsp::band_mean_db(&sm_db, df, 800.0, 6000.0);

    let mut band_levels = BTreeMap::new();
    for w in BAND_EDGES_HZ.windows(2) {
        let (lo, hi) = (w[0], w[1]);
        if lo >= nyq - 50.0 || hi - lo < 40.0 {
            continue;
        }
        let hi_c = hi.min(nyq - 20.0);
        band_levels.insert(
            band_label(lo, hi_c),
            dsp::band_mean_db(&sm_db, df, lo.max(20.0), hi_c) - ref_db,
        );
    }
    let (nf0, nf1) = dsp::bin_range(df, bins, 6000.0, (nyq - 200.0).max(6500.0));
    let noise_floor_rel_db = dsp::percentile(&sm_db[nf0..=nf1], 0.10) - ref_db;

    // ---- K1/K2 墙检测 ----
    let wall = detect_wall(&sm_db, df, bins, nyq, ref_db, &th);
    let hf_floor_rel_db = wall
        .as_ref()
        .and_then(|w| {
            let lo = (w.wall_hz as f64 + 400.0).min(nyq - 150.0);
            let hi = (w.wall_hz as f64 + 6000.0).min(nyq - 80.0);
            if hi <= lo + 100.0 {
                None
            } else {
                Some(dsp::band_mean_db(&sm_db, df, lo, hi) - ref_db)
            }
        })
        .filter(|v| v.is_finite());

    let top_lo = (nyq - 2000.0).max(1000.0);
    let top_content_rel_db = if nyq > 4000.0 {
        Some(dsp::band_mean_db(&sm_db, df, top_lo, nyq - 40.0) - ref_db)
    } else {
        None
    };
    // 二次编码悬崖用的两段（只在采样率够高时才有意义）
    let hf_low_band_rel_db = if nyq >= 12000.0 {
        Some(dsp::band_mean_db(&sm_db, df, 14000.0, 16400.0_f64.min(nyq - 100.0)) - ref_db)
    } else {
        None
    };
    let hf_hole_band_rel_db = if nyq >= 12500.0 {
        Some(
            dsp::band_mean_db(&sm_db, df, 16800.0, 19500.0_f64.min(nyq - 100.0)) - ref_db,
        )
    } else {
        None
    };

    let (cutoff_hz, cutoff_at_nyquist) = match &wall {
        Some(w) => (Some(w.wall_hz), false),
        None => {
            let (a, b) = dsp::bin_range(df, bins, 1000.0, nyq - 40.0);
            let mut best = None;
            for k in (a..=b).rev() {
                if sm_db[k] >= ref_db - 45.0 && sm_p10_db[k] >= ref_db - 60.0 {
                    best = Some(k as f64 * df);
                    break;
                }
            }
            match best {
                Some(f) => (Some(f as f32), f >= nyq - 300.0),
                None => (None, false),
            }
        }
    };

    // ---- K4 谱平坦度 / 包络相关 / 块状度 ----
    let (core_lo, core_hi) = dsp::bin_range(df, bins, 1000.0, 6000.0);
    let mean_psd_f32: Vec<f32> = mean_psd.iter().map(|v| *v as f32).collect();
    let core_flatness = dsp::flatness(&mean_psd_f32, core_lo, core_hi);
    let hf_band = wall.as_ref().and_then(|w| {
        let lo = (w.wall_hz as f64 + 400.0).max(12000.0);
        let hi = (nyq - 80.0).min((w.wall_hz as f64 + 8000.0).max(lo + 600.0));
        // 带太窄（<1 kHz）时谱平坦度没有意义（实测会把 21.5–22 kHz 的带宽边缘误判成"噪声填充"）。
        if hi > lo + 200.0 && hi - lo >= 1000.0 && lo < nyq - 200.0 {
            Some((lo, hi))
        } else {
            None
        }
    });
    let hf_flatness = hf_band.map(|(lo, hi)| {
        let (a, b) = dsp::bin_range(df, bins, lo, hi.min(nyq - 20.0));
        dsp::flatness(&mean_psd_f32, a, b)
    });

    let env_lf_idx = env_band_index(300.0, 3000.0);
    let env_hf_idx = match &wall {
        Some(w) => env_band_index(
            w.wall_hz as f64 + 400.0,
            (w.wall_hz as f64 + 8000.0).min(nyq - 40.0),
        ),
        None => env_band_index(15000.0, nyq - 40.0),
    };
    let envelope_corr = match (env_lf_idx, env_hf_idx) {
        (Some(a), Some(b))
            if !an.env_bands[a].is_empty() && an.env_bands[a].len() == an.env_bands[b].len() =>
        {
            let r = dsp::pearson(&an.env_bands[a], &an.env_bands[b]);
            r.is_finite().then_some(r)
        }
        _ => None,
    };

    let blockiness = hf_band.and_then(|(lo, hi)| {
        let (a, b) = dsp::bin_range(df, bins, lo, hi.min(nyq - 20.0));
        if b <= a + 40 {
            return None;
        }
        let slice = &sm_db[a..=b];
        let trend = dsp::smooth(slice, ((400.0 / df) as usize).max(2));
        let det: Vec<f32> = slice.iter().zip(trend.iter()).map(|(x, t)| x - t).collect();
        let mut best = (0.0f32, 0.0f32);
        let lag_min = ((100.0 / df) as usize).max(2);
        let lag_max = ((2000.0 / df) as usize).max(lag_min + 1).min(det.len() / 2);
        for lag in lag_min..=lag_max {
            let r = dsp::pearson(&det[..det.len() - lag], &det[lag..]);
            if r.is_finite() && r.abs() > best.0 {
                best = (r, lag as f32 * df as f32);
            }
        }
        Some(BlockinessFacts {
            best_r: best.0,
            best_lag_hz: best.1,
        })
    });

    let mirror = finalize_mirror(&an.mirror_axes, &an.mirror_acc, &an.probe, nyq);
    let stereo = {
        let mut band_corr = BTreeMap::new();
        let mut hf_corr = None;
        let mut mid_corr = None;
        for (bi, (lo, hi)) in an.stereo_idx.iter().enumerate() {
            let (a, b, re, _im) = an.stereo_acc[bi];
            let r = if a > 0.0 && b > 0.0 {
                (re / (a * b).sqrt()) as f32
            } else {
                f32::NAN
            };
            if r.is_finite() {
                band_corr.insert(band_label(*lo, *hi), r);
            }
            if *lo >= 14000.0 && hf_corr.is_none() && r.is_finite() {
                hf_corr = Some(r);
            }
            if (2000.0..6000.0).contains(lo) && mid_corr.is_none() && r.is_finite() {
                mid_corr = Some(r);
            }
        }
        StereoFacts {
            is_mono: ch == 1,
            band_corr,
            hf_corr,
            mid_corr,
        }
    };

    let transient = analyze_transients(&an.env, fs);

    // ---- K3 位深 ----
    let mut integral_frac_by_bits = BTreeMap::new();
    let mut grid_bits = 0u32;
    if an.samples_checked > 0 {
        for b in 1..=24usize {
            let frac = an.integral_counts[b] as f32 / an.samples_checked as f32;
            integral_frac_by_bits.insert(format!("bit{b}"), frac);
            if grid_bits == 0 && frac >= 0.9999 {
                grid_bits = b as u32;
            }
        }
    }
    let effective_bits = grid_bits;
    let declared = stream.declared_bits;
    let plausible_wrap = match (declared, effective_bits) {
        (Some(d), e) if d >= 24 && e >= 1 && e <= 17 => true,
        (Some(32), e) if e >= 1 && e <= 17 && stream.native_float => true,
        _ => false,
    };
    let bitdepth = BitDepthFacts {
        declared_bits: declared,
        grid_bits,
        samples_checked: an.samples_checked,
        integral_frac_by_bits,
        low8_zero_frac: (an.low8_total > 0).then(|| an.low8_zero as f32 / an.low8_total as f32),
        effective_bits,
        plausible_wrap,
        note: match (declared, effective_bits) {
            (Some(d), e) if d >= 24 && e >= 1 && e <= 17 => format!(
                "容器声明 {d} bit，但样本全部对齐在 2^-{e} 网格（低 {n} 位恒零）",
                n = d.max(e) - e
            ),
            (Some(d), e) if e >= 1 => {
                format!("容器声明 {d} bit，样本对齐在 2^-{e} 网格")
            }
            _ => "无法从样本网格推断有效位深（重采样/浮点/噪声整形内容）".to_string(),
        },
    };

    let rms_dbfs = if an.total_samples > 0 {
        (20.0 * (an.sum_sq / an.total_samples as f64).sqrt().max(1e-12).log10()) as f32
    } else {
        f32::NAN
    };
    let peak_dbfs = if an.peak > 0.0 {
        20.0 * an.peak.log10()
    } else {
        f32::NAN
    };

    Ok(Metrics {
        decoded_seconds: an.total_samples as f64 / fs,
        window_len,
        df_hz: df,
        nyquist_hz: nyq,
        windows_used: nwin,
        rms_dbfs,
        peak_dbfs,
        ref_db,
        band_levels_rel_db: band_levels,
        noise_floor_rel_db,
        top_content_rel_db,
        hf_low_band_rel_db,
        hf_hole_band_rel_db,
        wall,
        cutoff_hz,
        cutoff_at_nyquist,
        hf_floor_rel_db,
        bitdepth,
        stereo,
        mirror,
        hf_flatness,
        core_flatness,
        envelope_corr,
        blockiness,
        transient,
    })
}

fn detect_wall(
    sm_db: &[f32],
    df: f64,
    bins: usize,
    nyq: f64,
    ref_db: f32,
    th: &Thresholds,
) -> Option<WallInfo> {
    let f_lo = 5000.0f64.max(4.0 * df);
    let f_hi = nyq - 700.0;
    if f_hi <= f_lo + 400.0 {
        return None;
    }
    let mut best: Option<(f64, f32, f32, f32)> = None;
    let mut f = f_lo;
    while f <= f_hi {
        let (b0, b1) = dsp::bin_range(df, bins, f - 250.0, f - 50.0);
        let (a0, a1) = dsp::bin_range(df, bins, f + 250.0, (f + 1000.0).min(nyq - 20.0));
        if b1 > b0 && a1 > a0 {
            let below = dsp::median(&sm_db[b0..=b1]);
            let above = dsp::median(&sm_db[a0..=a1]);
            let drop = below - above;
            if drop.is_finite() && best.map(|b| drop > b.1).unwrap_or(true) {
                best = Some((f, drop, below, above));
            }
        }
        f += 50.0;
    }
    let (wall_f, drop, below, above) = best?;
    if drop < th.wall_drop_db {
        return None;
    }
    let (i0, i1) = dsp::bin_range(
        df,
        bins,
        (wall_f - 2500.0).max(0.0),
        (wall_f + 2500.0).min(nyq - 20.0),
    );
    let mut f_below = wall_f;
    for k in (i0..=i1).rev() {
        let fk = k as f64 * df;
        if fk <= wall_f && sm_db[k] >= below - 3.0 {
            f_below = fk;
            break;
        }
    }
    let mut f_above = wall_f;
    for k in i0..=i1 {
        let fk = k as f64 * df;
        if fk >= wall_f && sm_db[k] <= above + 3.0 {
            f_above = fk;
            break;
        }
    }
    let span_khz = ((f_above - f_below) / 1000.0).max(1e-3);
    let steep = (below - above) / span_khz as f32;
    let hi_region = (wall_f + 400.0).min(nyq - 150.0);
    let hi_end = (nyq - 80.0).max(hi_region + 50.0);
    let above_median_rel = if hi_end > hi_region + 100.0 {
        dsp::band_mean_db(sm_db, df, hi_region, hi_end) - ref_db
    } else {
        dsp::band_mean_db(sm_db, df, (wall_f + 250.0).min(nyq - 100.0), nyq - 20.0) - ref_db
    };
    Some(WallInfo {
        wall_hz: wall_f as f32,
        drop_db: drop,
        steep_db_per_khz: steep,
        transition_lo_hz: f_below as f32,
        transition_hi_hz: f_above as f32,
        above_median_rel_db: above_median_rel,
    })
}

pub fn mirror_candidates(nyq: f64) -> Vec<f64> {
    [
        11025.0, 12000.0, 12800.0, 14100.0, 14700.0, 16000.0, 17640.0, 18000.0, 19000.0, 20000.0,
        20500.0, 21000.0, 22050.0, 24000.0, 28000.0, 32000.0, 36000.0, 40000.0,
    ]
    .into_iter()
    .filter(|a| *a < nyq - 600.0 && *a > 5000.0)
    .collect()
}

/// 折叠镜像累加：把 spec 中 [axis-6000, axis-400] 的低带与镜像带做复数相关累积。
fn fold_axis_accum(
    spec: &[rustfft::num_complex::Complex32],
    df: f64,
    bins: usize,
    nyq: f64,
    axis: f64,
    slot: &mut (f64, f64, f64, f64, u64),
) {
    if axis >= nyq - 400.0 {
        return;
    }
    let (k0, k1) = dsp::bin_range(df, bins, axis - 6000.0, axis - 400.0);
    let (mut re, mut im, mut a, mut b) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let mut used = 0u64;
    for k in k0..=k1 {
        let f = k as f64 * df;
        let k2f = 2.0 * axis - f;
        if k2f <= 0.0 || k2f >= nyq {
            continue;
        }
        let k2 = (k2f / df).round() as usize;
        if k2 >= bins || k2 == k {
            continue;
        }
        let prod = spec[k] * spec[k2];
        re += prod.re as f64;
        im += prod.im as f64;
        a += spec[k].norm_sqr() as f64;
        b += spec[k2].norm_sqr() as f64;
        used += 1;
    }
    if used >= 20 && a > 0.0 && b > 0.0 {
        slot.0 += re;
        slot.1 += im;
        slot.2 += a;
        slot.3 += b;
        slot.4 += 1;
    }
}

/// 相位扫描折叠探针：窗口与主分析同长、hop = W/4，按 4 个相位分别累积。
/// 真实的 STFT 折叠工具按固定帧栅格合成；主分析窗若跨帧就看不到折叠关系，
/// 扫 W/4 的 4 个相位等价于对齐任意 W/4 倍数的帧栅格。
struct FoldProbe {
    fft: Fft,
    ch: usize,
    df: f64,
    bins: usize,
    nyq: f64,
    axes: Vec<f64>,
    acc: Vec<[(f64, f64, f64, f64, u64); 4]>,
    buf: Vec<f32>,
    start: u64,
    seen: u64,
    next: u64,
    idx: u64,
    max_frames: u64,
}

impl FoldProbe {
    fn new(
        fs: f64,
        ch: usize,
        window_len: usize,
        axes: Vec<f64>,
        nyq: f64,
        max_seconds: f64,
    ) -> Self {
        let bins = window_len / 2 + 1;
        Self {
            fft: Fft::new(window_len),
            ch,
            df: fs / window_len as f64,
            bins,
            nyq,
            acc: vec![[(0.0, 0.0, 0.0, 0.0, 0); 4]; axes.len()],
            axes,
            buf: Vec::new(),
            start: 0,
            seen: 0,
            next: 0,
            idx: 0,
            max_frames: (fs * max_seconds) as u64,
        }
    }

    fn feed(&mut self, samples: &[f32]) {
        if self.seen >= self.max_frames {
            return;
        }
        self.buf.extend_from_slice(samples);
        self.seen += (samples.len() / self.ch) as u64;
        let n = self.fft.n();
        let hop = (n / 4).max(1);
        while self.seen >= self.next + n as u64 {
            let off = (self.next - self.start) as usize * self.ch;
            let end = off + n * self.ch;
            if end > self.buf.len() {
                break;
            }
            let mut mid = vec![0.0f32; n];
            for (i, m) in mid.iter_mut().enumerate() {
                let a = self.buf[off + i * self.ch];
                let b = if self.ch > 1 {
                    self.buf[off + i * self.ch + 1]
                } else {
                    a
                };
                *m = 0.5 * (a + b);
            }
            let spec = self.fft.spectrum(&mid);
            let phase = (self.idx % 4) as usize;
            for (ai, axis) in self.axes.iter().enumerate() {
                let axis = *axis;
                let slot = &mut self.acc[ai][phase];
                fold_axis_accum(&spec, self.df, self.bins, self.nyq, axis, slot);
            }
            self.next += hop as u64;
            self.idx += 1;
        }
        if self.next > self.start {
            let drop = (self.next - self.start) as usize * self.ch;
            if drop <= self.buf.len() {
                self.buf.drain(..drop);
                self.start = self.next;
            }
        }
    }

    fn coherence(&self) -> Vec<[(f64, u64); 4]> {
        self.acc
            .iter()
            .map(|phases| {
                phases.map(|(re, im, a, b, wins)| {
                    let coh = if a > 0.0 && b > 0.0 {
                        ((re * re + im * im).sqrt()) / (a * b).sqrt()
                    } else {
                        0.0
                    };
                    (coh, wins)
                })
            })
            .collect()
    }
}

fn finalize_mirror(
    axes: &[f64],
    primary: &[(f64, f64, f64, f64, u64)],
    probe: &FoldProbe,
    _nyq: f64,
) -> Option<MirrorFacts> {
    let probe_coh = probe.coherence();
    let mut scored: Vec<(f32, f32, u32, u64)> = Vec::new();
    for (ai, axis) in axes.iter().enumerate() {
        if let Some((re, im, a, b, wins)) = primary.get(ai) {
            if *a > 0.0 && *b > 0.0 && *wins >= 8 {
                let coh = (re * re + im * im).sqrt() / (a * b).sqrt();
                if coh.is_finite() {
                    scored.push((*axis as f32, coh as f32, 9, *wins));
                }
            }
        }
        if let Some(phases) = probe_coh.get(ai) {
            for (pi, (coh, wins)) in phases.iter().enumerate() {
                if *wins >= 8 && coh.is_finite() {
                    scored.push((*axis as f32, *coh as f32, pi as u32, *wins));
                }
            }
        }
    }
    if scored.is_empty() {
        return None;
    }
    scored.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
    let (best_axis, best_coh, phase, wins) = scored[0];
    let probe_wins = probe
        .acc
        .iter()
        .flat_map(|p| p.iter().map(|s| s.4))
        .max()
        .unwrap_or(0);
    Some(MirrorFacts {
        metric: "phase_coherence_fold_with_phase_sweep".to_string(),
        best_axis_hz: best_axis,
        best_r: best_coh,
        top_axes: scored
            .iter()
            .take(4)
            .map(|(a, c, _, _)| (*a, *c))
            .collect(),
        compare_band_hz: (best_axis - 6000.0, best_axis - 400.0),
        windows: wins as usize,
        phase,
        probe_windows: probe_wins as usize,
        probe_seconds: probe.fft.n() as f64 / probe.df,
    })
}

fn analyze_transients(env: &[f32], fs: f64) -> TransientFacts {
    if env.len() < 40 {
        return TransientFacts {
            onsets: 0,
            pre_echo_ratio_db: None,
            pre_echo_p90_db: None,
            attack_slope_db: None,
        };
    }
    let env_db: Vec<f32> = env.iter().map(|v| 20.0 * v.max(1e-9).log10()).collect();
    let p90 = dsp::percentile(&env_db, 0.90);
    // 只采用"从安静区起振"的瞬态：起振前 12–2 ms 的平均电平必须比其后 2–12 ms 低至少 12 dB，
    // 否则（连续性音乐）pre/post 比值没有判别意义，会恒定在 0 dB 附近。
    let mut onsets: Vec<usize> = Vec::new();
    for i in 12..env_db.len().saturating_sub(14) {
        if env_db[i] - env_db[i - 4] < 10.0 || env_db[i] < p90 - 6.0 {
            continue;
        }
        if onsets.last().map(|l| i - l <= 30).unwrap_or(false) {
            continue;
        }
        let pre: f32 = env_db[i - 12..i - 2].iter().sum::<f32>() / 10.0;
        let post: f32 = env_db[i + 2..i + 12].iter().sum::<f32>() / 10.0;
        if pre <= post - 12.0 {
            onsets.push(i);
        }
    }
    let mut pre_post: Vec<f32> = Vec::new();
    let mut slopes: Vec<f32> = Vec::new();
    for &i in &onsets {
        let pre_lo = i.saturating_sub(12);
        let pre_hi = i.saturating_sub(2);
        let post_lo = (i + 2).min(env.len() - 1);
        let post_hi = (i + 12).min(env.len() - 1);
        if pre_hi <= pre_lo || post_hi <= post_lo {
            continue;
        }
        let pre = env[pre_lo..pre_hi]
            .iter()
            .map(|v| (*v as f64).powi(2))
            .sum::<f64>()
            / (pre_hi - pre_lo) as f64;
        let post = env[post_lo..post_hi]
            .iter()
            .map(|v| (*v as f64).powi(2))
            .sum::<f64>()
            / (post_hi - post_lo) as f64;
        if post > 0.0 {
            pre_post.push(10.0 * (pre / post).max(1e-12).log10() as f32);
        }
        slopes.push(env_db[i] - env_db[i - 3]);
    }
    let _ = fs;
    let enough = pre_post.len() >= 3;
    TransientFacts {
        onsets: onsets.len(),
        pre_echo_ratio_db: enough.then(|| dsp::median(&pre_post)),
        pre_echo_p90_db: enough.then(|| dsp::percentile(&pre_post, 0.90)),
        attack_slope_db: (!slopes.is_empty()).then(|| dsp::median(&slopes)),
    }
}
