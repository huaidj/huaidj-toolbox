//! K1–K9 检测器与判决引擎。
//!
//! 每个检测器独立给出 value/unit/evidence；判决只由**已列出的证据**推导，
//! 依据不足一律 `undetermined`（无法判断）。平台名不进入任何判据。

use crate::analyze::{Metrics, Thresholds, WallInfo};
use crate::facts::{Confidence, DetectorFact, Verdict, VerdictCode};
use crate::pcm::StreamInfo;
use serde_json::json;

/// LAME/MP3 家族"低通截止频率 ↔ 位率"标定表：**在 T1 素材（44.1k）上跑 ladder 夹具实测**
/// （见 findings/Q21-authenticity-detection.md §夹具与阈值来源）。单位 kHz。
/// 实测值（2026-10-14，pinned ffmpeg 9.0 / libmp3lame）：96→15.2、128→16.6、160→17.25、
/// 192→18.7、224→19.35、256→19.3、320→20.0；VBR：-q:a7≈96、-q:a5≈128、-q:a2≈192、
/// -q:a0 无带内截止（≈21.5k，无法用截止识别）。
pub const LAME_CUTOFF_TABLE_44K: &[(u32, f32)] = &[
    (96, 15.2),
    (128, 16.6),
    (160, 17.25),
    (192, 18.7),
    (224, 19.35),
    (256, 19.3),
    (320, 20.0),
];

/// 两个档位在这个窗内不可区分（如 224 与 256 实测仅差 50 Hz）。
const BITRATE_AMBIGUITY_KHZ: f32 = 0.3;

/// 常被引用的"某码率对应截止"容差（kHz）。
const BITRATE_TOLERANCE_KHZ: f32 = 1.0;

pub fn estimate_source_bitrate(cutoff_hz: f32, fs: u32) -> Option<(u32, f32)> {
    // 表按 44.1k 标定；48k 文件实测同族截止，容差内可直接套用（±1 kHz）。
    let mut best: Option<(u32, f32)> = None;
    for (kbps, cut) in LAME_CUTOFF_TABLE_44K {
        let d = (cut * 1000.0 - cutoff_hz).abs();
        if best.map(|b| d < b.1).unwrap_or(true) {
            best = Some((*kbps, d));
        }
    }
    let _ = fs;
    best.filter(|(_, d)| *d <= BITRATE_TOLERANCE_KHZ * 1000.0)
}

/// 与截止相容的全部档位（含混淆区间内的邻居，避免把 224/256 说成唯一答案）。
pub fn estimate_source_bitrate_candidates(cutoff_hz: f32) -> Vec<(u32, f32)> {
    let mut out: Vec<(u32, f32)> = LAME_CUTOFF_TABLE_44K
        .iter()
        .map(|(kbps, cut)| (*kbps, (cut * 1000.0 - cutoff_hz).abs()))
        .filter(|(_, d)| *d <= BITRATE_TOLERANCE_KHZ * 1000.0)
        .collect();
    out.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// 判决用的可调判据（全部在夹具上校准）。
#[derive(Clone, Copy, Debug)]
pub struct DecisionThresholds {
    /// 砖墙：落差（dB）。
    pub brick_drop_db: f32,
    /// 砖墙：陡度（dB/kHz）。
    pub brick_steep: f32,
    /// 砖墙：墙上方"洞"（dB，相对 ref，负值）。
    pub brick_hole_db: f32,
    /// 高采样率判"非原生"的截止上限。
    pub non_native_cutoff_hz: f32,
    /// 镜像相关判"合成 HF"。
    pub mirror_r: f32,
    /// HF 平坦度判"噪声填充"。
    pub hf_flatness: f32,
    /// 包络去相关判据（低于此值配合高平坦度）。
    pub envelope_corr_low: f32,
    /// 块状伪影。
    pub blockiness_r: f32,
    /// pre-echo（dB，越高越可疑）。
    pub pre_echo_db: f32,
    /// 中频立体声相关上限（用于强度立体声线索）。
    pub mid_corr_max: f32,
    /// HF 立体声相关下限（强度立体声线索）。
    pub hf_corr_min: f32,
    /// pre-echo 判据所需的"从安静起振"瞬态数量下限。
    pub min_onsets: usize,
    /// 距奈奎斯特多近的"内容上边缘"视为正常（不算带内截止）。
    pub benign_near_nyquist_hz: f32,
    /// "截止 ↔ 更低码率档位"匹配允许的表内距离（Hz）：跨档位转码指控要求匹配得足够近。
    pub tier_match_hz: f32,
    /// 二次编码判据：14–16.4 kHz → 16.8–19.5 kHz 的"悬崖"（dB）需 ≥ 此值才指控转码。
    pub second_encode_cliff_db: f32,
    /// 二次编码判据：14–16.4 kHz 段本身要够健康（≥ 此值 dB rel），否则视为"素材本来就暗"。
    pub second_encode_lowband_min_db: f32,
}

impl Default for DecisionThresholds {
    fn default() -> Self {
        Self {
            brick_drop_db: 22.0,
            brick_steep: 70.0,
            brick_hole_db: -40.0,
            non_native_cutoff_hz: 23000.0,
            benign_near_nyquist_hz: 1200.0,
            tier_match_hz: 350.0,
            // 悬崖阈值：真 192 kbps MP3 实测 22.3 dB（其自身低通在 18.7 kHz，台阶较浅），
            // 真 320 kbps 2–13 dB，128k→320k 二次编码 36–38 dB ⇒ 取 30 dB 留两侧余量。
            second_encode_cliff_db: 30.0,
            second_encode_lowband_min_db: -25.0,
            // 折叠相位一致性阈值：T6 夹具 0.756（最佳相位）；144 首真机最大 0.47（伪相关，随轴单调衰减），
            // T1/T1r/T7 ≤0.13。取 0.6 留出两侧余量。
            mirror_r: 0.6,
            hf_flatness: 0.55,
            envelope_corr_low: 0.15,
            blockiness_r: 0.5,
            // pre-echo 判据：真机"瞬态前能量比"中位分布在 -11 dB 附近（连续性素材的假象），
            // 夹具里真正被涂抹的起振 ≥ -6 dB，故阈值取 -6 dB 并额外要求起振数量。
            pre_echo_db: -6.0,
            min_onsets: 5,
            mid_corr_max: 0.85,
            hf_corr_min: 0.995,
        }
    }
}

fn fmt(v: f32, digits: usize) -> String {
    if !v.is_finite() {
        return "n/a".into();
    }
    format!("{v:.digits$}")
}

fn band_at<'a>(m: &'a Metrics, key: &str) -> Option<f32> {
    m.band_levels_rel_db.get(key).copied()
}

