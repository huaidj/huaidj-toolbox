//! 自算拍格：从起音包络估计常数速度的 BPM 与拍位（首拍相位）。
//!
//! 两步经典路线（不依赖任何外部 BPM 服务，也不读 rekordbox 结果）：
//! 1. **候选 BPM**：novelty 自相关（lag = 60·fps/BPM）+ 对数正态节奏先验（中心 128 BPM），
//!    取局部极大值并做抛物线插值，得到候选拍周期；
//! 2. **拍位/相位**：对每个候选周期做“梳状对齐”——在周期内扫相位，取"落在拍点上的
//!    novelty 均值"最大者；周期再做 ±1.5% 的局部细化。最终分数 = 对齐均值 × 先验，
//!    这样"注入空拍"（倍速）会让对齐均值下降，而怪速率会被先验压低。
//!
//! 时间口径：帧时间戳一律用 [`crate::onset::OnsetEnvelope::frame_time_secs`]（帧中心），
//! 因此 `first_beat_secs` 与真机 ANLZ 拍位是可比的绝对时间。
//!
//! 输出的拍格是**常数速度模型**（BPM + 首拍相位），并附带"前后半段相位漂移"用于判断
//! 该模型是否成立（长曲里 rekordbox 也可能存在速度变化，届时对比表会明确标出）。

use crate::onset::{interp, OnsetEnvelope};
use anyhow::{bail, Result};

/// 估计参数。
#[derive(Debug, Clone)]
pub struct TempoOptions {
    pub min_bpm: f64,
    pub max_bpm: f64,
    /// 节奏先验中心（BPM）。
    pub prior_center_bpm: f64,
    /// 先验宽度（八度）。
    pub prior_width_octaves: f64,
    /// novelty 去均值窗长（秒）。
    pub novelty_window_secs: f64,
    /// 相位搜索步长（毫秒）。
    pub phase_step_ms: f64,
    /// 至少需要这么多拍才认为估计有效。
    pub min_beats: usize,
    /// ACF 扫描上限（覆盖 octave 关系的更高倍率）。
    pub acf_max_bpm: f64,
}

impl Default for TempoOptions {
    fn default() -> Self {
        Self {
            min_bpm: 60.0,
            max_bpm: 200.0,
            prior_center_bpm: 128.0,
            prior_width_octaves: 0.8,
            novelty_window_secs: 0.5,
            phase_step_ms: 5.0,
            min_beats: 16,
            acf_max_bpm: 320.0,
        }
    }
}

/// 单个候选（BPM / 对齐分数 / 相位）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct TempoCandidate {
    pub bpm: f64,
    pub acf_weighted: f64,
    /// 落在拍点上的 novelty 均值（原始值）。
    pub comb_mean: f64,
    /// 最终分数 = comb_mean × 先验。
    pub final_score: f64,
    pub phase_secs: f64,
}

/// 自算拍格结果（常数速度）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct TempoEstimate {
    pub bpm: f64,
    pub beat_period_secs: f64,
    pub first_beat_secs: f64,
    pub first_beat_ms: f64,
    /// 后半段相对前半段的最优相位漂移（毫秒）；绝对值大 ⇒ 常数速度模型可能不成立。
    pub phase_drift_ms: f64,
    /// 粗糙置信度 = (最优 - 次优) / 最优，∈ [0,1]。
    pub confidence: f64,
    /// 对齐质量 A = 拍点 novelty 均值 / 全曲 novelty 均值（>1 说明拍点确实更"有起音"）。
    pub alignment_ratio: f64,
    pub novelty_frames: usize,
    pub candidates: Vec<TempoCandidate>,
}

/// 时间轴：把"秒"映射到 novelty 帧索引（帧中心口径，可带切片起点偏移）。
#[derive(Debug, Clone, Copy)]
struct TimeMap {
    /// 切片第一帧的时间戳（秒）。
    t0: f64,
    fps: f64,
}

impl TimeMap {
    fn frame_of(&self, secs: f64) -> f64 {
        (secs - self.t0) * self.fps
    }
}

