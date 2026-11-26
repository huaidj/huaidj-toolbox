//! K8 同曲跨来源对账：逐样本级"高格式是否真是低格式信息的超集"。
//!
//! 输入：高格式 A（可复核对象）与低格式 B（疑似原始来源）；把 B 重采样到 A 的采样率后，
//! 在 ±lag 范围内做最佳对齐，拟合增益，比较残差能量。残差远低于 A 的能量 ⇒ 同源。

use crate::dsp;
use crate::pcm::{self, StreamInfo, Tools};
use anyhow::{bail, Result};
use serde::Serialize;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct CompareOptions {
    pub tools: Tools,
    /// 参与对比的最大秒数（单声道 mid）。
    pub max_seconds: f64,
    /// 搜索最佳对齐的最大样点偏移。
    pub max_lag: i64,
}

impl CompareOptions {
    pub fn new(tools: Tools) -> Self {
        Self {
            tools,
            max_seconds: 60.0,
            max_lag: 4410, // 100 ms @44.1k
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CompareResult {
    pub a_path: String,
    pub b_path: String,
    pub a_stream: StreamInfo,
    pub b_stream: StreamInfo,
    pub a_rate_hz: u32,
    pub b_rate_forced_hz: u32,
    pub compared_samples: usize,
    pub best_lag_samples: i64,
    pub best_lag_ms: f64,
    pub gain: f64,
    pub corr: f64,
    pub residual_rel_db: f64,
    pub verdict: String,
    pub verdict_zh: String,
    pub evidence: String,
}

pub fn compare_files(a: &Path, b: &Path, opts: &CompareOptions) -> Result<CompareResult> {
    let a_stream = pcm::probe(&opts.tools, a)?;
    let b_stream = pcm::probe(&opts.tools, b)?;
    let ar = a_stream.sample_rate_hz;

    let (a_mid, b_mid) = (
        decode_mid(&opts.tools, a, None, opts.max_seconds, a_stream.channels)?,
        decode_mid(&opts.tools, b, Some(ar), opts.max_seconds, b_stream.channels)?,
    );
    let n = a_mid.len().min(b_mid.len());
    if n < 4410 {
        bail!("too few samples to compare ({} vs {})", a_mid.len(), b_mid.len());
    }
    let a_s = &a_mid[..n];
    let b_s = &b_mid[..n];

    // 粗对齐：在 ±max_lag 内找最大相关（用前 200k 样点的抽头）
    let probe_len = n.min(200_000);
    let mut best_lag = 0i64;
    let mut best_r = f64::NEG_INFINITY;
    for lag in -opts.max_lag..=opts.max_lag {
        let r = corr_at_lag(a_s, b_s, lag, probe_len);
        if r > best_r {
            best_r = r;
            best_lag = lag;
        }
    }
    // 精细对齐（±32 样点）
    let mut fine = best_lag;
    for lag in (best_lag - 32)..=(best_lag + 32) {
        let r = corr_at_lag(a_s, b_s, lag, probe_len);
        if r > best_r {
            best_r = r;
            fine = lag;
        }
    }
    let (av, bv) = aligned(a_s, b_s, fine);
    let gain = if bv.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() > 0.0 {
        let num: f64 = av.iter().zip(bv.iter()).map(|(x, y)| *x as f64 * *y as f64).sum();
        let den: f64 = bv.iter().map(|y| (*y as f64).powi(2)).sum();
        num / den
    } else {
        0.0
    };
    let res_energy: f64 = av
        .iter()
        .zip(bv.iter())
        .map(|(x, y)| {
            let d = *x as f64 - gain * *y as f64;
            d * d
        })
        .sum();
    let a_energy: f64 = av.iter().map(|x| (*x as f64).powi(2)).sum();
    let residual_rel_db = 10.0 * (res_energy / a_energy.max(1e-30)).max(1e-30).log10();
    let corr = dsp::pearson(&av, &bv) as f64;

    let (verdict, verdict_zh) = if residual_rel_db <= -30.0 && corr >= 0.9 {
        ("superset_confirmed", "高格式基本包含低格式信息（同源）")
    } else if residual_rel_db <= -20.0 && corr >= 0.7 {
        ("likely_same_source", "很可能同源（残差较小），需人工复核")
    } else {
        ("different_source", "高格式不是低格式的超集（不同来源或经过重制）")
    };
    let evidence = format!(
        "A={} ({} Hz/{}ch) vs B={} ({} Hz/{}ch，已重采样到 {} Hz)；{} 样点；最佳对齐 {:+.0} ms；增益 {:.3}；残差 {:.1} dB rel；相关 {:.3}",
        a.display(),
        a_stream.sample_rate_hz,
        a_stream.channels,
        b.display(),
        b_stream.sample_rate_hz,
        b_stream.channels,
        ar,
        av.len(),
        fine as f64 * 1000.0 / ar as f64,
        gain,
        residual_rel_db,
        corr
    );
    Ok(CompareResult {
        a_path: a.display().to_string(),
        b_path: b.display().to_string(),
        a_stream,
        b_stream,
        a_rate_hz: ar,
        b_rate_forced_hz: ar,
        compared_samples: av.len(),
        best_lag_samples: fine,
        best_lag_ms: fine as f64 * 1000.0 / ar as f64,
        gain,
        corr,
        residual_rel_db,
        verdict: verdict.to_string(),
        verdict_zh: verdict_zh.to_string(),
        evidence,
    })
}

/// 解码为 mid（(L+R)/2）单声道；`channels` 必须与文件一致。
fn decode_mid(
    tools: &Tools,
    path: &Path,
    ar: Option<u32>,
    max_seconds: f64,
    channels: usize,
) -> Result<Vec<f32>> {
    let ch = channels.max(1);
    let mut out: Vec<f32> = Vec::new();
    let mut carry: Vec<f32> = Vec::new();
    pcm::decode_f32(tools, path, ar, Some(max_seconds), |chunk| {
        carry.extend_from_slice(chunk);
        let usable = carry.len() - carry.len() % ch;
        for frame in carry[..usable].chunks_exact(ch) {
            let a = frame[0];
            let b = if ch > 1 { frame[1] } else { a };
            out.push(0.5 * (a + b));
        }
        carry.drain(..usable);
    })?;
    Ok(out)
}

fn correlated_sample(a: &[f32], b: &[f32], lag: i64, i: usize) -> Option<(f32, f32)> {
    let j = i as i64 + lag;
    if j < 0 || j as usize >= b.len() || i >= a.len() {
        None
    } else {
        Some((a[i], b[j as usize]))
    }
}

fn corr_at_lag(a: &[f32], b: &[f32], lag: i64, len: usize) -> f64 {
    let mut n = 0usize;
    let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for i in (0..len).step_by(4) {
        if let Some((x, y)) = correlated_sample(a, b, lag, i) {
            n += 1;
            let (x, y) = (x as f64, y as f64);
            sa += x;
            sb += y;
            saa += x * x;
            sbb += y * y;
            sab += x * y;
        }
    }
    if n < 8 {
        return f64::NEG_INFINITY;
    }
    let (ma, mb) = (sa / n as f64, sb / n as f64);
    let cov = sab / n as f64 - ma * mb;
    let va = (saa / n as f64 - ma * ma).max(0.0);
    let vb = (sbb / n as f64 - mb * mb).max(0.0);
    if va <= 0.0 || vb <= 0.0 {
        return f64::NEG_INFINITY;
    }
    cov / (va.sqrt() * vb.sqrt())
}

fn aligned<'a>(a: &'a [f32], b: &'a [f32], lag: i64) -> (Vec<f32>, Vec<f32>) {
    let mut av = Vec::new();
    let mut bv = Vec::new();
    for i in 0..a.len() {
        if let Some((x, y)) = correlated_sample(a, b, lag, i) {
            av.push(x);
            bv.push(y);
        }
    }
    (av, bv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corr_at_lag_finds_identity() {
        let a: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.01).sin()).collect();
        let r0 = corr_at_lag(&a, &a, 0, 1000);
        assert!(r0 > 0.999, "r0={r0}");
        let r5 = corr_at_lag(&a, &a, 5, 1000);
        assert!(r5 < r0);
    }
}
