//! 对比：库内（ANLZ）拍格 vs 自算拍格。
//!
//! 判定口径（全部是只读推算，不触碰任何 rekordbox 文件）：
//! - **BPM 差**：`自算 - 库内`（BPM）与相对误差（%）；
//! - **octave 关系**：库内/自算 的比值落在 1/2、2/3、3/4、4/3、3/2、2 附近时显式标出
//!   （BPM 倍频混淆是节拍估计最常见的失手方式，报告里必须可解释）；
//! - **拍位偏移**：库内首拍与"自算拍格上最近的一拍"之差，取模到 ±半拍内（毫秒 + 拍数）。
//!   常数速度下两套拍格只差一个相位，所以偏移远小于半拍即说明两套拍格对齐。

use crate::anlz::AnlzFile;
use crate::pcm::{decode_mono_limited, DecodedAudio};
use crate::tempo::{estimate_constant_tempo, TempoEstimate, TempoOptions};
use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;

/// 一套拍格的最小描述（常数速度）。
#[derive(Debug, Clone, Copy, Serialize)]
pub struct GridRef {
    pub bpm: f64,
    pub first_beat_ms: f64,
}

impl GridRef {
    pub fn beat_period_ms(&self) -> f64 {
        60_000.0 / self.bpm
    }
}

/// 单曲对比结果。
#[derive(Debug, Clone, Serialize)]
pub struct GridCompare {
    /// `自算 - 库内`（BPM）。
    pub bpm_delta: f64,
    /// 相对误差（%，以库内 BPM 为分母）。
    pub bpm_rel_error_pct: f64,
    pub beat_period_library_ms: f64,
    pub beat_period_computed_ms: f64,
    /// 比值关系：`"same"` / `"library_double"` / `"library_half"` / `"library_two_thirds"` /
    /// `"library_three_halves"` / `"library_four_thirds"` / `"library_three_quarters"` / `"irrational"`。
    pub octave_relation: String,
    /// 拍位偏移（毫秒，符号：正 = 库内首拍晚于最近的自算拍）。
    pub phase_offset_ms: f64,
    /// 同上，单位为拍。
    pub phase_offset_beats: f64,
    pub bpm_verdict: String,
    pub phase_verdict: String,
    /// 综合判定：`"consistent"` / `"octave_review"` / `"review"`。
    pub verdict: String,
}

/// BPM 判定阈值（相对误差 %）。
pub const BPM_MATCH_PCT: f64 = 0.15;
pub const BPM_CLOSE_PCT: f64 = 0.7;
/// 拍位判定阈值（毫秒，绝对值）。
pub const PHASE_ALIGNED_MS: f64 = 15.0;
pub const PHASE_NEAR_MS: f64 = 40.0;

/// 比较两套常数速度拍格。`computed` 为自算拍格（参考系），`library` 为 ANLZ 拍格。
pub fn compare_grids(library: &GridRef, computed: &GridRef) -> GridCompare {
    let bpm_delta = computed.bpm - library.bpm;
    let bpm_rel_error_pct = if library.bpm > 0.0 {
        bpm_delta / library.bpm * 100.0
    } else {
        f64::NAN
    };

    let period_ms = computed.beat_period_ms();
    // 拍位偏移：库内首拍相对最近的自算拍（取模到 ±半拍）。
    let mut offset = library.first_beat_ms - computed.first_beat_ms;
    if period_ms > 0.0 {
        offset = ((offset % period_ms) + period_ms * 1.5) % period_ms - period_ms * 0.5;
    }

    let octave_relation = octave_relation(library.bpm, computed.bpm).to_string();

    let bpm_verdict = if bpm_rel_error_pct.abs() <= BPM_MATCH_PCT {
        "bpm_match"
    } else if bpm_rel_error_pct.abs() <= BPM_CLOSE_PCT {
        "bpm_close"
    } else if octave_relation != "same" && octave_relation != "irrational" {
        "bpm_octave_relation"
    } else {
        "bpm_divergent"
    }
    .to_string();

    let phase_verdict = if offset.abs() <= PHASE_ALIGNED_MS {
        "phase_aligned"
    } else if offset.abs() <= PHASE_NEAR_MS {
        "phase_near"
    } else {
        "phase_offset"
    }
    .to_string();

    let verdict = if bpm_verdict == "bpm_match"
        && matches!(phase_verdict.as_str(), "phase_aligned" | "phase_near")
    {
        "consistent"
    } else if bpm_verdict == "bpm_octave_relation" {
        "octave_review"
    } else {
        "review"
    }
    .to_string();

    GridCompare {
        bpm_delta,
        bpm_rel_error_pct,
        beat_period_library_ms: 60_000.0 / library.bpm,
        beat_period_computed_ms: period_ms,
        octave_relation,
        phase_offset_ms: offset,
        phase_offset_beats: if period_ms > 0.0 { offset / period_ms } else { 0.0 },
        bpm_verdict,
        phase_verdict,
        verdict,
    }
}

