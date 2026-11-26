//! `parse_existing`：把现有的 rekordbox 备注拆成「用户原文 + 历史机器块」。
//!
//! 规则（计划 §7.2 / Q8 §4「写入落点」）：
//! - 只识别 [`crate::markers::KNOWN_MARKERS`] 里的成对标记；
//! - **未识别文本一律当用户原文**（含 `[USERNOTE]` 这类括号文本、`163 key(Don't modify):…`、
//!   `※` 前缀、旧“风格｜音色｜增益”行）——保留，不删；
//! - **未闭合**的标记按原文处理（`[MIXTAPE]broken` 不当作块；与 style-classifier
//!   `apply_comment_block` 的“never guess”一致）；
//! - 块内容里的 `key=value;` 对（如 `style=…; source=…`）解析成 [`ExistingBlock::pairs`]，
//!   供兼容读取（`parse_comment_style` 同构）。

use crate::markers::{find_ci, BlockKind, MarkerSpec, KNOWN_MARKERS};
use serde::Serialize;
use std::collections::BTreeMap;

/// 备注被切分后的平面结构：要么是一段原文，要么是一个已知块（按出现顺序）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Segment {
    Text(String),
    Block(usize),
}

/// 一个被识别的历史机器块。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExistingBlock {
    /// 规范化后的开标记（如 `[MIXTAPE]`）。
    pub marker_open: String,
    /// 规范化后的闭标记（如 `[/MIXTAPE]`）。
    pub marker_close: String,
    pub kind: BlockKind,
    pub owner: &'static str,
    /// 原文切片（含标记本身），逐字节保留。
    pub raw: String,
    /// 块内正文（不含标记）。
    pub body: String,
    /// 块内 `key=value;` 对（无 '=' 时为空）。
    pub pairs: BTreeMap<String, String>,
    pub start: usize,
    pub end: usize,
}

impl ExistingBlock {
    pub fn spec(&self) -> Option<&'static MarkerSpec> {
        crate::markers::marker_for_open(&self.marker_open)
    }
    /// 块内正文里的 `key=value;` 对解析（大小写不敏感地 trim）。
    pub fn parse_pairs(body: &str) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for pair in body.split(';') {
            if let Some((key, value)) = pair.split_once('=') {
                let key = key.trim();
                let value = value.trim();
                if !key.is_empty() {
                    out.insert(key.to_string(), value.to_string());
                }
            }
        }
        out
    }
}

/// 解析结果：用户原文 + 块清单 + 平面布局（合并时用它保持逐字节位置）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExistingComment {
    /// 非块文本的拼接（首尾 trim 后），即“用户原文”。
    pub user_text: String,
    pub blocks: Vec<ExistingBlock>,
    pub segments: Vec<Segment>,
}

impl ExistingComment {
    pub fn has_block(&self, open: &str) -> bool {
        self.blocks
            .iter()
            .any(|b| b.marker_open.eq_ignore_ascii_case(open))
    }
    pub fn block_texts(&self) -> Vec<&str> {
        self.blocks.iter().map(|b| b.raw.as_str()).collect()
    }
}

