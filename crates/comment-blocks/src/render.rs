//! 结论 → 短中文渲染（音质块 / 分类块 / MyTag 名），全部纯函数。
//!
//! 输入契约：
//! - 音质：`mixtape.authenticity-facts.v1`（Q21 §4；字段与
//!   `crates/quality-forensics/src/facts.rs` 对齐，按名字反序列化，不做耦合依赖）；
//! - 分类：`mixtape.genre-verdict.v1`（三源裁决结果；规则见
//!   `findings/Q8-classification-official-taxonomy.md` §4）。
//!
//! 文案硬规则：短、非术语。`PCM/RMS/dBFS/LUFS/SHA/JSON` 等一律不上屏
//! （[`contains_forbidden_terms`] 用于自检与真机表格校验）。

use crate::markers::{MarkerSpec, MARKER_HUAIDJ_QUALITY, MARKER_MIXTAPE};
use serde::{Deserialize, Serialize};

/// 上屏禁词（只查小写子串）。术语不上屏是用户 2026-10-14 夜指令。
pub const FORBIDDEN_TERMS: &[&str] = &[
    "pcm",
    "rms",
    "dbfs",
    "lufs",
    "sha",
    "json",
    "fft",
    "nyquist",
    "奈奎斯特",
    "ffprobe",
    "ffmpeg",
    "频谱",
    "自相关",
    "codec",
];

/// 渲染文本里是否出现禁词（返回命中的第一个）。
pub fn contains_forbidden_terms(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    FORBIDDEN_TERMS.iter().copied().find(|t| lower.contains(t))
}

// ---------------------------------------------------------------------------
// mixtape.authenticity-facts.v1 输入子集
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct StreamFacts {
    #[serde(default)]
    pub format_name: String,
    #[serde(default)]
    pub codec_name: String,
    #[serde(default)]
    pub sample_rate_hz: Option<u32>,
    #[serde(default)]
    pub declared_bits: Option<u32>,
    #[serde(default)]
    pub channels: Option<u32>,
    #[serde(default)]
    pub bit_rate_bps: Option<u64>,
    #[serde(default)]
    pub container_lossy: bool,
    #[serde(default)]
    pub codec_known_lossy: bool,
    #[serde(default)]
    pub codec_known_lossless: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct VerdictFacts {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub code_str: String,
    #[serde(default)]
    pub zh: String,
    #[serde(default)]
    pub zh_short: String,
    #[serde(default)]
    pub confidence: String,
    #[serde(default)]
    pub reasons: Vec<String>,
    #[serde(default)]
    pub missing_evidence: Option<String>,
    #[serde(default)]
    pub estimated_source_bitrate_kbps: Option<u32>,
}

/// 单文件事实（`FactReport` 的子集；其余字段 Serde 自动忽略）。
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct FactItem {
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub file_bytes: Option<u64>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub stream: StreamFacts,
    #[serde(default)]
    pub verdict: VerdictFacts,
}

/// 汇总事实（`AnalyzeReport`：`{schema, inputs:[...]}`）。
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct FactsReport {
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub generated_unix: Option<u64>,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub tool_version: Option<String>,
    #[serde(default)]
    pub inputs: Vec<FactItem>,
}

// ---------------------------------------------------------------------------
// 音质块
// ---------------------------------------------------------------------------

/// 六个结论码 → 备注用中文短句（Q21 §4 固定文案 + E6 裁决的 lossy_source 中性句）。
pub fn canonical_verdict_phrase(code: &str) -> Option<&'static str> {
    match code {
        "no_anomaly_detected" => Some("检测未见异常"),
        // E6：有损且带宽与档位相符写中性句；下游渲染为「来源 MP3 320kbps，未见异常」。
        "lossy_source" => Some("未见异常"),
        "suspected_transcode" => Some("疑似由较低码率转码得到"),
        "suspected_upsample" => Some("疑似升采样，非原生高解析"),
        "suspected_enhancement" => Some("疑似经过增强处理"),
        "undetermined" => Some("还需要你听一下"),
        _ => None,
    }
}