/// 库内/自算 BPM 的倍率关系（容差 0.6%）。
pub fn octave_relation(library_bpm: f64, computed_bpm: f64) -> &'static str {
    if computed_bpm <= 0.0 || library_bpm <= 0.0 {
        return "irrational";
    }
    let r = library_bpm / computed_bpm;
    let near = |target: f64| (r - target).abs() / target <= 0.006;
    if near(1.0) {
        "same"
    } else if near(2.0) {
        "library_double"
    } else if near(0.5) {
        "library_half"
    } else if near(2.0 / 3.0) {
        "library_two_thirds"
    } else if near(3.0 / 2.0) {
        "library_three_halves"
    } else if near(4.0 / 3.0) {
        "library_four_thirds"
    } else if near(3.0 / 4.0) {
        "library_three_quarters"
    } else {
        "irrational"
    }
}

/// 库内拍格（来自 ANLZ 文件集合：优先 `.DAT` 的 PQTZ；`.EXT` 的 PQT2 只作为存在性记录）。
#[derive(Debug, Clone, Serialize)]
pub struct LibraryGridInfo {
    pub bpm: f64,
    pub bpm_min: f64,
    pub bpm_max: f64,
    pub first_beat_ms: f64,
    pub beat_count: usize,
    pub constant_tempo: bool,
    pub bpm_implied_from_times: Option<f64>,
    pub max_tempo_time_relative_error_pct: f64,
    pub source_file: String,
}

/// 自算拍格摘要（不含全部候选，报告里用 aggregate）。
#[derive(Debug, Clone, Serialize)]
pub struct ComputedGridInfo {
    pub bpm: f64,
    pub first_beat_ms: f64,
    pub confidence: f64,
    pub alignment_ratio: f64,
    pub phase_drift_ms: f64,
}

/// 每个曲目对比一行的完整证据。
#[derive(Debug, Clone, Serialize)]
pub struct TrackComparison {
    pub uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_path: Option<String>,
    pub media_present: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library: Option<LibraryGridInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub computed: Option<ComputedGridInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compare: Option<GridCompare>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decode: Option<DecodeStats>,
    /// 可选：stratum-dsp 的独立第三人称 BPM 估计（`--stratum`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stratum_bpm: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DecodeStats {
    pub duration_secs: f64,
    pub decoded_secs: f64,
    pub source_rate: u32,
    pub channels: usize,
}

/// 从 ANLZ 文件集合里取"库内拍格"：优先含 PQTZ 的 `.DAT` 文件。
pub fn library_grid_from_anlz(files: &[AnlzFile]) -> Option<(LibraryGridInfo, GridRef)> {
    let mut best: Option<(&AnlzFile, &crate::anlz::AnlzBeatGrid)> = None;
    for f in files {
        let Some(bg) = f.beat_grid.as_ref() else {
            continue;
        };
        if bg.beat_count == 0 {
            continue;
        }
        let is_dat = f.file_name.to_ascii_uppercase().ends_with(".DAT");
        match best {
            None => best = Some((f, bg)),
            Some((bf, _)) => {
                let best_is_dat = bf.file_name.to_ascii_uppercase().ends_with(".DAT");
                if is_dat && !best_is_dat {
                    best = Some((f, bg));
                }
            }
        }
    }
    let (file, bg) = best?;
    let info = LibraryGridInfo {
        bpm: bg.bpm_median,
        bpm_min: bg.bpm_min,
        bpm_max: bg.bpm_max,
        first_beat_ms: bg.first_beat_ms as f64,
        beat_count: bg.beat_count,
        constant_tempo: bg.constant_tempo,
        bpm_implied_from_times: bg.bpm_implied_from_times,
        max_tempo_time_relative_error_pct: bg.max_tempo_time_relative_error_pct,
        source_file: file.file_name.clone(),
    };
    let grid = GridRef {
        bpm: info.bpm,
        first_beat_ms: info.first_beat_ms,
    };
    Some((info, grid))
}