/// 顶部八度/相关频带的证据串（K1/K2 共用，保证可复核）。
fn spectrum_evidence(m: &Metrics) -> String {
    let picks = [
        "8k-11k", "11k-14k", "14k-16k", "16k-18k", "18k-20k", "20k-21k", "21k-22.05k",
        "22.05k-24k", "24k-28k", "28k-32k", "32k-40k",
    ];
    let mut parts = Vec::new();
    for p in picks {
        if let Some(v) = band_at(m, p) {
            parts.push(format!("{p} {v:.1} dB(rel 1-6k 中位)"));
        }
    }
    parts.join("; ")
}

pub struct Detection {
    pub detectors: Vec<DetectorFact>,
    pub verdict: Verdict,
    pub notes: Vec<String>,
}

pub fn detect(stream: &StreamInfo, m: &Metrics) -> Detection {
    let th = DecisionThresholds::default();
    let fs = stream.sample_rate_hz;
    let nyq = m.nyquist_hz;
    let mut detectors = Vec::new();
    let mut reasons: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    // ---------------- K1 绝对截止频率 ----------------
    let (k1_value, k1_evidence, k1_hint) = match (&m.wall, m.cutoff_hz) {
        (Some(w), _) => (
            json!(w.wall_hz),
            format!(
                "采样率 {fs} Hz（奈奎斯特 {nyq:.0} Hz）；检出带内砖墙 @ {:.0} Hz（落差 {:.1} dB，过渡 {:.0}–{:.0} Hz）",
                w.wall_hz, w.drop_db, w.transition_lo_hz, w.transition_hi_hz
            ),
            "cutoff_in_band",
        ),
        (None, Some(c)) if m.cutoff_at_nyquist => (
            json!(c),
            format!(
                "采样率 {fs} Hz；最高有内容频率 {c:.0} Hz ≈ 奈奎斯特 {nyq:.0} Hz，未见带内截止（频带电平：{}）",
                spectrum_evidence(m)
            ),
            "extends_to_nyquist",
        ),
        (None, Some(c)) => (
            json!(c),
            format!(
                "采样率 {fs} Hz；最高有内容频率 {c:.0} Hz，但未见陡峭砖墙（可能为自然衰减；频带电平：{}）",
                spectrum_evidence(m)
            ),
            "gradual_rolloff",
        ),
        (None, None) => (
            serde_json::Value::Null,
            "频谱无可用高频内容，无法估计截止频率".to_string(),
            "insufficient",
        ),
    };
    detectors.push(DetectorFact {
        id: "K1".into(),
        name: "绝对截止频率".into(),
        value: k1_value.clone(),
        unit: "Hz".into(),
        evidence: k1_evidence.clone(),
        hint: k1_hint.into(),
        hint_zh: match k1_hint {
            "cutoff_in_band" => "检出带内截止（需 K2 形状佐证）".into(),
            "extends_to_nyquist" => "内容延伸至奈奎斯特".into(),
            "gradual_rolloff" => "自然衰减/无法定性".into(),
            _ => "依据不足".into(),
        },
        threshold: Some(json!(th.non_native_cutoff_hz)),
    });

    // ---------------- K2 截止形状/陡度 ----------------
    let (k2_value, k2_evidence, k2_hint) = match &m.wall {
        Some(w) => {
            let hole = m.hf_floor_rel_db.unwrap_or(f32::NAN);
            let brick = is_brick(w, hole, &th);
            (
                json!({
                    "drop_db": w.drop_db,
                    "steep_db_per_khz": w.steep_db_per_khz,
                    "hole_db": hole,
                    "above_median_rel_db": w.above_median_rel_db,
                }),
                format!(
                    "墙落差 {:.1} dB；陡度 {:.0} dB/kHz；墙上方中位电平 {:.1} dB(rel)；过渡带 {:.0}→{:.0} Hz",
                    w.drop_db, w.steep_db_per_khz, w.above_median_rel_db, w.transition_lo_hz, w.transition_hi_hz
                ),
                if brick { "brick_wall" } else { "soft_cutoff" },
            )
        }
        None => (
            serde_json::Value::Null,
            format!(
                "无带内砖墙可测；噪声底(6k+ 10 分位) {:.1} dB(rel)，近奈奎斯特 2k 内容 {} dB(rel)",
                m.noise_floor_rel_db,
                m.top_content_rel_db.map(|v| fmt(v, 1)).unwrap_or("n/a".into())
            ),
            "no_wall",
        ),
    };
    detectors.push(DetectorFact {
        id: "K2".into(),
        name: "截止形状/陡度".into(),
        value: k2_value,
        unit: "dB / dB_per_kHz".into(),
        evidence: k2_evidence,
        hint: k2_hint.into(),
        hint_zh: match k2_hint {
            "brick_wall" => "砖墙（有损编码特征）".into(),
            "soft_cutoff" => "有截止但形状平缓".into(),
            _ => "无砖墙".into(),
        },
        threshold: Some(json!({
            "drop_db": th.brick_drop_db,
            "steep_db_per_khz": th.brick_steep,
            "hole_db": th.brick_hole_db,
        })),
    });

    // ---------------- K3 位深/抖动 ----------------
    let bd = &m.bitdepth;
    let k3_hint = if bd.plausible_wrap {
        "bit_depth_wrap"
    } else if bd.effective_bits == 0 {
        "insufficient"
    } else {
        "consistent"
    };
    detectors.push(DetectorFact {
        id: "K3".into(),
        name: "抖动/噪声底与有效位深".into(),
        value: json!({
            "declared_bits": bd.declared_bits,
            "grid_bits": bd.grid_bits,
            "low8_zero_frac": bd.low8_zero_frac,
            "samples_checked": bd.samples_checked,
        }),
        unit: "bits".into(),
        evidence: format!(
            "{}；样本 {}/{} 对齐（low8 零位占比 {}）",
            bd.note,
            bd.grid_bits,
            bd.declared_bits.map(|d| d.to_string()).unwrap_or("?".into()),
            bd.low8_zero_frac.map(|v| fmt(v, 4)).unwrap_or("n/a".into())
        ),
        hint: k3_hint.into(),
        hint_zh: match k3_hint {
            "bit_depth_wrap" => "疑似位深包装（低位恒零）".into(),
            "consistent" => "位深与容器声明相容".into(),
            _ => "依据不足".into(),
        },
        threshold: Some(json!({"max_plausible_grid_bits_for_wrap": 17})),
    });

    // ---------------- K4 HF 合成/相关性 ----------------
    let flat = m.hf_flatness.unwrap_or(f32::NAN);
    let flat_core = m.core_flatness;
    let enh_corr = m.envelope_corr.unwrap_or(f32::NAN);
    let k4_suspect = flat.is_finite()
        && flat >= th.hf_flatness
        && enh_corr.is_finite()
        && enh_corr <= th.envelope_corr_low
        && m.hf_flatness.is_some();
    // 说明：blockiness（HF 谱块状度）只作为证据输出、**不**参与判决——真机 144 首里
    // 它在若干正常素材上也 >0.5（周期性 HF 结构），单独不可用于定性。
    detectors.push(DetectorFact {
        id: "K4".into(),
        name: "HF 合成/去相关".into(),
        value: json!({
            "hf_flatness": m.hf_flatness,
            "core_flatness": flat_core,
            "hf_lf_envelope_corr": m.envelope_corr,
            "blockiness_r": m.blockiness.as_ref().map(|b| b.best_r),
            "blockiness_lag_hz": m.blockiness.as_ref().map(|b| b.best_lag_hz),
        }),
        unit: "ratio".into(),
        evidence: format!(
            "HF 谱平坦度 {}（核心带 {}）；HF-LF 包络相关 {}；HF 谱块状度 {} @ {} Hz",
            fmt(flat, 3),
            fmt(flat_core, 3),
            fmt(enh_corr, 3),
            m.blockiness.as_ref().map(|b| fmt(b.best_r, 3)).unwrap_or("n/a".into()),
            m.blockiness.as_ref().map(|b| fmt(b.best_lag_hz, 0)).unwrap_or("n/a".into())
        ),
        hint: if k4_suspect { "hf_synthesis" } else { "none" }.into(),
        hint_zh: if k4_suspect {
            "HF 呈噪声填充/去相关特征（增强嫌疑）".into()
        } else {
            "未见 HF 合成线索".into()
        },
        threshold: Some(json!({
            "hf_flatness": th.hf_flatness,
            "envelope_corr_low": th.envelope_corr_low,
            "blockiness_r": th.blockiness_r,
        })),
    });

    // ---------------- K5 镜像/折叠痕迹 ----------------
    let (k5_value, k5_evidence, k5_hint) = match &m.mirror {
        Some(mi) => (
            json!({
                "metric": mi.metric,
                "best_axis_hz": mi.best_axis_hz,
                "best_coh": mi.best_r,
                "compare_band_hz": mi.compare_band_hz,
                "windows": mi.windows,
                "top_axes": mi.top_axes,
            }),
            format!(
                "折叠镜像相位一致性（判据带 {:.0}–{:.0} Hz 对镜像带，X(2a−f)=conj(X(f)) 时为 1；含 4 相位帧栅格扫描，探针窗 {} 个，相位 {}）：最强轴 {:.0} Hz coh={:.3}（前 4：{}）",
                mi.compare_band_hz.0,
                mi.compare_band_hz.1,
                mi.probe_windows,
                if mi.phase > 3 { "主分析".to_string() } else { format!("{}", mi.phase) },
                mi.best_axis_hz,
                mi.best_r,
                mi.top_axes
                    .iter()
                    .map(|(a, r)| format!("{a:.0}Hz/{r:.2}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            if mi.best_r >= th.mirror_r {
                "mirrored_hf"
            } else {
                "none"
            },
        ),
        None => (
            serde_json::Value::Null,
            "无可评估的镜像轴（高频无内容或频率范围不足）".into(),
            "insufficient",
        ),
    };
    detectors.push(DetectorFact {
        id: "K5".into(),
        name: "镜像/折叠痕迹（相位一致性）".into(),
        value: k5_value,
        unit: "coherence".into(),
        evidence: k5_evidence,
        hint: k5_hint.into(),
        hint_zh: match k5_hint {
            "mirrored_hf" => "检出共轭折叠结构（HF 由低带折叠合成）".into(),
            "none" => "未见折叠镜像结构".into(),
            _ => "依据不足".into(),
        },
        threshold: Some(json!(th.mirror_r)),
    });

    // ---------------- K6 立体声 HF 宽度 ----------------
    let hf_corr = m.stereo.hf_corr;
    let mid_corr = m.stereo.mid_corr;
    let k6_suspect = !m.stereo.is_mono
        && hf_corr.map(|v| v >= th.hf_corr_min).unwrap_or(false)
        && mid_corr.map(|v| v <= th.mid_corr_max).unwrap_or(false);
    detectors.push(DetectorFact {
        id: "K6".into(),
        name: "立体声 HF 宽度".into(),
        value: json!({"band_corr": m.stereo.band_corr, "is_mono": m.stereo.is_mono}),
        unit: "pearson_r".into(),
        evidence: format!(
            "分带 L/R 相关：中频(2-6k) {}；HF(≥14k) {}（单声道={}）",
            mid_corr.map(|v| fmt(v, 3)).unwrap_or("n/a".into()),
            hf_corr.map(|v| fmt(v, 3)).unwrap_or("n/a".into()),
            m.stereo.is_mono
        ),
        hint: if k6_suspect { "intensity_stereo" } else { "none" }.into(),
        hint_zh: if k6_suspect {
            "HF 收窄至近乎单声道（强度/联合立体声线索）".into()
        } else {
            "未见立体声异常".into()
        },
        threshold: Some(json!({"hf_corr_min": th.hf_corr_min, "mid_corr_max": th.mid_corr_max})),
    });

    // ---------------- K7 时域伪影 ----------------
    let pre = m.transient.pre_echo_ratio_db;
    // 证据-only：真机 144 首的"瞬态前能量比"中位分布在 -11 dB（连续性素材的假象），
    // 有损 pre-echo 的典型值反而更低（-20 dB 量级）——本夹具集上不可分，
    // 故只输出数值与阈值、**不**参与判决（记入报告"漏报与未做项"）。
    let k7_suspect = false;
    let k7_sample_sufficient = m.transient.onsets >= th.min_onsets;
    detectors.push(DetectorFact {
        id: "K7".into(),
        name: "时域伪影（pre-echo/瞬态）".into(),
        value: json!({
            "onsets": m.transient.onsets,
            "pre_echo_ratio_db": m.transient.pre_echo_ratio_db,
            "pre_echo_p90_db": m.transient.pre_echo_p90_db,
            "attack_slope_db": m.transient.attack_slope_db,
        }),
        unit: "dB".into(),
        evidence: format!(
            "检出瞬态 {} 个（判定所需 ≥{}，{}）；瞬态前 2–12 ms 与后 2–12 ms 能量比中位 {} dB（p90 {} dB）；起振斜率中位 {} dB/3ms——**证据项，不参与判决**（该量在真机连续性素材上中位约 -11 dB，无法与有损 pre-echo 区分）",
            m.transient.onsets,
            th.min_onsets,
            if k7_sample_sufficient { "样本量足够" } else { "样本量不足" },
            pre.map(|v| fmt(v, 1)).unwrap_or("n/a".into()),
            m.transient.pre_echo_p90_db.map(|v| fmt(v, 1)).unwrap_or("n/a".into()),
            m.transient.attack_slope_db.map(|v| fmt(v, 1)).unwrap_or("n/a".into())
        ),
        hint: if k7_suspect { "pre_echo" } else { "none" }.into(),
        hint_zh: if k7_suspect {
            "瞬态前能量偏高（pre-echo 嫌疑）".into()
        } else {
            "仅证据：不参与判决".into()
        },
        threshold: Some(json!(th.pre_echo_db)),
    });

    // ---------------- K9 码率估计（表 + 截止） ----------------
    let est = m
        .wall
        .as_ref()
        .filter(|w| is_brick(w, m.hf_floor_rel_db.unwrap_or(f32::NAN), &th))
        .and_then(|w| estimate_source_bitrate(w.wall_hz, fs));
    detectors.push(DetectorFact {
        id: "K9".into(),
        name: "码率估计（截止标定表）".into(),
        value: json!(est.map(|(k, d)| json!({"kbps": k, "cutoff_delta_hz": d}))),
        unit: "kbps".into(),
        evidence: match (&m.wall, est) {
            (Some(w), Some((k, d))) => {
                let table_cut = LAME_CUTOFF_TABLE_44K
                    .iter()
                    .find(|(kbps, _)| *kbps == k)
                    .map(|(_, c)| *c)
                    .unwrap_or(f32::NAN);
                let cands = estimate_source_bitrate_candidates(w.wall_hz);
                let extra = if cands.len() > 1 {
                    format!(
                        "；混淆区间（±{:.0} Hz）内还相容：{}",
                        BITRATE_AMBIGUITY_KHZ * 1000.0,
                        cands[1..]
                            .iter()
                            .map(|(kbps, _)| format!("{kbps} kbps"))
                            .collect::<Vec<_>>()
                            .join("、")
                    )
                } else {
                    String::new()
                };
                format!(
                    "截止 {:.0} Hz 最接近 LAME 表 {k} kbps（表值 {:.2} kHz，差 {:.0} Hz；判定容差 ±{:.0} Hz，表在 44.1k 上由 ladder 夹具实测）{}",
                    w.wall_hz, table_cut, d, BITRATE_TOLERANCE_KHZ * 1000.0, extra
                )
            }
            _ => "无砖墙或截止不在表内，不给码率估计（不猜）".to_string(),
        },
        hint: if est.is_some() { "bitrate_match" } else { "none" }.into(),
        hint_zh: if est.is_some() {
            "截止与某码率档位一致".into()
        } else {
            "无可匹配档位".into()
        },
        threshold: Some(json!(BITRATE_TOLERANCE_KHZ * 1000.0)),
    });

    // ---------------- K8 跨来源对账（需配对样本，单文件时说明未执行） ----------------
    detectors.push(DetectorFact {
        id: "K8".into(),
        name: "同曲跨来源对账".into(),
        value: serde_json::Value::Null,
        unit: "n/a".into(),
        evidence: "单文件分析下不可得；用 `HuaiDJForensics compare --a <高格式> --b <低格式>` 执行逐样本对账"
            .into(),
        hint: "not_run".into(),
        hint_zh: "本次未执行（无配对样本）".into(),
        threshold: None,
    });

    // ---------------- 判决 ----------------
    let brick = m
        .wall
        .as_ref()
        .map(|w| is_brick(w, m.hf_floor_rel_db.unwrap_or(f32::NAN), &th))
        .unwrap_or(false);
    let lossy_container = stream.container_lossy || stream.codec_known_lossy;
    let codec_is_lossless = stream.codec_known_lossless;

    let (code, confidence, missing) = if lossy_container {
        // 有损容器要拆成两类（用户语义要求）：
        //   lossy_source        = 有损格式本身，带宽/截止与其**声称档位相符** ⇒ 中性结论，不是问题；
        //   suspected_transcode = 才有"带宽/截止明显低于声称档位"的证据（如容器写 320kbps 而截止 ~16.5 kHz）。
        // 防误报：跨档位比较需要"截止能对上更低档位（表内距离近）"且差距 ≥ 40 kbps 才判转码。
        let declared_kbps = stream
            .bit_rate_bps
            .map(|b| b as f64 / 1000.0)
            .filter(|v| *v >= 32.0);
        reasons.push(format!(
            "容器/编码本身即为有损（format={} codec={}）；**有损格式本身不等于假货**",
            stream.format_name, stream.codec_name
        ));
        if let Some(w) = &m.wall {
            reasons.push(format!(
                "带内截止 {:.0} Hz、落差 {:.1} dB、陡度 {:.0} dB/kHz（K1/K2/K9）",
                w.wall_hz, w.drop_db, w.steep_db_per_khz
            ));
        } else {
            reasons.push(format!(
                "未见带内砖墙（近奈奎斯特 2k 内容 {} dB(rel)）；高档位有损编码常无低通，与此一致（K1/K2）",
                fmt(m.top_content_rel_db.unwrap_or(f32::NAN), 1)
            ));
        }
        // 二次编码的正证据（无论外圈墙是否可测都要检查）：14–16.4 kHz 段健康（≥ -25 dB rel，
        // 说明素材本身有高频内容）而 16.8–19.5 kHz 段比它低 ≥ 20 dB ⇒ 16.6–18.7 kHz 附近有一道
        // "内容级悬崖"（第一代编码器低通残留）。实测：真 320 kbps（正常编码）台阶 6–12 dB；
        // 128k→320k 二次编码 26–36 dB；真机 18 首 320kbps 中 17 首为 2–12 dB。
        // 局限：素材本身被刻意低通到 ~16.6 kHz 时会同样触发（单文件不可分）⇒ 判 low 置信 + 需复核。
        let cliff = match (m.hf_low_band_rel_db, m.hf_hole_band_rel_db) {
            (Some(a), Some(b)) => a - b,
            _ => f32::NAN,
        };
        let low_band_ok = m
            .hf_low_band_rel_db
            .map(|v| v >= th.second_encode_lowband_min_db)
            .unwrap_or(false);
        let claims_high_tier = declared_kbps.map(|v| v >= 192.0).unwrap_or(false);
        let second_encode = claims_high_tier && cliff.is_finite() && cliff >= th.second_encode_cliff_db && low_band_ok;
        if second_encode {
            reasons.push(format!(
                "容器声称约 {} kbps，但 14–16.4 kHz 段 {} dB(rel) 与 16.8–19.5 kHz 段 {} dB(rel) 之间存在 {:.1} dB 悬崖（≥{:.0} dB）：**内容级带宽**在约 16.6 kHz 处终结，明显低于声称档位，更像由较低码率二次编码得到（K1/K9）",
                declared_kbps.map(|v| format!("{v:.0}")).unwrap_or("?".into()),
                fmt(m.hf_low_band_rel_db.unwrap_or(f32::NAN), 1),
                fmt(m.hf_hole_band_rel_db.unwrap_or(f32::NAN), 1),
                cliff,
                th.second_encode_cliff_db
            ));
            if let Some(w) = &m.wall {
                reasons.push(format!(
                    "外圈截止 {:.0} Hz（落差 {:.1} dB）是编码器自身的噪声底（与声称档位相符），不构成反证（K1/K2）",
                    w.wall_hz, w.drop_db
                ));
            }
        }
        match (declared_kbps, est) {
            _ if second_encode => (
                VerdictCode::SuspectedTranscode,
                Confidence::Low,
                Some("内容级悬崖也可能来自素材端刻意低通（如母带低通到 16.6 kHz）；单文件不可分，需人工复核或同曲对照".into()),
            ),
            (Some(dk), Some((ek, dist))) => {
                let gap = dk - ek as f64;
                if dk >= 192.0 && gap >= 40.0 && dist <= th.tier_match_hz {
                    reasons.push(format!(
                        "容器声称约 {:.0} kbps，但截止 {:.0} Hz 对应 {ek} kbps 档位（表内相差 {:.0} Hz ≤ {:.0} Hz）：带宽明显低于声称档位（K9）",
                        dk,
                        m.wall.as_ref().map(|w| w.wall_hz).unwrap_or(f32::NAN),
                        dist,
                        th.tier_match_hz
                    ));
                    (VerdictCode::SuspectedTranscode, Confidence::High, None)
                } else {
                    reasons.push(format!(
                        "容器声称约 {:.0} kbps，截止 {:.0} Hz 对应 {ek} kbps 档位（相差 {:.0} Hz）：**带宽与档位相符，未见异常**（K9）",
                        dk,
                        m.wall.as_ref().map(|w| w.wall_hz).unwrap_or(f32::NAN),
                        dist
                    ));
                    (
                        VerdictCode::LossySource,
                        Confidence::High,
                        Some(format!(
                            "结论只说明\"有损来源且带宽与 {ek} kbps 档位相符\"；不判断音质好坏、不判断是否二次编码（如需更严格需已知编码器/编码历史）"
                        )),
                    )
                }
            }
            (Some(dk), None) => {
                reasons.push(format!(
                    "容器声称约 {:.0} kbps，未检出带内截止（高档位/VBR 常见）：与声称档位一致，未见异常（K1/K2/K9）",
                    dk
                ));
                (
                    VerdictCode::LossySource,
                    Confidence::High,
                    Some("未检出低通；无法估计源档位（高档位或 VBR 无低通属正常）".into()),
                )
            }
            (None, Some((ek, dist))) => {
                reasons.push(format!(
                    "容器未给出可用码率；截止 {:.0} Hz 对应 {ek} kbps 档位（相差 {:.0} Hz）：作为有损来源**本身未见异常**（K9）；因缺少声称档位，不做转码指控",
                    m.wall.as_ref().map(|w| w.wall_hz).unwrap_or(f32::NAN),
                    dist
                ));
                (
                    VerdictCode::LossySource,
                    Confidence::Medium,
                    Some("缺少容器声称码率，无法做\"档位 vs 带宽\"比较".into()),
                )
            }
            (None, None) => {
                reasons.push(
                    "容器/编码为有损，但既无可声称码率也无可测截止：作为有损来源本身，未见异常（K1–K9）"
                        .to_string(),
                );
                (
                    VerdictCode::LossySource,
                    Confidence::Low,
                    Some("缺少声称码率与截止信息，仅能确认\"来源是有损格式\"".into()),
                )
            }
        }
    } else if brick {
        let w = m.wall.as_ref().expect("brick implies wall");
        if fs >= 88200 && w.wall_hz <= th.non_native_cutoff_hz {
            reasons.push(format!(
                "采样率 {fs} Hz 但内容在 {:.0} Hz 处有落差 {:.1} dB、陡度 {:.0} dB/kHz 的砖墙，墙上方中位 {:.1} dB(rel)：高采样率不成立（K1/K2）",
                w.wall_hz, w.drop_db, w.steep_db_per_khz, w.above_median_rel_db
            ));
            if let Some((k, d)) = est {
                reasons.push(format!(
                    "截止与 LAME 表 {k} kbps（{:.0} Hz 差）一致：更像「低码率源升采样」（K9）",
                    d
                ));
            }
            (VerdictCode::SuspectedUpsample, Confidence::High, None)
        } else if w.wall_hz <= th.non_native_cutoff_hz {
            reasons.push(format!(
                "无头绪的高格式疑虑不成立，但检出带内砖墙 {:.0} Hz（落差 {:.1} dB、陡度 {:.0} dB/kHz、墙上方 {:.1} dB rel）（K1/K2）",
                w.wall_hz, w.drop_db, w.steep_db_per_khz, w.above_median_rel_db
            ));
            match est {
                Some((k, d)) => {
                    reasons.push(format!("截止与 LAME 表 {k} kbps 相差 {:.0} Hz（K9）", d));
                    (VerdictCode::SuspectedTranscode, Confidence::High, None)
                }
                None => (
                    VerdictCode::SuspectedTranscode,
                    Confidence::Medium,
                    Some("截止形状像编码低通，但不匹配已标定码率表；不能排除母带端刻意低通".into()),
                ),
            }
        } else {
            reasons.push(format!(
                "带内砖墙位于 {:.0} Hz（接近奈奎斯特），仅凭单文件无法定性（K1/K2）",
                w.wall_hz
            ));
            (
                VerdictCode::Undetermined,
                Confidence::Low,
                Some("截止接近奈奎斯特，需同曲多来源对账（K8）才能分辨编码低通与母带低通".into()),
            )
        }
    } else {
        // 无砖墙：先看是否仍有"带内截止"（落差/空洞不足以判砖墙）。
        // 这种情况下单文件不可分（编码低通 / 重采样残留 / 母带端刻意低通），一律无法判断。
        let nyq = stream.sample_rate_hz as f32 / 2.0;
        let in_band_wall = m
            .wall
            .as_ref()
            .filter(|w| w.wall_hz < nyq - th.benign_near_nyquist_hz);
        if let Some(w) = in_band_wall {
            reasons.push(format!(
                "检出带内截止 {:.0} Hz（落差 {:.1} dB、陡度 {:.0} dB/kHz、墙上方中位 {:.1} dB rel），但空洞/陡度不足以判为编码低通；单文件无法区分编码低通、重采样残留与母带端刻意低通（K1/K2/K9）",
                w.wall_hz, w.drop_db, w.steep_db_per_khz, w.above_median_rel_db
            ));
            if let Some((k, d)) = est {
                reasons.push(format!(
                    "截止与 LAME 表 {k} kbps 相差 {:.0} Hz（K9）——未达'砖墙'判据，故不据此定转码",
                    d
                ));
            }
            reasons.push(format!(
                "参考：已标定有损来源的真机样本在墙上方为 {:.0} dB 及以下（近静音），本文件墙上方 {:.1} dB rel",
                th.brick_hole_db, w.above_median_rel_db
            ));
            (
                VerdictCode::Undetermined,
                Confidence::Low,
                Some("带内截止的形状不足以定性；如需定性需同曲多来源对账（K8）或已知编码器截断表".into()),
            )
        } else {
            // 无砖墙、无带内截止：看增强线索、位深包装、位深与高采样率组合
            let mut enh_cues: Vec<&str> = Vec::new();
        if m.mirror.as_ref().map(|mi| mi.best_r >= th.mirror_r).unwrap_or(false) {
            enh_cues.push("K5 镜像结构");
        }
        if k4_suspect {
            enh_cues.push("K4 HF 噪声填充/去相关");
        }
        if k7_suspect {
            enh_cues.push("K7 pre-echo 偏高");
        }        if !enh_cues.is_empty() {
            for c in &enh_cues {
                match *c {
                    "K5 镜像结构" => reasons.push(format!(
                        "谱在 {:.0} Hz 轴上有共轭折叠结构（相位一致性 coh={:.3} ≥ {:.2}）（K5）",
                        m.mirror.as_ref().map(|mi| mi.best_axis_hz).unwrap_or(f32::NAN),
                        m.mirror.as_ref().map(|mi| mi.best_r).unwrap_or(f32::NAN),
                        th.mirror_r
                    )),
                    "K4 HF 噪声填充/去相关" => reasons.push(format!(
                        "HF 谱平坦度 {}（噪声填充型）且 HF-LF 包络相关 {}（K4）",
                        fmt(m.hf_flatness.unwrap_or(f32::NAN), 3),
                        fmt(m.envelope_corr.unwrap_or(f32::NAN), 3)
                    )),
                    _ => reasons.push(format!(
                        "瞬态前能量比中位 {} dB ≥ {} dB（K7）",
                        fmt(pre.unwrap_or(f32::NAN), 1),
                        th.pre_echo_db
                    )),
                }
            }
            let conf = if enh_cues.len() >= 2 {
                Confidence::High
            } else {
                Confidence::Medium
            };
            (VerdictCode::SuspectedEnhancement, conf, None)
        } else if bd.plausible_wrap {
            reasons.push(format!(
                "容器声明 {} bit，但样本全部对齐在 2^-{} 网格（low8 零位占比 {}）（K3）",
                bd.declared_bits.unwrap_or(0),
                bd.effective_bits,
                fmt(bd.low8_zero_frac.unwrap_or(f32::NAN), 4)
            ));
            (VerdictCode::SuspectedUpsample, Confidence::High, None)
        } else if codec_is_lossless || stream.native_float {
            let top = m.top_content_rel_db.unwrap_or(f32::NAN);
            if m.cutoff_at_nyquist
                || top >= crate::analyze::Thresholds::default().top_content_rel_db
            {
                reasons.push(format!(
                    "无损容器（{}/{}），内容延伸至奈奎斯特（{:.0} Hz）；近奈奎斯特 2k 内容 {:.1} dB(rel)；未见砖墙、镜像与位深包装（K1/K2/K3/K5）",
                    stream.format_name,
                    stream.codec_name,
                    m.cutoff_hz.unwrap_or(nyq as f32),
                    top
                ));
                (VerdictCode::NoAnomalyDetected, Confidence::High, None)
            } else {
                reasons.push(format!(
                    "无损容器，近奈奎斯特 2k 内容仅 {:.1} dB(rel)，高频稀少或无内容：无法区分母带自然衰减与低通（K1/K2）",
                    top
                ));
                (
                    VerdictCode::Undetermined,
                    Confidence::Low,
                    Some(
                        "高频内容不足：需要同曲多来源对账（K8）或已知高格式母带对照，才能分辨自然衰减与低通".into(),
                    ),
                )
            }
        } else {
            reasons.push(format!(
                "容器/编码未被注册表识别（format={} codec={}），且无砖墙与增强线索：依据不足（K1–K7）",
                stream.format_name, stream.codec_name
            ));
            (
                VerdictCode::Undetermined,
                Confidence::Low,
                Some("编码器不在已知无损/有损注册表内，无法给出定性结论".into()),
            )
        }
        }
    };

    if k6_suspect {
        notes.push(format!(
            "K6 强度立体声线索：HF(≥14k) L/R 相关 {} ≥ {} 而中频 {} ≤ {}（可作为有损编码佐证，但单独不足以定性）",
            fmt(hf_corr.unwrap_or(f32::NAN), 3),
            th.hf_corr_min,
            fmt(mid_corr.unwrap_or(f32::NAN), 3),
            th.mid_corr_max
        ));
    }
    if m.windows_used < 20 {
        notes.push(format!(
            "仅 {} 个分析窗（文件过短或静音段落多），统计置信度下降",
            m.windows_used
        ));
    }

    let verdict = Verdict {
        code,
        code_str: code.code_str().to_string(),
        zh: code.zh().to_string(),
        zh_short: code.zh_short().to_string(),
        confidence,
        reasons,
        missing_evidence: missing,
        estimated_source_bitrate_kbps: est.map(|(k, _)| k),
        limits: "本结论是可复核线索，不能证明母带真实，也不能证明某平台一定做了 AI/增强处理；\
                 只说明在已实现的检测项（K1–K7）下，对该文件的观测数据与哪一类来源特征一致。"
            .to_string(),
    };
    Detection { detectors, verdict, notes }
}

fn is_brick(w: &WallInfo, hole_db: f32, th: &DecisionThresholds) -> bool {
    w.drop_db >= th.brick_drop_db
        && w.steep_db_per_khz >= th.brick_steep
        && (hole_db.is_finite() && hole_db <= th.brick_hole_db
            || w.above_median_rel_db <= th.brick_hole_db)
}

/// 供单测/夹具校准直接访问的阈值入口。
pub fn thresholds() -> DecisionThresholds {
    DecisionThresholds::default()
}

pub fn analyze_thresholds() -> Thresholds {
    Thresholds::default()
}