/// 结论短句：优先用事实里的 `zh_short`（保持与 Q21 输出契约逐字一致），
/// 缺失时退回固定映射；未知码退回「还需要你听一下」。
pub fn verdict_phrase_zh(code: &str, zh_short: &str) -> String {
    let s = zh_short.trim();
    if !s.is_empty() {
        return s.to_string();
    }
    canonical_verdict_phrase(code)
        .unwrap_or("还需要你听一下")
        .to_string()
}

fn codec_display(stream: &StreamFacts) -> String {
    let codec = stream.codec_name.to_ascii_lowercase();
    let format = stream.format_name.to_ascii_lowercase();
    let lossy = stream.container_lossy || stream.codec_known_lossy;
    let label: &str = match codec.as_str() {
        "mp3" => "MP3",
        "aac" | "aac_latm" => "AAC",
        "opus" => "Opus",
        "vorbis" => "Ogg",
        "wmav1" | "wmav2" | "wmapro" => "WMA",
        "flac" => "FLAC",
        "alac" => "ALAC",
        "ape" => "APE",
        _ if codec.starts_with("pcm_") => match format.as_str() {
            "aiff" | "aif" | "aifc" => "AIFF",
            _ => "WAV",
        },
        _ if format == "mp3" => "MP3",
        _ if format == "flac" => "FLAC",
        _ if lossy => "有损格式",
        _ => "",
    };
    label.to_string()
}

/// 「来源 …」标签：有损容器才带码率（kbps 是 DJ 语言，不算术语）；
/// 无损容器不带 PCM 码率（那是无意义数字）。
pub fn source_label(stream: &StreamFacts) -> String {
    let lossy = stream.container_lossy || stream.codec_known_lossy;
    let base = codec_display(stream);
    let bitrate = if lossy {
        stream
            .bit_rate_bps
            .filter(|b| *b >= 32_000)
            .map(|b| format!(" {}kbps", (b as f64 / 1000.0).round() as u64))
            .unwrap_or_default()
    } else {
        String::new()
    };
    format!("{base}{bitrate}")
}

/// 音质块渲染结果。
#[derive(Clone, Debug, Serialize)]
pub struct QualityRender {
    pub verdict_code: String,
    pub verdict_phrase: String,
    /// 「来源 MP3 320kbps」；未知格式时为空。
    pub source_label: String,
    /// 块内正文（不含标记）。
    pub body: String,
    /// 完整块（含 `[HUAIDJ_QUALITY]` 标记）。
    pub block: String,
    pub mytags: Vec<String>,
    /// 是否建议写入（人工接受后才写；本 crate 从不写库）。
    pub suggest_write: bool,
    pub reason: String,
}

/// 从扫描/取证事实生成音质块（纯函数）。
pub fn render_quality_block(item: &FactItem) -> QualityRender {
    let code = item.verdict.code.trim().to_string();
    let phrase = verdict_phrase_zh(&code, &item.verdict.zh_short);
    let label = source_label(&item.stream);
    let body = if label.is_empty() {
        phrase.clone()
    } else {
        format!("来源 {label}，{phrase}")
    };
    let block = format!(
        "{}{}{}",
        MARKER_HUAIDJ_QUALITY.open, body, MARKER_HUAIDJ_QUALITY.close
    );
    let lossy = item.stream.container_lossy || item.stream.codec_known_lossy;
    let (suggest_write, reason) = if lossy {
        (
            true,
            "源本身是有损格式：按计划 §7.2 把检测结论写进备注（建议，需用户接受）".to_string(),
        )
    } else if canonical_verdict_phrase(&code).is_some_and(|p| p != "检测未见异常") {
        (
            true,
            "无损容器但检测到线索：建议写进备注提醒（建议，需用户接受）".to_string(),
        )
    } else if code == "no_anomaly_detected" {
        (
            false,
            "无损容器且检测未见异常：默认不写，避免备注噪音".to_string(),
        )
    } else {
        (false, format!("未见异常类结论（{code}）：默认不写"))
    };
    let mytags = mytag_names(
        MyTagKind::Quality,
        &MyTagPayload {
            verdict_code: Some(code.clone()),
            ..Default::default()
        },
    );
    QualityRender {
        verdict_code: code,
        verdict_phrase: phrase,
        source_label: label,
        body,
        block,
        mytags,
        suggest_write,
        reason,
    }
}