/// 只读对比流程：解码媒体 → 自算拍格 →（可选 stratum）→ 与 ANLZ 拍格比较。
pub fn compare_audio_with_anlz(
    media: &Path,
    anlz_files: &[AnlzFile],
    max_seconds: Option<f64>,
    opts: &TempoOptions,
    stratum_seconds: Option<f64>,
) -> Result<TrackComparison> {
    let audio = decode_mono_limited(media, max_seconds)
        .with_context(|| format!("解码 {}", media.display()))?;
    let compare = compare_decoded_with_anlz(&audio, anlz_files, opts)?;
    let mut out = compare;
    if let Some(secs) = stratum_seconds {
        out.stratum_bpm = stratum_bpm(&audio, secs);
    }
    Ok(out)
}

/// 已解码音频的对比流程（便于测试与复用）。
pub fn compare_decoded_with_anlz(
    audio: &DecodedAudio,
    anlz_files: &[AnlzFile],
    opts: &TempoOptions,
) -> Result<TrackComparison> {
    let (samples, rate) = audio.analysis_downsample();
    let env = crate::onset::onset_envelope(&samples, rate);
    let est: TempoEstimate = estimate_constant_tempo(&env, opts)?;

    let library = library_grid_from_anlz(anlz_files);
    let computed_info = ComputedGridInfo {
        bpm: est.bpm,
        first_beat_ms: est.first_beat_ms,
        confidence: est.confidence,
        alignment_ratio: est.alignment_ratio,
        phase_drift_ms: est.phase_drift_ms,
    };
    let computed_grid = GridRef {
        bpm: est.bpm,
        first_beat_ms: est.first_beat_ms,
    };
    let cmp = library.as_ref().map(|(_, lib_grid)| compare_grids(lib_grid, &computed_grid));

    let mut notes = Vec::new();
    if est.phase_drift_ms.abs() > 40.0 {
        notes.push(format!(
            "前后半段相位漂移 {:.1} ms：常数速度模型可能不成立（长曲变速/编辑点）",
            est.phase_drift_ms
        ));
    }
    if let Some((lib, _)) = library.as_ref() {
        if !lib.constant_tempo {
            notes.push(format!(
                "库内 PQTZ 拍点 tempo 不恒定（{:.2}..{:.2} BPM）",
                lib.bpm_min, lib.bpm_max
            ));
        }
        if lib.max_tempo_time_relative_error_pct > 0.5 {
            notes.push(format!(
                "库内 tempo 字段与拍距隐含 BPM 相差 {:.2}%（拍距不均匀）",
                lib.max_tempo_time_relative_error_pct
            ));
        }
    } else {
        notes.push("该曲目没有可用的 PQTZ 拍格（库内无 BPM 可对比）".to_string());
    }

    Ok(TrackComparison {
        uuid: String::new(),
        title: None,
        media_path: None,
        media_present: true,
        library: library.map(|(info, _)| info),
        computed: Some(computed_info),
        compare: cmp,
        decode: Some(DecodeStats {
            duration_secs: audio.duration_secs,
            decoded_secs: audio.duration_secs,
            source_rate: audio.sample_rate,
            channels: audio.channels,
        }),
        stratum_bpm: None,
        notes,
    })
}

