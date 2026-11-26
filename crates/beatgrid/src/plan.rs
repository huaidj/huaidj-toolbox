//! “建议计划”（dry-run）：只输出 JSON 供人工审阅，**不代表任何写入动作**。
//!
//! 硬边界：本 crate 不生成/不覆盖 ANLZ，不改 `master.db`，不动媒体文件。此计划只是把
//! 只读对比的结论整理成“如果要处理，下一步建议是什么”，并由调用方决定是否去做。

use crate::compare::TrackComparison;
use serde::Serialize;

/// 计划文件 schema 名。
pub const PLAN_SCHEMA: &str = "mixtape.beatgrid.suggestion-plan.v1";

/// 没有可用拍格的曲目（= 需要生成/重做分析的候选）。
#[derive(Debug, Clone, Serialize)]
pub struct MissingAnalysis {
    pub uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub media_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_analysis_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_path_present: Option<bool>,
    /// `"no_analysis_path"`（库导出没有分析路径）/ `"analysis_file_missing"`（声称的分析文件不存在）/
    /// `"empty_beat_grid"`（分析文件在但没有拍点）/ `"no_anlz_dir"`（分析目录不存在）。
    pub reason: String,
    /// 库内拍点数（`empty_beat_grid` 时为 0）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_beat_count: Option<usize>,
}

/// 单曲建议。
#[derive(Debug, Clone, Serialize)]
pub struct Suggestion {
    pub uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_bpm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub computed_bpm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bpm_rel_error_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase_offset_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    /// `"none"` / `"review_in_rekordbox"` / `"manual_review"` / `"generate_analysis_candidate"`。
    pub action: String,
    pub reasons: Vec<String>,
}

/// 计划文件整体。
#[derive(Debug, Clone, Serialize)]
pub struct SuggestionPlan {
    pub schema: String,
    pub dry_run: bool,
    pub generated_by: String,
    pub generated_at_unix_ms: u128,
    /// 明确写死：本计划不会、也不能触发任何 rekordbox 文件写入。
    pub write_policy: String,
    pub tracks: Vec<Suggestion>,
    pub missing_analysis: Vec<MissingAnalysis>,
    pub notes: Vec<String>,
}

/// 由只读对比结果构造建议计划（纯函数，不做任何 I/O）。
pub fn build_suggestion_plan(
    comparisons: &[TrackComparison],
    missing: &[MissingAnalysis],
    generated_by: &str,
) -> SuggestionPlan {
    let mut tracks = Vec::with_capacity(comparisons.len() + missing.len());
    for row in comparisons {
        let (action, reasons) = suggest(row);
        tracks.push(Suggestion {
            uuid: row.uuid.clone(),
            title: row.title.clone(),
            media_path: row.media_path.clone(),
            library_bpm: row.library.as_ref().map(|l| l.bpm),
            computed_bpm: row.computed.as_ref().map(|c| c.bpm),
            bpm_rel_error_pct: row.compare.as_ref().map(|c| c.bpm_rel_error_pct),
            phase_offset_ms: row.compare.as_ref().map(|c| c.phase_offset_ms),
            verdict: row.compare.as_ref().map(|c| c.verdict.clone()),
            action,
            reasons,
        });
    }
    for m in missing {
        tracks.push(Suggestion {
            uuid: m.uuid.clone(),
            title: m.title.clone(),
            media_path: if m.media_path.is_empty() {
                None
            } else {
                Some(m.media_path.clone())
            },
            library_bpm: None,
            computed_bpm: None,
            bpm_rel_error_pct: None,
            phase_offset_ms: None,
            verdict: Some("no_library_grid".to_string()),
            action: "generate_analysis_candidate".to_string(),
            reasons: vec![format!("库内无可用拍格（{}）", m.reason)],
        });
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    SuggestionPlan {
        schema: PLAN_SCHEMA.to_string(),
        dry_run: true,
        generated_by: generated_by.to_string(),
        generated_at_unix_ms: now,
        write_policy: "dry-run：本文件只是建议清单；huaidj-beatgrid 不会写入 rekordbox 库、\
                       分析文件或媒体文件。任何实际写入都必须在另有审阅与备份流程的模块中完成。"
            .to_string(),
        tracks,
        missing_analysis: missing.to_vec(),
        notes: vec![
            "action=none：自算 BPM 与库内一致（±0.15%）且拍位对齐（±15ms），无需动作。".into(),
            "action=review_in_rekordbox：倍频关系（半个/两倍等）或拍位偏移 15–40ms，建议人工在 \
             rekordbox 里听感确认后再决定是否需要重分析。"
                .into(),
            "action=manual_review：偏差超出常规范围，先人工核对（可能是变速曲目/混音/非常规节奏）。"
                .into(),
            "action=generate_analysis_candidate：库里没有该曲目的可用拍格（分析文件缺失、或分析文件在但拍格为空），\
             是“生成 / 重做分析”的候选；生成分析属于 rekordbox 自身行为，本工具不越界。"
                .into(),
        ],
    }
}

fn suggest(row: &TrackComparison) -> (String, Vec<String>) {
    let mut reasons: Vec<String> = row.notes.clone();
    let Some(cmp) = row.compare.as_ref() else {
        return (
            "manual_review".to_string(),
            {
                let mut r = reasons;
                r.push("缺少库内拍格或自算失败，无法对比".to_string());
                r
            },
        );
    };
    match cmp.verdict.as_str() {
        "consistent" => ("none".to_string(), reasons),
        "octave_review" => {
            reasons.push(format!(
                "BPM 倍频关系：{}（库内 {:.2} / 自算 {:.2}）",
                cmp.octave_relation,
                row.library.as_ref().map(|l| l.bpm).unwrap_or(0.0),
                row.computed.as_ref().map(|c| c.bpm).unwrap_or(0.0)
            ));
            ("review_in_rekordbox".to_string(), reasons)
        }
        _ => {
            reasons.push("BPM 或拍位偏差超阈值".to_string());
            ("manual_review".to_string(), reasons)
        }
    }
}