// ---------------------------------------------------------------------------
// 分类块（Discogs-400 官方类名 + 依据）
// ---------------------------------------------------------------------------

/// `mixtape.genre-verdict.v1`：三源裁决结果（Q8 §4）。
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct GenreVerdict {
    #[serde(default)]
    pub schema: Option<String>,
    /// `confirmed` | `limited` | `conflict` | `unknown`
    pub verdict: String,
    #[serde(default)]
    pub class_name: Option<String>,
    #[serde(default)]
    pub family: Option<String>,
    /// 依据 token：`model` / `online` / `library` / `user_choice`（可组合）。
    #[serde(default)]
    pub basis: Vec<String>,
    #[serde(default)]
    pub confidence: Option<String>,
    /// 库里现有的 Genre（只读引用，不当作真值；人工值优先）。
    #[serde(default)]
    pub library_existing: Option<String>,
    #[serde(default)]
    pub library_mytags: Vec<String>,
    #[serde(default)]
    pub conflict: Option<ConflictCard>,
    #[serde(default)]
    pub resolved_by_human: bool,
    /// 是否在块/MyTag 里带上族系（Discogs 族系名可另立标签）。
    #[serde(default)]
    pub include_family: bool,
}

/// 冲突卡片（A/B 不一致时必须停，两条候选都要留证据）。
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ConflictCard {
    #[serde(default)]
    pub model_class: Option<String>,
    #[serde(default)]
    pub online_class: Option<String>,
    #[serde(default)]
    pub online_source: Option<String>,
}

/// 分类块渲染结果。
#[derive(Clone, Debug, Serialize)]
pub struct GenreRender {
    pub verdict: String,
    pub class_name: Option<String>,
    pub basis: Vec<String>,
    /// 人工可读依据（模型+权威站点一致 / 仅模型依据（单源）…）。
    pub basis_text: String,
    /// 结论块；冲突未决或依据不足时为 `None`（**不生成结论块**）。
    pub block: Option<String>,
    pub mytags: Vec<String>,
    pub notes: Vec<String>,
    /// 拒绝原因（`conflict_requires_user_choice` / `unknown_no_conclusion` …）。
    pub refusal: Option<String>,
}

fn token_zh(token: &str) -> &'static str {
    match token.to_ascii_lowercase().as_str() {
        "model" => "模型",
        "online" => "权威站点",
        "library" => "库内",
        "user_choice" => "人工选择",
        _ => "其它依据",
    }
}

