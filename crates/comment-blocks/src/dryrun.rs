//! 144 首真机 dry-run：manifest（收拢清单）+ 取证事实 → 逐首证据行 + Markdown 表。
//!
//! 输入（全部只读）：
//! - `import-manifest.json`（`huaidj.rekordbox-import-manifest.v1`，含每首的
//!   sha256 与扫描事实 `facts`）；
//! - `mixtape.authenticity-facts.v1` 汇总（`HuaiDJForensics analyze` 的输出）。
//!
//! 结合方式：优先 **sha256**（对账最硬），退化到规范化路径。
//! 表里每行 = 文件名 + 事实 + 生成文本 + MyTag 建议 + 是否拟写。

use crate::render::{
    contains_forbidden_terms, render_quality_block, FactItem, FactsReport, QualityRender,
};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// import-manifest.json
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ManifestDoc {
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub playlists: Vec<ManifestPlaylist>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ManifestPlaylist {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub target_dir: String,
    #[serde(default)]
    pub count: u64,
    #[serde(default)]
    pub items: Vec<ManifestItem>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ManifestItem {
    #[serde(default)]
    pub ordinal: u64,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub bytes: Option<u64>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub facts: Option<ManifestFacts>,
}

/// 收拢清单里每首的扫描事实（`facts` 字段；只取做备注需要的）。
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ManifestFacts {
    #[serde(default)]
    pub format_name: String,
    #[serde(default)]
    pub codec: String,
    #[serde(default)]
    pub sample_rate: Option<u32>,
    #[serde(default)]
    pub bits: Option<u32>,
    #[serde(default)]
    pub channels: Option<u32>,
    #[serde(default)]
    pub bit_rate: Option<u64>,
    #[serde(default)]
    pub duration_s: Option<f64>,
}

// ---------------------------------------------------------------------------
// 行
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct DryRunRow {
    pub playlist: String,
    pub ordinal: u64,
    pub file_name: String,
    pub target: String,
    pub sha256: Option<String>,
    pub bytes: Option<u64>,
    /// `facts_present=false` 表示这份取证事实没覆盖到该文件（诚实标注，不猜）。
    pub facts_present: bool,
    pub codec: String,
    pub sample_rate_hz: Option<u32>,
    pub declared_bits: Option<u32>,
    pub bit_rate_bps: Option<u64>,
    pub container_lossy: bool,
    pub verdict_code: String,
    pub verdict_zh_short: String,
    pub verdict_zh: String,
    pub confidence: String,
    pub estimated_source_bitrate_kbps: Option<u32>,
    pub body: String,
    pub block: String,
    pub mytags: Vec<String>,
    pub suggest_write: bool,
    pub reason: String,
    /// 渲染文本自检：命中禁词则记录（正常为空）。
    pub forbidden_hit: Option<String>,
}

pub fn file_name_of(path: &str) -> String {
    path.replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .to_string()
}

fn norm_path(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

/// 把 manifest 与取证事实对起来（sha256 优先，路径兜底）。
pub fn join_facts<'a>(facts: &'a FactsReport, item: &ManifestItem) -> Option<&'a FactItem> {
    if let Some(sha) = item.sha256.as_ref().map(|s| s.to_ascii_lowercase()) {
        if let Some(hit) = facts
            .inputs
            .iter()
            .find(|f| f.sha256.as_ref().map(|s| s.to_ascii_lowercase()) == Some(sha.clone()))
        {
            return Some(hit);
        }
    }
    let target = norm_path(&item.target);
    facts
        .inputs
        .iter()
        .find(|f| norm_path(&f.path) == target)
        .or_else(|| {
            // 兜底：只比文件名（同一批次内唯一性由 manifest 保证）
            let name = file_name_of(&item.target).to_ascii_lowercase();
            facts
                .inputs
                .iter()
                .filter(|f| file_name_of(&f.path).to_ascii_lowercase() == name)
                .collect::<Vec<_>>()
                .first()
                .copied()
        })
}

/// 生成逐首证据行（纯函数，顺序＝清单顺序）。
pub fn dryrun_rows(manifest: &ManifestDoc, facts: &FactsReport) -> Vec<DryRunRow> {
    let mut rows = Vec::new();
    for playlist in &manifest.playlists {
        for item in &playlist.items {
            let joined = join_facts(facts, item);
            let (render, codec, rate, bits, bitrate, lossy) = match joined {
                Some(fi) => {
                    let r: QualityRender = render_quality_block(fi);
                    (
                        r,
                        fi.stream.codec_name.clone(),
                        fi.stream.sample_rate_hz,
                        fi.stream.declared_bits,
                        fi.stream.bit_rate_bps,
                        fi.stream.container_lossy || fi.stream.codec_known_lossy,
                    )
                }
                None => {
                    // 无取证事实：不猜结论，只给空正文（诚实标注）。
                    let empty = QualityRender {
                        verdict_code: String::new(),
                        verdict_phrase: String::new(),
                        source_label: String::new(),
                        body: String::new(),
                        block: String::new(),
                        mytags: Vec::new(),
                        suggest_write: false,
                        reason: "无取证事实：不生成文本（先跑 HuaiDJForensics analyze）".into(),
                    };
                    let mf = item.facts.clone().unwrap_or_default();
                    (empty, mf.codec, mf.sample_rate, mf.bits, mf.bit_rate, false)
                }
            };
            let forbidden_hit = if render.body.is_empty() {
                None
            } else {
                contains_forbidden_terms(&render.body).map(|s| s.to_string())
            };
            rows.push(DryRunRow {
                playlist: playlist.name.clone(),
                ordinal: item.ordinal,
                file_name: file_name_of(&item.target),
                target: item.target.clone(),
                sha256: item.sha256.clone(),
                bytes: item.bytes,
                facts_present: joined.is_some(),
                codec,
                sample_rate_hz: rate,
                declared_bits: bits,
                bit_rate_bps: bitrate,
                container_lossy: lossy,
                verdict_code: render.verdict_code.clone(),
                verdict_zh_short: render.verdict_phrase.clone(),
                verdict_zh: joined.map(|f| f.verdict.zh.clone()).unwrap_or_default(),
                confidence: joined
                    .map(|f| f.verdict.confidence.clone())
                    .unwrap_or_default(),
                estimated_source_bitrate_kbps: joined
                    .and_then(|f| f.verdict.estimated_source_bitrate_kbps),
                body: render.body.clone(),
                block: render.block.clone(),
                mytags: render.mytags.clone(),
                suggest_write: render.suggest_write,
                reason: render.reason.clone(),
                forbidden_hit,
            });
        }
    }
    rows
}

/// `mp3 / 44100Hz / 320kbps / lossy` 之类的短事实串（表格列用）。
pub fn facts_cell(row: &DryRunRow) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !row.codec.is_empty() {
        parts.push(row.codec.clone());
    }
    if let Some(r) = row.sample_rate_hz {
        parts.push(format!("{:.1}kHz", r as f64 / 1000.0));
    }
    if let Some(b) = row.declared_bits {
        parts.push(format!("{b}bit"));
    }
    if row.container_lossy {
        if let Some(b) = row.bit_rate_bps {
            parts.push(format!("{}kbps", (b as f64 / 1000.0).round() as u64));
        }
        parts.push("有损容器".into());
    }
    parts.join(" / ")
}