/// 汇总统计：误差分布与判定分布。
#[derive(Debug, Clone, Serialize)]
pub struct Aggregates {
    pub compared_tracks: usize,
    pub bpm_within_0_1: usize,
    pub bpm_within_0_5: usize,
    pub bpm_within_1_0: usize,
    pub bpm_beyond_1_0: usize,
    pub octave_relation_counts: std::collections::BTreeMap<String, usize>,
    pub verdict_counts: std::collections::BTreeMap<String, usize>,
    pub phase_abs_offset_ms_p50: f64,
    pub phase_abs_offset_ms_p90: f64,
    pub phase_abs_offset_ms_max: f64,
    pub phase_aligned_count: usize,
    pub bpm_rel_error_pct_mean: f64,
    pub bpm_rel_error_pct_max_abs: f64,
}

/// 从逐曲对比结果汇总。
pub fn aggregate(rows: &[TrackComparison]) -> Aggregates {
    let mut compared = 0usize;
    let (mut w01, mut w05, mut w10, mut beyond) = (0, 0, 0, 0);
    let mut oct = std::collections::BTreeMap::new();
    let mut verdicts = std::collections::BTreeMap::new();
    let mut phase_abs: Vec<f64> = Vec::new();
    let mut aligned = 0usize;
    let mut rel_errs: Vec<f64> = Vec::new();

    for row in rows {
        let (Some(cmp), Some(_)) = (row.compare.as_ref(), row.computed.as_ref()) else {
            continue;
        };
        compared += 1;
        let abs = cmp.bpm_rel_error_pct.abs();
        rel_errs.push(cmp.bpm_rel_error_pct);
        if abs <= 0.1 {
            w01 += 1;
        }
        if abs <= 0.5 {
            w05 += 1;
        }
        if abs <= 1.0 {
            w10 += 1;
        } else {
            beyond += 1;
        }
        *oct.entry(cmp.octave_relation.clone()).or_insert(0) += 1;
        *verdicts.entry(cmp.verdict.clone()).or_insert(0) += 1;
        phase_abs.push(cmp.phase_offset_ms.abs());
        if cmp.phase_verdict == "phase_aligned" {
            aligned += 1;
        }
    }

    phase_abs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pct = |p: f64| -> f64 {
        if phase_abs.is_empty() {
            return 0.0;
        }
        let idx = ((phase_abs.len() - 1) as f64 * p).round() as usize;
        phase_abs[idx]
    };
    let mean_rel = if rel_errs.is_empty() {
        0.0
    } else {
        rel_errs.iter().sum::<f64>() / rel_errs.len() as f64
    };
    let max_abs_rel = rel_errs.iter().fold(0.0f64, |m, v| m.max(v.abs()));

    Aggregates {
        compared_tracks: compared,
        bpm_within_0_1: w01,
        bpm_within_0_5: w05,
        bpm_within_1_0: w10,
        bpm_beyond_1_0: beyond,
        octave_relation_counts: oct,
        verdict_counts: verdicts,
        phase_abs_offset_ms_p50: pct(0.5),
        phase_abs_offset_ms_p90: pct(0.9),
        phase_abs_offset_ms_max: phase_abs.last().copied().unwrap_or(0.0),
        phase_aligned_count: aligned,
        bpm_rel_error_pct_mean: mean_rel,
        bpm_rel_error_pct_max_abs: max_abs_rel,
    }
}

/// 可选交叉核对：stratum-dsp（vendored，ML 特性关闭）在限长音频上的 BPM。
/// 这不是主估计器，只用于报告里"第三人称"对照；失败时返回 None（不致命）。
pub fn stratum_bpm(audio: &DecodedAudio, max_seconds: f64) -> Option<f64> {
    let n = ((max_seconds * audio.sample_rate as f64) as usize).min(audio.samples.len());
    if n < audio.sample_rate as usize * 5 {
        return None;
    }
    let slice = &audio.samples[..n];
    let cfg = stratum_dsp::AnalysisConfig::default();
    match stratum_dsp::analyze_audio(slice, audio.sample_rate, cfg) {
        Ok(res) => {
            if res.bpm.is_finite() && res.bpm > 0.0 {
                Some(res.bpm as f64)
            } else {
                None
            }
        }
        Err(_) => None,
    }
}