fn normalize_basis(basis: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for token in basis {
        let t = token.trim().to_ascii_lowercase();
        if t.is_empty() {
            continue;
        }
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

fn basis_text_of(basis: &[String]) -> String {
    let has = |t: &str| basis.iter().any(|b| b == t);
    if has("model") && has("online") {
        return "模型+权威站点一致".to_string();
    }
    if has("user_choice") {
        return "人工选择".to_string();
    }
    if basis.len() == 1 {
        return match basis[0].as_str() {
            "model" => "仅模型依据（单源）".to_string(),
            "online" => "仅权威站点依据（单源）".to_string(),
            "library" => "库内既有".to_string(),
            _ => format!("仅{}依据（单源）", token_zh(&basis[0])),
        };
    }
    basis
        .iter()
        .map(|t| token_zh(t))
        .collect::<Vec<_>>()
        .join("+")
}

/// 从三源裁决结果生成分类块（纯函数）。
///
/// - `confirmed`：A 与 B 一致 → 生成块（官方类名 + `source=model+online`）；
/// - `limited`：单源 → 生成块但备注“只作建议”；
/// - `conflict`：未决 → **`block = None`**（绝不自动写）；人工解决后 `resolved_by_human=true` 才生成块；
/// - `unknown`：不猜、不写。
pub fn render_genre_block(v: &GenreVerdict) -> GenreRender {
    let verdict = v.verdict.trim().to_ascii_lowercase();
    let mut notes: Vec<String> = Vec::new();
    let basis = normalize_basis(&v.basis);
    let basis_text = basis_text_of(&basis);
    let class_name = v
        .class_name
        .as_ref()
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty());

    notes.push("模型/检测只提建议；人工值优先，接受后才产生写入计划；本函数不写库。".to_string());
    if let Some(existing) = v.library_existing.as_ref().filter(|e| !e.trim().is_empty()) {
        match class_name.as_deref() {
            Some(new) if new != existing.trim() => {
                notes.push(format!("库里现有：{}，本次检测：{}", existing.trim(), new));
            }
            Some(_) => notes.push(format!("库里现有：{}（与本次一致）", existing.trim())),
            None => {}
        }
    }
    if !v.library_mytags.is_empty() {
        notes.push(format!("库内既有标签：{}", v.library_mytags.join("、")));
    }

    let mut refusal: Option<String> = None;
    let mut block: Option<String> = None;
    let mut mytags: Vec<String> = Vec::new();

    let emit = |class_name: &str, basis: &[String]| -> String {
        let mut text = format!(
            "{}{}style={}; source={}",
            MARKER_MIXTAPE.open,
            "",
            class_name,
            basis.join("+")
        );
        if v.include_family {
            if let Some(family) = v.family.as_ref().filter(|f| !f.trim().is_empty()) {
                text.push_str(&format!("; family={}", family.trim()));
            }
        }
        text.push_str(MARKER_MIXTAPE.close);
        text
    };

    match verdict.as_str() {
        "confirmed" | "limited" => match class_name.as_deref() {
            Some(name) => {
                if basis.is_empty() {
                    refusal = Some("missing_basis".to_string());
                    notes.push("依据为空：每个结论必须带可复核依据，拒绝生成结论块。".to_string());
                } else {
                    block = Some(emit(name, &basis));
                    if verdict == "limited" {
                        notes.push("单源结论：只作建议，需用户逐字段接受后才写。".to_string());
                    }
                    mytags = mytag_names(
                        MyTagKind::Genre,
                        &MyTagPayload {
                            class_name: Some(name.to_string()),
                            family: v.family.clone(),
                            include_family: v.include_family,
                            ..Default::default()
                        },
                    );
                }
            }
            None => {
                refusal = Some("missing_class_name".to_string());
                notes.push("没有官方类名：不生成结论块。".to_string());
            }
        },
        "conflict" => {
            if v.resolved_by_human && class_name.is_some() {
                let mut resolved_basis = basis.clone();
                if !resolved_basis.iter().any(|b| b == "user_choice") {
                    resolved_basis.push("user_choice".to_string());
                }
                let name = class_name.clone().unwrap();
                block = Some(emit(&name, &resolved_basis));
                mytags = mytag_names(
                    MyTagKind::Genre,
                    &MyTagPayload {
                        class_name: Some(name),
                        family: v.family.clone(),
                        include_family: v.include_family,
                        ..Default::default()
                    },
                );
                notes.push("冲突已由人工选择解决；写入仍需逐字段确认。".to_string());
            } else {
                refusal = Some("conflict_requires_user_choice".to_string());
                if let Some(card) = v.conflict.as_ref() {
                    notes.push(format!(
                        "冲突未决：模型={} ｜ 权威站点{}={}（绝不自动写，等用户点选）",
                        card.model_class.as_deref().unwrap_or("未给出"),
                        card.online_source
                            .as_deref()
                            .map(|s| format!("（{s}）"))
                            .unwrap_or_default(),
                        card.online_class.as_deref().unwrap_or("未给出")
                    ));
                } else {
                    notes.push("冲突未决且未提供冲突卡片：拒绝生成结论块。".to_string());
                }
            }
        }
        "unknown" => {
            refusal = Some("unknown_no_conclusion".to_string());
            notes.push("依据不足：不猜、不写（Q8 §4 规则 4）。".to_string());
        }
        other => {
            refusal = Some("unknown_verdict".to_string());
            notes.push(format!("未知裁决状态「{}」：拒绝生成结论块。", other));
        }
    }

    GenreRender {
        verdict,
        class_name,
        basis,
        basis_text,
        block,
        mytags,
        notes,
        refusal,
    }
}

// ---------------------------------------------------------------------------
// MyTag 名（只生成建议，不写库）
// ---------------------------------------------------------------------------

/// MyTag 建议类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MyTagKind {
    /// 音质结论标签（`音质：…`）。
    Quality,
    /// 分类标签（Discogs-400 官方类名；族系名可另立一标签）。
    Genre,
}