/// 解析现有备注（纯函数）。
pub fn parse_existing(commnt: &str) -> ExistingComment {
    let mut blocks: Vec<ExistingBlock> = Vec::new();
    let mut segments: Vec<Segment> = Vec::new();
    let mut text_buf = String::new();
    let mut pos = 0usize;

    while pos < commnt.len() {
        // 找最靠前的已知开标记。
        let mut next: Option<(usize, &'static MarkerSpec)> = None;
        for spec in KNOWN_MARKERS {
            if let Some(off) = find_ci(&commnt[pos..], spec.open) {
                let abs = pos + off;
                if next.map(|(p, _)| abs < p).unwrap_or(true) {
                    next = Some((abs, spec));
                }
            }
        }
        let Some((open_at, spec)) = next else {
            text_buf.push_str(&commnt[pos..]);
            break;
        };
        let body_from = open_at + spec.open.len();
        match find_ci(&commnt[body_from..], spec.close) {
            Some(rel) => {
                let close_at = body_from + rel;
                let end = close_at + spec.close.len();
                text_buf.push_str(&commnt[pos..open_at]);
                if !text_buf.is_empty() {
                    segments.push(Segment::Text(std::mem::take(&mut text_buf)));
                }
                let body = commnt[body_from..close_at].to_string();
                let idx = blocks.len();
                blocks.push(ExistingBlock {
                    marker_open: spec.open.to_string(),
                    marker_close: spec.close.to_string(),
                    kind: spec.kind,
                    owner: spec.owner,
                    raw: commnt[open_at..end].to_string(),
                    pairs: ExistingBlock::parse_pairs(&body),
                    body,
                    start: open_at,
                    end,
                });
                segments.push(Segment::Block(idx));
                pos = end;
            }
            None => {
                // 未闭合：不猜。开标记开始的文本回落到原文，继续往后扫。
                text_buf.push_str(&commnt[pos..body_from]);
                pos = body_from;
            }
        }
    }
    if !text_buf.is_empty() {
        segments.push(Segment::Text(text_buf));
    }

    let joined: String = segments
        .iter()
        .filter_map(|s| match s {
            Segment::Text(t) => Some(t.as_str()),
            Segment::Block(_) => None,
        })
        .collect();
    ExistingComment {
        user_text: joined.trim().to_string(),
        blocks,
        segments,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixtape_fixture_shape_is_recognized() {
        let p = parse_existing("manual [MIXTAPE]+1.2dB[/MIXTAPE]");
        assert_eq!(p.user_text, "manual");
        assert_eq!(p.blocks.len(), 1);
        let b = &p.blocks[0];
        assert_eq!(b.marker_open, "[MIXTAPE]");
        assert_eq!(b.kind, BlockKind::Style);
        assert_eq!(b.body, "+1.2dB");
        assert_eq!(b.raw, "[MIXTAPE]+1.2dB[/MIXTAPE]");
        assert_eq!(p.segments.len(), 2);
    }

    #[test]
    fn style_block_pairs_are_parsed() {
        let p = parse_existing(
            "现场录音 [MIXTAPE]style=Electronic---Techno; source=model+online[/MIXTAPE]",
        );
        assert_eq!(p.user_text, "现场录音");
        let pairs = &p.blocks[0].pairs;
        assert_eq!(
            pairs.get("style").map(String::as_str),
            Some("Electronic---Techno")
        );
        assert_eq!(
            pairs.get("source").map(String::as_str),
            Some("model+online")
        );
    }

    #[test]
    fn huaidj_vol_block_is_recognized_with_internal_newlines() {
        let p = parse_existing("手写备注 [HUAIDJ_VOL]\nVOL +3dB\n[/HUAIDJ_VOL]");
        assert_eq!(p.user_text, "手写备注");
        assert_eq!(p.blocks.len(), 1);
        assert_eq!(p.blocks[0].kind, BlockKind::Gain);
        assert!(p.blocks[0].body.contains("VOL +3dB"));
    }

    #[test]
    fn mixed_blocks_all_parsed_in_order() {
        let raw = "u [HUAIDJ_STYLE]Techno 0.312; Industrial 0.204[/HUAIDJ_STYLE] [HUAIDJ_VOL]VOL OK[/HUAIDJ_VOL] 尾巴";
        let p = parse_existing(raw);
        assert_eq!(p.user_text, "u   尾巴");
        assert_eq!(p.blocks.len(), 2);
        assert_eq!(p.blocks[0].marker_open, "[HUAIDJ_STYLE]");
        assert_eq!(p.blocks[1].marker_open, "[HUAIDJ_VOL]");
    }

    #[test]
    fn unterminated_legacy_marker_stays_user_text() {
        let p = parse_existing("用户 [MIXTAPE]broken");
        assert_eq!(p.blocks.len(), 0);
        assert!(p.user_text.contains("[MIXTAPE]broken"));
    }

    #[test]
    fn unknown_bracket_text_and_residue_stay_user_text() {
        let raw = "163 key(Don't modify):AAAA ※ 好听的 [USERNOTE]x[/USERNOTE] 大类｜中低频 中性 中速｜-4.4dB";
        let p = parse_existing(raw);
        assert!(p.blocks.is_empty());
        assert_eq!(p.user_text, raw);
    }

    #[test]
    fn case_insensitive_markers_are_recognized() {
        let p = parse_existing("x [huaidj_vol]VOL -2dB[/HUAIDJ_VOL] y");
        assert_eq!(p.blocks.len(), 1);
        assert_eq!(p.blocks[0].marker_open, "[HUAIDJ_VOL]");
        assert_eq!(p.blocks[0].raw, "[huaidj_vol]VOL -2dB[/HUAIDJ_VOL]");
    }
}
