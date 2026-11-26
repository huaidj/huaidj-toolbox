//! 自检与合成信号库（不需要 ffmpeg）：
//! - `sig`: 合成信号生成器（K1–K7 单测与 `HuaiDJForensics selftest` 共用）；
//! - `run`: 对若干合成案例跑完整"指标 + 判决"并汇报，作为可重跑的自检入口。

use crate::analyze::{analyze_samples, Metrics};
use crate::detect::{detect, Detection};
use crate::facts::VerdictCode;
use crate::pcm::StreamInfo;
use anyhow::Result;
use serde::Serialize;

pub mod sig {
    use crate::dsp;

    /// 简易确定性伪随机（线性同余），避免引入外部依赖。
    pub struct Rng(u64);
    impl Rng {
        pub fn new(seed: u64) -> Self {
            Self(seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407))
        }
        pub fn next_f32(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 40) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0
        }
    }

    /// 多音 + 噪声床 + 瞬态点击；`max_freq` 决定内容带宽，`fs` 决定采样率。
    /// 返回交错立体声 f32（未量化）。
    pub fn programme(seconds: f64, fs: f64, max_freq: f64, seed: u64) -> Vec<f32> {
        let mut rng = Rng::new(seed);
        let n = (seconds * fs) as usize;
        let mut mono = vec![0.0f32; n];
        // 谐波群（基频 110 Hz 的整数倍，取到 max_freq）
        let mut k = 1;
        while 110.0 * k as f64 <= max_freq {
            let f = 110.0 * k as f64;
            let amp = 0.35 / (k as f32).sqrt();
            let phase = rng.next_f32() * 6.283;
            let w = std::f64::consts::TAU * f / fs;
            for (i, s) in mono.iter_mut().enumerate() {
                *s += amp * ((w * i as f64) as f32 + phase).sin();
            }
            k += 1;
        }
        // 内容更密的"伪宽带"：在 max_freq 内随机撒 40 个正弦
        for p in 0..40 {
            let f = (60.0 + (max_freq - 60.0) * (p as f64 / 40.0)) * (1.0 + rng.next_f32() as f64 * 1e-4);
            let amp = 0.02 * (1.0 + rng.next_f32().abs());
            let phase = rng.next_f32() * 6.283;
            let w = std::f64::consts::TAU * f / fs;
            for (i, s) in mono.iter_mut().enumerate() {
                *s += amp * ((w * i as f64) as f32 + phase).sin();
            }
        }
        // 噪声床（先白噪，再按 keep 掩码滤波到 max_freq）
        let white: Vec<f32> = (0..n).map(|_| rng.next_f32() * 0.05).collect();
        let bed = dsp::fft_filter(&white, fs, |f| f <= max_freq);
        for (s, b) in mono.iter_mut().zip(bed.iter()) {
            *s += b;
        }
        // 瞬态（每 0.5 s 一个宽带点击，也受 max_freq 限制）
        let click_len = (0.004 * fs) as usize;
        for c in 0..(seconds / 0.5) as usize {
            let start = ((c as f64 * 0.5 + 0.1) * fs) as usize;
            if start + click_len >= n {
                break;
            }
            let click_white: Vec<f32> = (0..click_len).map(|_| rng.next_f32() * 0.6).collect();
            let click = dsp::fft_filter(&click_white, fs, |f| f <= max_freq);
            for (j, cv) in click.iter().enumerate() {
                let env = (-(j as f32) / (0.0015 * fs as f32)).exp();
                mono[start + j] += cv * env * 0.5;
            }
        }
        // 归一化 + 立体声（右声道加轻微去相关）
        let peak = mono.iter().fold(0.0f32, |a, b| a.max(b.abs())).max(1e-9);
        let scale = 0.7 / peak;
        let mut out = Vec::with_capacity(n * 2);
        for (i, s) in mono.iter().enumerate() {
            let r = if i >= 13 { mono[i - 13] } else { 0.0 };
            out.push(s * scale);
            out.push((0.7 * s + 0.3 * r) * scale);
        }
        out
    }

    /// 量化到 16 bit 网格（含 TPDF 抖动）——模拟"真 16bit"。
    pub fn quantise_16(x: &[f32], seed: u64) -> Vec<f32> {
        // 16 bit 容器 = 2^-15 网格（与真实 int16→float 一致；用 32767 会得到非 2 的幂网格，
        // 使 K3 位深推断失效——这正是本函数早期版本的 bug）。
        let mut rng = Rng::new(seed ^ 0x9e3779b9);
        x.iter()
            .map(|v| {
                let d = v + (rng.next_f32() - rng.next_f32()) / 32768.0;
                ((d * 32768.0).round() / 32768.0).clamp(-1.0, 1.0)
            })
            .collect()
    }

    /// 量化到 24 bit 网格（含 TPDF 抖动）。
    pub fn quantise_24(x: &[f32], seed: u64) -> Vec<f32> {
        let mut rng = Rng::new(seed ^ 0x51ed270b);
        let step = 1.0f32 / ((1u32 << 22) as f32);
        x.iter()
            .map(|v| {
                let d = v + (rng.next_f32() - rng.next_f32()) * step;
                (d / step).round() * step
            })
            .collect()
    }

    /// 逐帧 STFT 共轭折叠（与 Python 参考夹具 T6 同一算法；rfft 语义 = 逐帧埃尔米特对称重建）。
    pub fn fold_hf_framewise(
        x: &[f32],
        fs: f64,
        axis: f64,
        band_lo: f64,
        window: usize,
        hop: usize,
    ) -> Vec<f32> {
        let n = x.len();
        let win: Vec<f32> = (0..window)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / window as f32).cos())
            .collect();
        let mut acc = vec![0.0f32; n];
        let mut wsum = vec![0.0f32; n];
        let df = fs / window as f64;
        let half = window / 2;
        let mut s = 0usize;
        while s + window <= n {
            let seg: Vec<f32> = (0..window).map(|i| x[s + i] * win[i]).collect();
            let spec = dsp::fft_spectrum(&seg);
            // 一维标注：正频半谱里 k ↔ 2a−f 的镜像对
            let lo0 = ((band_lo / df).round() as usize).min(half);
            let hi0 = ((axis / df).round() as usize).saturating_sub(1);
            let lo1 = ((axis / df).round() as usize).min(half);
            let k = (hi0 - lo0 + 1).min(half.saturating_sub(lo1));
            let mut out = spec.clone();
            for i in 0..k {
                out[lo1 + i] = out[lo1 + i] + spec[hi0 - i].conj();
            }
            // 埃尔米特对称（rfft/irfft 语义）：负频半谱 = 正频半谱的共轭镜像
            for kk in 1..half {
                out[window - kk] = out[kk].conj();
            }
            out[half] = rustfft::num_complex::Complex32::new(out[half].re, 0.0);
            let rec = dsp::fft_inverse(&out, window);
            for i in 0..window {
                acc[s + i] += rec[i] * win[i];
                wsum[s + i] += win[i] * win[i];
            }
            s += hop;
        }
        for (i, a) in acc.iter_mut().enumerate() {
            if wsum[i] > 1e-9 {
                *a /= wsum[i];
            }
        }
        acc
    }

    /// HF 折叠（调制式单边带频率镜像）：把 `[band_lo, axis)` 的内容镜像到 `[axis, 2*axis-band_lo)`，
    /// 即 X(2a−f) = conj(X(f))。**注意：本检测器不使用它**——调制式的相位**跨帧线性增长**
    /// （相位斜率 ∝ 2·axis），而 K5 的判据按相位槽累加 Σ 帧，会产生相消（实测：逐帧 |Σ|≈0.63、
    /// 跨帧累加仅 0.009），因此调制式镜像对"逐帧折叠型"检测器不可见。保留供对照实验使用。
    #[allow(dead_code)]
    pub fn fold_hf_modulated(x: &[f32], fs: f64, axis: f64, band_lo: f64) -> Vec<f32> {
        let bp = dsp::fft_filter(x, fs, |f| f >= band_lo && f < axis);
        let spec = dsp::fft_spectrum(&bp);
        let n = spec.len();
        let half = n / 2;
        let mut z_spec = spec.clone();
        for k in 1..half {
            z_spec[k] = z_spec[k] * 2.0; // 解析信号：正频 ×2，负频清零（DC/Nyquist 保持）
            z_spec[n - k] = rustfft::num_complex::Complex32::new(0.0, 0.0);
        }
        let z = dsp::fft_inverse_complex(&z_spec);
        let mut out = vec![0.0f32; n];
        for (i, o) in out.iter_mut().enumerate() {
            let t = i as f64 / fs;
            let th = std::f64::consts::TAU * 2.0 * axis * t;
            *o = 2.0 * (z[i].re * th.cos() as f32 + z[i].im * th.sin() as f32);
        }
        out
    }

    /// 位置镜像：把 [axis-dmax, axis] 的内容镜像复制到 [axis, axis+dmax]。
    pub fn mirror_spectrum(x: &[f32], fs: f64, axis: f64, dmax: f64) -> Vec<f32> {
        let n = x.len();
        let spec = dsp::fft_spectrum(x);
        let df = fs / n as f64;
        let mut out = spec.clone();
        let mut d = 0.0;
        while d <= dmax {
            let lo_f = axis - d;
            let hi_f = axis + d;
            if lo_f > 0.0 && hi_f < fs / 2.0 {
                let li = (lo_f / df).round() as usize;
                let hi = (hi_f / df).round() as usize;
                // 镜像：高频侧内容 = 低频侧内容的共轭镜像（幅度对称）
                out[hi] = spec[li].conj();
            }
            d += df;
        }
        dsp::fft_inverse(&out, n)
    }
}