/// MyTag 生成输入（两种 kind 共用；用不到的字段留空）。
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct MyTagPayload {
    #[serde(default)]
    pub verdict_code: Option<String>,
    #[serde(default)]
    pub class_name: Option<String>,
    #[serde(default)]
    pub family: Option<String>,
    #[serde(default)]
    pub include_family: bool,
}

/// 音质结论 → 短标签名（`音质：疑似转码` …）。
pub fn quality_mytag_label(code: &str) -> &'static str {
    match code {
        "no_anomaly_detected" => "未见异常",
        // E6：有损且带宽与档位相符是中性结论，不是「待听」。
        "lossy_source" => "未见异常",
        "suspected_transcode" => "疑似转码",
        "suspected_upsample" => "疑似升采样",
        "suspected_enhancement" => "疑似增强",
        "undetermined" => "待听",
        _ => "待听",
    }
}

/// 生成 MyTag 名（**只生成建议，不写库**；写库走既有 writer 安全边界 +
/// `djmdMyTag` / `djmdSongMyTag`，且需用户接受）。
pub fn mytag_names(kind: MyTagKind, payload: &MyTagPayload) -> Vec<String> {
    match kind {
        MyTagKind::Quality => {
            let label = quality_mytag_label(payload.verdict_code.as_deref().unwrap_or(""));
            vec![format!("音质：{label}")]
        }
        MyTagKind::Genre => {
            let mut out: Vec<String> = Vec::new();
            if let Some(name) = payload
                .class_name
                .as_ref()
                .map(|c| c.trim())
                .filter(|c| !c.is_empty())
            {
                out.push(name.to_string());
            }
            if payload.include_family {
                if let Some(family) = payload
                    .family
                    .as_ref()
                    .map(|f| f.trim())
                    .filter(|f| !f.is_empty())
                {
                    let tag = format!("族系：{family}");
                    if !out.contains(&tag) {
                        out.push(tag);
                    }
                }
            }
            out
        }
    }
}