/// 证据表 Markdown（含统计）。
pub fn rows_to_markdown(title: &str, meta: &[String], rows: &[DryRunRow]) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {title}\n\n"));
    for line in meta {
        out.push_str(&format!("- {line}\n"));
    }
    out.push('\n');

    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for r in rows {
        *counts
            .entry(if r.verdict_code.is_empty() {
                "(无事实)".to_string()
            } else {
                r.verdict_code.clone()
            })
            .or_default() += 1;
    }
    let suggest = rows.iter().filter(|r| r.suggest_write).count();
    let lossy = rows.iter().filter(|r| r.container_lossy).count();
    let missing = rows.iter().filter(|r| !r.facts_present).count();
    out.push_str(&format!(
        "## 统计\n\n- 行数：{}（其中事实缺失 {} 行）\n- 有损容器：{} 首\n- 拟写（建议）：{} 首\n- 结论分布：{}\n\n",
        rows.len(),
        missing,
        lossy,
        suggest,
        counts
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("、")
    ));

    out.push_str("## 逐首证据表（文件名 + 事实 + 生成文本）\n\n");
    out.push_str("| # | 文件 | 事实（格式/采样率/位深/码率） | 检测结论 | 生成备注正文 | MyTag 建议 | 拟写 |\n");
    out.push_str("|---|---|---|---|---|---|---|\n");
    for (i, r) in rows.iter().enumerate() {
        let conclusion = if r.verdict_code.is_empty() {
            "—".to_string()
        } else {
            format!(
                "{}（{}）{}",
                r.verdict_code,
                r.confidence,
                r.estimated_source_bitrate_kbps
                    .map(|b| format!(" 估计来源 {b}kbps"))
                    .unwrap_or_default()
            )
        };
        let cell = |s: &str| s.replace('|', "\\|");
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} |\n",
            i + 1,
            cell(&format!("{}#{} {}", r.playlist, r.ordinal, r.file_name)),
            cell(&facts_cell(r)),
            cell(conclusion.trim()),
            cell(if r.body.is_empty() { "—" } else { &r.body }),
            cell(&r.mytags.join("、")),
            if r.suggest_write { "是" } else { "否" },
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_by_sha256_and_preserves_manifest_order() {
        let manifest: ManifestDoc = serde_json::from_str(
            r#"{"schema":"huaidj.rekordbox-import-manifest.v1","playlists":[{"name":"P1","count":2,"items":[
                {"ordinal":0,"target":"D:/lib/a.mp3","sha256":"AA11"},
                {"ordinal":1,"target":"D:/lib/b.wav","sha256":"BB22"}]}]}"#,
        )
        .unwrap();
        let facts: FactsReport = serde_json::from_str(
            r#"{"schema":"mixtape.authenticity-facts.v1","inputs":[
                {"path":"D:\\lib\\b.wav","sha256":"bb22","stream":{"format_name":"wav","codec_name":"pcm_s16le"},
                 "verdict":{"code":"no_anomaly_detected","zh_short":"检测未见异常","confidence":"high"}},
                {"path":"D:\\lib\\a.mp3","sha256":"aa11","stream":{"format_name":"mp3","codec_name":"mp3","bit_rate_bps":320000,"container_lossy":true,"codec_known_lossy":true},
                 "verdict":{"code":"suspected_transcode","zh_short":"疑似由较低码率转码得到","confidence":"high"}}]}"#,
        )
        .unwrap();
        let rows = dryrun_rows(&manifest, &facts);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].file_name, "a.mp3");
        assert_eq!(rows[0].body, "来源 MP3 320kbps，疑似由较低码率转码得到");
        assert!(rows[0].suggest_write);
        assert_eq!(rows[1].body, "来源 WAV，检测未见异常");
        assert!(!rows[1].suggest_write);
        let md = rows_to_markdown("t", &["m".into()], &rows);
        assert!(md.contains("a.mp3"));
        assert!(md.contains("拟写"));
    }

    #[test]
    fn missing_facts_is_honest_not_guessed() {
        let manifest: ManifestDoc = serde_json::from_str(
            r#"{"playlists":[{"name":"P","items":[{"ordinal":3,"target":"D:/lib/x.wav","sha256":"ZZ"}]}]}"#,
        )
        .unwrap();
        let facts: FactsReport = Default::default();
        let rows = dryrun_rows(&manifest, &facts);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].facts_present);
        assert!(rows[0].body.is_empty());
        assert!(!rows[0].suggest_write);
    }
}