/// 从起音包络估计常数速度拍格。
pub fn estimate_constant_tempo(env: &OnsetEnvelope, opts: &TempoOptions) -> Result<TempoEstimate> {
    let fps = env.fps();
    let novelty = env.novelty(opts.novelty_window_secs);
    let n = novelty.len();
    if n < 64 {
        bail!("起音包络太短（{n} 帧），无法估计节拍");
    }
    let map = TimeMap {
        t0: env.first_frame_secs(),
        fps,
    };
    let end_t = env.last_frame_secs();
    let baseline = mean(&novelty).max(1e-9);

    // ---- 1. ACF + 先验 → 候选周期 ----------------------------------------
    let lag_min = (fps * 60.0 / opts.acf_max_bpm).max(2.0) as usize;
    // 下限取到 min_bpm 的一半之外（捕捉 octave 候选），下限不小于 0.4·min_bpm。
    let lag_max = (fps * 60.0 / (opts.min_bpm * 0.4)).min((n as f64) * 0.5) as usize;
    if lag_max <= lag_min + 2 {
        bail!("曲目太短，自相关窗口不足（lag {lag_min}..{lag_max}）");
    }

    let acf = |lag: usize| -> f64 {
        let mut acc = 0.0f64;
        for i in 0..(n - lag) {
            acc += (novelty[i] as f64) * (novelty[i + lag] as f64);
        }
        acc / (n - lag) as f64
    };

    struct Peak {
        lag_interp: f64,
        weighted: f64,
    }
    let mut peaks: Vec<Peak> = Vec::new();
    {
        let mut prev_prev: Option<f64> = None;
        let mut prev: Option<f64> = None;
        for lag in lag_min..=lag_max {
            let raw = acf(lag);
            let bpm = 60.0 * fps / lag as f64;
            let weighted = raw * prior(bpm, opts);
            if let (Some(p2), Some(p1)) = (prev_prev, prev) {
                if p1 > p2 && p1 >= weighted {
                    let lag_peak = (lag - 1) as f64
                        + 0.5 * (p2 - weighted) / (p2 - 2.0 * p1 + weighted + 1e-12);
                    peaks.push(Peak {
                        lag_interp: lag_peak,
                        weighted: p1,
                    });
                }
            }
            prev_prev = prev;
            prev = Some(weighted);
        }
    }
    peaks.sort_by(|a, b| {
        b.weighted
            .partial_cmp(&a.weighted)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    peaks.truncate(12);
    if peaks.is_empty() {
        bail!("自相关未找到任何节奏峰");
    }

    // 候选集合：ACF 峰 + 最强峰的 {0.5, 2/3, 3/4, 4/3, 3/2, 2} 倍 octave 关系。
    let best_acf_bpm = 60.0 * fps / peaks[0].lag_interp;
    let mut candidate_bpms: Vec<(f64, f64)> = peaks
        .iter()
        .map(|p| (60.0 * fps / p.lag_interp, p.weighted))
        .collect();
    for ratio in [0.5, 2.0 / 3.0, 0.75, 4.0 / 3.0, 1.5, 2.0] {
        candidate_bpms.push((best_acf_bpm * ratio, peaks[0].weighted * 0.5));
    }
    candidate_bpms.retain(|(b, _)| *b >= opts.min_bpm * 0.75 && *b <= opts.max_bpm * 1.25);
    candidate_bpms.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    candidate_bpms.dedup_by(|a, b| (a.0 - b.0).abs() < 0.01);

    // ---- 2. 梳状对齐 + 周期细化 ------------------------------------------
    let mut candidates: Vec<TempoCandidate> = Vec::new();
    for (bpm0, acf_weighted) in candidate_bpms {
        let p0 = 60.0 / bpm0;
        if p0 > 2.5 || p0 < 0.15 {
            continue;
        }
        let (period, phase, comb) = refine_grid(&novelty, &map, end_t, p0, opts);
        let bpm = 60.0 / period;
        if bpm < opts.min_bpm * 0.75 || bpm > opts.max_bpm * 1.25 {
            continue;
        }
        let final_score = comb * prior(bpm, opts);
        candidates.push(TempoCandidate {
            bpm,
            acf_weighted,
            comb_mean: comb,
            final_score,
            phase_secs: phase,
        });
    }
    candidates.sort_by(|a, b| {
        b.final_score
            .partial_cmp(&a.final_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if candidates.is_empty() {
        bail!("没有可用的拍格候选");
    }

    let best = candidates[0].clone();
    let beats = ((end_t - best.phase_secs) / (60.0 / best.bpm)).floor().max(0.0) as usize;
    if beats < opts.min_beats {
        bail!(
            "估计到的拍数过少（{beats} < {}），可能不是节拍性曲目（one-shot/环境音？）",
            opts.min_beats
        );
    }

    // 前半/后半最优相位漂移：常数速度模型的成立性检查。
    let half = n / 2;
    let phase_drift_ms = phase_drift(env, &novelty, half, 60.0 / best.bpm, opts.phase_step_ms);

    let confidence = if candidates.len() >= 2 {
        let second = candidates[1].final_score.max(1e-12);
        ((best.final_score - second) / best.final_score).clamp(0.0, 1.0)
    } else {
        0.5
    };

    Ok(TempoEstimate {
        bpm: best.bpm,
        beat_period_secs: 60.0 / best.bpm,
        first_beat_secs: best.phase_secs,
        first_beat_ms: best.phase_secs * 1000.0,
        phase_drift_ms,
        confidence,
        alignment_ratio: best.comb_mean / baseline,
        novelty_frames: n,
        candidates,
    })
}

/// novelty 上"梳状对齐"的均值分数（给定周期与相位，绝对秒）。
fn comb_mean(
    novelty: &[f32],
    map: &TimeMap,
    end_t: f64,
    period: f64,
    phase: f64,
) -> (f64, usize) {
    let mut acc = 0.0f64;
    let mut cnt = 0usize;
    let mut t = phase;
    while t < end_t {
        let idx = map.frame_of(t);
        if idx >= 0.0 && idx <= (novelty.len() - 1) as f64 {
            acc += interp(novelty, idx) as f64;
            cnt += 1;
        }
        t += period;
    }
    if cnt == 0 {
        (0.0, 0)
    } else {
        (acc / cnt as f64, cnt)
    }
}

/// 在周期邻域内先粗后细地搜索 (周期, 相位)，返回 `(period, phase, comb_mean)`。
fn refine_grid(
    novelty: &[f32],
    map: &TimeMap,
    end_t: f64,
    period0: f64,
    opts: &TempoOptions,
) -> (f64, f64, f64) {
    // 粗搜：±1.5% 步长 0.1%。
    let mut best = (period0, 0.0, f64::NEG_INFINITY);
    for step in 0..=30 {
        let scale = 0.985 + 0.001 * step as f64;
        let period = period0 * scale;
        let (phase, score) = best_phase(novelty, map, end_t, period, opts.phase_step_ms);
        if score > best.2 {
            best = (period, phase, score);
        }
    }
    // 细搜：±0.1% 步长 0.01%；相位步长减半。
    let p_coarse = best.0;
    for step in 0..=20 {
        let scale = 0.999 + 0.0001 * step as f64;
        let period = p_coarse * scale;
        let (phase, score) = best_phase(
            novelty,
            map,
            end_t,
            period,
            (opts.phase_step_ms * 0.5).max(0.5),
        );
        if score > best.2 {
            best = (period, phase, score);
        }
    }
    best
}

/// 固定周期下的最优相位（步长 `step_ms`），返回 `(phase_secs, comb_mean)`。
fn best_phase(
    novelty: &[f32],
    map: &TimeMap,
    end_t: f64,
    period: f64,
    step_ms: f64,
) -> (f64, f64) {
    let n_phases = ((period * 1000.0 / step_ms).round() as usize).max(8);
    let mut best_phase = 0.0;
    let mut best_score = f64::NEG_INFINITY;
    for i in 0..n_phases {
        let phase = i as f64 * period / n_phases as f64;
        let (score, _) = comb_mean(novelty, map, end_t, period, phase);
        if score > best_score {
            best_score = score;
            best_phase = phase;
        }
    }
    (best_phase, best_score)
}

/// 前后半段在固定周期下的最优相位差（毫秒）。
fn phase_drift(
    env: &OnsetEnvelope,
    novelty: &[f32],
    half_frames: usize,
    period: f64,
    step_ms: f64,
) -> f64 {
    if half_frames < 64 || novelty.len() < 2 * half_frames {
        return 0.0;
    }
    let map_a = TimeMap {
        t0: env.frame_time_secs(0.0),
        fps: env.fps(),
    };
    let end_a = env.frame_time_secs(half_frames as f64 - 1.0);
    let (phase_a, score_a) = best_phase(&novelty[..half_frames], &map_a, end_a, period, step_ms);

    let map_b = TimeMap {
        t0: env.frame_time_secs(half_frames as f64),
        fps: env.fps(),
    };
    let end_b = env.frame_time_secs(novelty.len() as f64 - 1.0);
    let (phase_b, score_b) = best_phase(
        &novelty[half_frames..],
        &map_b,
        end_b,
        period,
        step_ms,
    );
    if !score_a.is_finite() || !score_b.is_finite() {
        return 0.0;
    }
    // 相位差取模到 ±半拍内（两段各自在自己的时间轴里找相位，相位是"绝对秒"）。
    let mut d = phase_b - phase_a;
    while d > period / 2.0 {
        d -= period;
    }
    while d < -period / 2.0 {
        d += period;
    }
    d * 1000.0
}

fn prior(bpm: f64, opts: &TempoOptions) -> f64 {
    if bpm <= 0.0 {
        return 0.0;
    }
    let oct = (bpm / opts.prior_center_bpm).log2();
    let w = opts.prior_width_octaves.max(0.05);
    (-0.5 * (oct / w).powi(2)).exp().clamp(0.02, 1.0)
}

fn mean(v: &[f32]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.iter().map(|x| *x as f64).sum::<f64>() / v.len() as f64
}