/// 判定某块文本属于哪个已知标记（供 `merge` 从纯文本块出发）。
pub fn spec_of_block_text(text: &str) -> Option<&'static MarkerSpec> {
    crate::markers::marker_for_open_text(text).map(|(spec, _)| spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mp3_item(code: &str, zh_short: &str) -> FactItem {
        FactItem {
            schema: "mixtape.authenticity-facts.v1".into(),
            path: "D:/DJLibrary/_坏DJ导入/Downtempo-97/002 x.mp3".into(),
            stream: StreamFacts {
                format_name: "mp3".into(),
                codec_name: "mp3".into(),
                sample_rate_hz: Some(44100),
                bit_rate_bps: Some(320_000),
                container_lossy: true,
                codec_known_lossy: true,
                ..Default::default()
            },
            verdict: VerdictFacts {
                code: code.into(),
                zh_short: zh_short.into(),
                confidence: "high".into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn lossy_mp3_transcode_renders_short_chinese() {
        let r = render_quality_block(&mp3_item("suspected_transcode", "疑似由较低码率转码得到"));
        assert_eq!(r.body, "来源 MP3 320kbps，疑似由较低码率转码得到");
        assert_eq!(
            r.block,
            "[HUAIDJ_QUALITY]来源 MP3 320kbps，疑似由较低码率转码得到[/HUAIDJ_QUALITY]"
        );
        assert!(r.suggest_write);
        assert_eq!(r.mytags, vec!["音质：疑似转码"]);
    }

    #[test]
    fn lossy_no_anomaly_matches_plan_example() {
        let r = render_quality_block(&mp3_item("no_anomaly_detected", "检测未见异常"));
        assert_eq!(r.body, "来源 MP3 320kbps，检测未见异常");
        assert!(
            r.suggest_write,
            "有损来源即使未见异常也要写（计划 §7.2 触发条件）"
        );
    }

    #[test]
    fn lossless_no_anomaly_is_not_suggested_and_has_no_bitrate() {
        let mut item = mp3_item("no_anomaly_detected", "检测未见异常");
        item.stream = StreamFacts {
            format_name: "wav".into(),
            codec_name: "pcm_s24le".into(),
            sample_rate_hz: Some(48000),
            declared_bits: Some(24),
            bit_rate_bps: Some(2_304_000),
            codec_known_lossless: true,
            ..Default::default()
        };
        let r = render_quality_block(&item);
        assert_eq!(r.body, "来源 WAV，检测未见异常");
        assert!(!r.suggest_write);
        assert!(!r.body.contains("2304"));
    }

    #[test]
    fn all_six_verdicts_have_exact_phrases() {
        let cases = [
            ("no_anomaly_detected", "检测未见异常"),
            ("lossy_source", "未见异常"),
            ("suspected_transcode", "疑似由较低码率转码得到"),
            ("suspected_upsample", "疑似升采样，非原生高解析"),
            ("suspected_enhancement", "疑似经过增强处理"),
            ("undetermined", "还需要你听一下"),
        ];
        for (code, phrase) in cases {
            assert_eq!(canonical_verdict_phrase(code), Some(phrase));
            // 空 zh_short 时退回固定映射
            let r = render_quality_block(&mp3_item(code, ""));
            assert_eq!(r.verdict_phrase, phrase);
            for tag in &r.mytags {
                assert!(tag.starts_with("音质："), "{tag}");
            }
        }
    }

    #[test]
    fn lossy_source_renders_the_neutral_e6_sentence() {
        // E6 裁决：有损源且带宽与档位相符 → 「来源 MP3 320kbps，未见异常」，
        // 不得再出现「来源为有损格式」这类重复句。
        let r = render_quality_block(&mp3_item("lossy_source", "未见异常"));
        assert_eq!(r.body, "来源 MP3 320kbps，未见异常");
        assert_eq!(
            r.block,
            "[HUAIDJ_QUALITY]来源 MP3 320kbps，未见异常[/HUAIDJ_QUALITY]"
        );
        assert!(!r.body.contains("来源为有损格式"));
        assert!(
            r.suggest_write,
            "有损来源即使未见异常也要写（计划 §7.2 触发条件）"
        );
        assert_eq!(r.mytags, vec!["音质：未见异常"]);
        // 事实文档缺少 zh_short 时，固定映射仍给出同一句话。
        let r = render_quality_block(&mp3_item("lossy_source", ""));
        assert_eq!(r.body, "来源 MP3 320kbps，未见异常");
    }

    #[test]
    fn rendered_text_never_contains_forbidden_terms() {
        for code in [
            "no_anomaly_detected",
            "lossy_source",
            "suspected_transcode",
            "suspected_upsample",
            "suspected_enhancement",
            "undetermined",
        ] {
            let r = render_quality_block(&mp3_item(code, ""));
            assert_eq!(contains_forbidden_terms(&r.body), None, "{code}");
        }
    }

    #[test]
    fn undetermined_verdict_is_suggested_for_lossless_with_note() {
        let mut item = mp3_item("undetermined", "");
        item.stream.container_lossy = false;
        let r = render_quality_block(&item);
        assert_eq!(r.body, "来源 MP3 320kbps，还需要你听一下");
        // 容器标记为无损时不带码率
        item.stream.codec_known_lossy = false;
        item.stream.codec_name = "pcm_s16le".into();
        item.stream.format_name = "wav".into();
        item.stream.bit_rate_bps = Some(1_411_200);
        let r = render_quality_block(&item);
        assert_eq!(r.body, "来源 WAV，还需要你听一下");
        assert!(r.suggest_write);
    }

    fn verdict_confirmed() -> GenreVerdict {
        GenreVerdict {
            schema: Some("mixtape.genre-verdict.v1".into()),
            verdict: "confirmed".into(),
            class_name: Some("Electronic---Techno".into()),
            family: Some("Electronic".into()),
            basis: vec!["model".into(), "online".into()],
            ..Default::default()
        }
    }

    #[test]
    fn confirmed_genre_block_is_style_classifier_compatible() {
        let r = render_genre_block(&verdict_confirmed());
        assert_eq!(
            r.block.as_deref(),
            Some("[MIXTAPE]style=Electronic---Techno; source=model+online[/MIXTAPE]")
        );
        assert_eq!(r.basis_text, "模型+权威站点一致");
        assert_eq!(r.mytags, vec!["Electronic---Techno"]);
        // style-classifier 的 parse_comment_block 能读回 style=
        let parsed = crate::parse::parse_existing(r.block.as_deref().unwrap());
        assert_eq!(
            parsed.blocks[0].pairs.get("style").map(String::as_str),
            Some("Electronic---Techno")
        );
    }

    #[test]
    fn limited_single_source_is_marked_and_still_renders() {
        let mut v = verdict_confirmed();
        v.verdict = "limited".into();
        v.basis = vec!["online".into()];
        let r = render_genre_block(&v);
        assert!(r.block.is_some());
        assert_eq!(r.basis_text, "仅权威站点依据（单源）");
        assert!(r.notes.iter().any(|n| n.contains("只作建议")));
    }

    #[test]
    fn unresolved_conflict_emits_no_block() {
        let mut v = verdict_confirmed();
        v.verdict = "conflict".into();
        v.class_name = None;
        v.conflict = Some(ConflictCard {
            model_class: Some("Electronic---Breakbeat".into()),
            online_class: Some("Electronic---Techno".into()),
            online_source: Some("bandcamp".into()),
        });
        let r = render_genre_block(&v);
        assert!(r.block.is_none());
        assert_eq!(r.refusal.as_deref(), Some("conflict_requires_user_choice"));
        assert!(r.notes.iter().any(|n| n.contains("冲突未决")));
    }

    #[test]
    fn human_resolved_conflict_renders_with_user_choice_basis() {
        let mut v = verdict_confirmed();
        v.verdict = "conflict".into();
        v.class_name = Some("Electronic---Techno".into());
        v.basis = vec!["model".into()];
        v.resolved_by_human = true;
        let r = render_genre_block(&v);
        assert_eq!(
            r.block.as_deref(),
            Some("[MIXTAPE]style=Electronic---Techno; source=model+user_choice[/MIXTAPE]")
        );
    }

    #[test]
    fn unknown_verdict_and_library_conflict_notes() {
        let mut v = verdict_confirmed();
        v.verdict = "unknown".into();
        v.class_name = None;
        let r = render_genre_block(&v);
        assert!(r.block.is_none());
        assert_eq!(r.refusal.as_deref(), Some("unknown_no_conclusion"));

        let mut v2 = verdict_confirmed();
        v2.library_existing = Some("House".into());
        v2.library_mytags = vec!["老派".into()];
        let r2 = render_genre_block(&v2);
        assert!(r2
            .notes
            .iter()
            .any(|n| n.contains("库里现有：House，本次检测：Electronic---Techno")));
        assert!(r2.notes.iter().any(|n| n.contains("库内既有标签：老派")));
    }

    #[test]
    fn missing_basis_is_refused() {
        let mut v = verdict_confirmed();
        v.basis = vec![];
        let r = render_genre_block(&v);
        assert!(r.block.is_none());
        assert_eq!(r.refusal.as_deref(), Some("missing_basis"));
    }

    #[test]
    fn genre_family_tag_is_optional() {
        let mut v = verdict_confirmed();
        v.include_family = true;
        let r = render_genre_block(&v);
        assert_eq!(r.mytags, vec!["Electronic---Techno", "族系：Electronic"]);
        assert!(r.block.unwrap().contains("; family=Electronic[/MIXTAPE]"));
    }

    #[test]
    fn mytag_names_quality_mapping() {
        let p = |code: &str| MyTagPayload {
            verdict_code: Some(code.into()),
            ..Default::default()
        };
        assert_eq!(
            mytag_names(MyTagKind::Quality, &p("no_anomaly_detected")),
            vec!["音质：未见异常"]
        );
        assert_eq!(
            mytag_names(MyTagKind::Quality, &p("lossy_source")),
            vec!["音质：未见异常"]
        );
        assert_eq!(
            mytag_names(MyTagKind::Quality, &p("suspected_upsample")),
            vec!["音质：疑似升采样"]
        );
        assert_eq!(
            mytag_names(MyTagKind::Quality, &p("suspected_enhancement")),
            vec!["音质：疑似增强"]
        );
        assert_eq!(
            mytag_names(MyTagKind::Quality, &p("undetermined")),
            vec!["音质：待听"]
        );
    }
}