fn fake_stream(sample_rate_hz: u32, channels: usize, declared_bits: Option<u32>) -> StreamInfo {
    StreamInfo {
        format_name: "selftest".into(),
        codec_name: match declared_bits {
            Some(24) => "pcm_s24le".into(),
            Some(16) => "pcm_s16le".into(),
            _ => "unknown".into(),
        },
        sample_rate_hz,
        channels,
        declared_bits,
        declared_bits_source: "selftest".into(),
        bit_rate_bps: None,
        duration_s: None,
        container_lossy: false,
        codec_known_lossy: false,
        codec_known_lossless: true,
        native_float: false,
    }
}

fn analyse(x: &[f32], fs: u32, bits: Option<u32>) -> Result<Metrics> {
    // 窗口预算给足（与 CLI 流式路径一致）：K5 折叠探针需要每相位槽 ≥8 帧，
    // 预算过小会因"不重不漏地抽样"打乱相位槽而漏检（这是刻意对齐 CLI 行为）。
    analyze_samples(x, 2, fs, bits, false, 4000, 1_000_000)
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub id: String,
    pub expectation: String,
    pub observed: String,
    pub pass: bool,
}

pub fn run() -> Result<serde_json::Value> {
    let mut checks: Vec<Check> = Vec::new();
    let fs = 44100u32;

    // 1) 真 16/44.1 无损：噪声床延伸到奈奎斯特 ⇒ 未见异常
    let lossless = sig::quantise_16(&sig::programme(8.0, fs as f64, 21500.0, 1), 7);
    let m = analyse(&lossless, fs, Some(16))?;
    let d = detect(&fake_stream(fs, 2, Some(16)), &m);
    checks.push(Check {
        id: "S1 真16/44.1".into(),
        expectation: "no_anomaly_detected（无砖墙，内容到奈奎斯特）".into(),
        observed: format!(
            "{} / wall={} cutoff={:?}",
            d.verdict.code_str,
            m.wall.is_some(),
            m.cutoff_hz
        ),
        pass: d.verdict.code == VerdictCode::NoAnomalyDetected,
    });

    // 2) 硬截止在 16k 的 44.1k 文件 ⇒ 砖墙 + 疑似转码（内容只到 16k ⇒ 128k MP3 家族）
    let band = sig::quantise_16(&sig::programme(8.0, fs as f64, 16000.0, 2), 11);
    let m2 = analyse(&band, fs, Some(16))?;
    let d2 = detect(&fake_stream(fs, 2, Some(16)), &m2);
    checks.push(Check {
        id: "S2 44.1k/截止16k".into(),
        expectation: "检出砖墙 ≈16k 且疑似转码".into(),
        observed: format!(
            "verdict={} wall={:?}",
            d2.verdict.code_str,
            m2.wall.as_ref().map(|w| (w.wall_hz, w.drop_db, w.steep_db_per_khz))
        ),
        pass: d2.verdict.code == VerdictCode::SuspectedTranscode
            && m2.wall.as_ref().map(|w| (w.wall_hz - 16000.0).abs() < 900.0).unwrap_or(false),
    });

    // 3) 96k 容器但内容只到 16k ⇒ 非原生高解析
    let mut up = Vec::new();
    {
        let s = sig::programme(8.0, 96000.0, 16000.0, 3);
        up.extend_from_slice(&sig::quantise_24(&s, 3));
    }
    let m3 = analyse(&up, 96000, Some(24))?;
    let d3 = detect(&fake_stream(96000, 2, Some(24)), &m3);
    checks.push(Check {
        id: "S3 96k/内容16k".into(),
        expectation: "suspected_upsample（非原生高解析）".into(),
        observed: format!(
            "verdict={} wall={:?} top={:?}",
            d3.verdict.code_str,
            m3.wall.as_ref().map(|w| w.wall_hz),
            m3.top_content_rel_db
        ),
        pass: d3.verdict.code == VerdictCode::SuspectedUpsample,
    });

    // 4) 镜像合成 HF ⇒ K5
    let base = sig::quantise_16(&sig::programme(8.0, fs as f64, 16000.0, 4), 13);
    let mut st: Vec<f32> = Vec::with_capacity(base.len());
    // 取左声道做镜像，再交回立体声
    let left: Vec<f32> = base.chunks_exact(2).map(|c| c[0]).collect();
    let mirrored = sig::mirror_spectrum(&left, fs as f64, 16000.0, 5900.0);
    for (i, l) in left.iter().enumerate() {
        st.push(*l);
        st.push(mirrored[i]);
    }
    let m4 = analyse(&st, fs, Some(16))?;
    let d4 = detect(&fake_stream(fs, 2, Some(16)), &m4);
    checks.push(Check {
        id: "S4 镜像合成HF".into(),
        expectation: "K5 mirror_r >= 0.6 且疑似增强".into(),
        observed: format!(
            "verdict={} mirror={:?}",
            d4.verdict.code_str,
            m4.mirror.as_ref().map(|mi| (mi.best_axis_hz, mi.best_r))
        ),
        pass: d4.verdict.code == VerdictCode::SuspectedEnhancement,
    });

    // 5) 位深包装：16bit 网格 + 容器声明 24 ⇒ K3
    let wrapped = sig::quantise_16(&sig::programme(6.0, fs as f64, 21500.0, 5), 17);
    let m5 = analyse(&wrapped, fs, Some(24))?;
    let d5 = detect(&fake_stream(fs, 2, Some(24)), &m5);
    checks.push(Check {
        id: "S5 16bit装24bit".into(),
        expectation: "K3 包装线索 + suspected_upsample（位深维度）".into(),
        observed: format!(
            "verdict={} grid_bits={} wrap={}",
            d5.verdict.code_str, m5.bitdepth.grid_bits, m5.bitdepth.plausible_wrap
        ),
        pass: d5.verdict.code == VerdictCode::SuspectedUpsample && m5.bitdepth.plausible_wrap,
    });

    // 6) 真 24/44.1 ⇒ 不应触发 K3
    let true24 = sig::quantise_24(&sig::programme(6.0, fs as f64, 21500.0, 6), 19);
    let m6 = analyse(&true24, fs, Some(24))?;
    checks.push(Check {
        id: "S6 真24bit".into(),
        expectation: "grid_bits≈23，无包装线索".into(),
        observed: format!("grid_bits={} wrap={}", m6.bitdepth.grid_bits, m6.bitdepth.plausible_wrap),
        pass: m6.bitdepth.grid_bits >= 22 && !m6.bitdepth.plausible_wrap,
    });

    let passed = checks.iter().filter(|c| c.pass).count() as u64;
    let failed = checks.len() as u64 - passed;
    Ok(serde_json::json!({
        "schema": "mixtape.authenticity-selftest.v1",
        "checks": checks,
        "passed": passed,
        "failed": failed,
    }))
}

/// 供集成测试复用的便捷入口：分析合成信号并给出判决。
pub fn classify(x: &[f32], fs: u32, declared_bits: Option<u32>) -> Result<(Metrics, Detection)> {
    let m = analyse(x, fs, declared_bits)?;
    let stream = fake_stream(fs, 2, declared_bits);
    let d = detect(&stream, &m);
    Ok((m, d))
}
