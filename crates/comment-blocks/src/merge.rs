//! `merge`：把新机器块合并进现有备注（纯函数，绝不覆盖用户原文）。
//!
//! 规则（计划 §7.2 三条，逐条落到实现）：
//! 1. 读取时识别并保留已有机器块（含历史 `[MIXTAPE]`、`[HUAIDJ_STYLE]`、`[HUAIDJ_VOL]`）与用户原文；
//! 2. 写入时**只替换/追加本工具的块**：同标记（同来源+同类型）→ 原位替换，且多余的同标记块被去重；
//!    不同标记（异源块）→ 原样共存；
//! 3. 用户备注为空 → 只写机器块；用户有原文 → `原文 + 空格 + 机器块`。
//!
//! 合并结果逐字节保留块外的用户文本（不做空白折叠——旧实现会折叠，本轮以“不丢原文”优先）。

use crate::markers::{marker_for_open_text, MarkerSpec};
use crate::parse::{parse_existing, Segment};

/// 一个待写入的新块（正文由渲染函数生成）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewBlock {
    pub marker: MarkerSpec,
    /// 完整块文本（含标记）。
    pub text: String,
}

impl NewBlock {
    /// 用给定标记包住正文。
    pub fn wrap(marker: MarkerSpec, body: &str) -> Self {
        Self {
            marker,
            text: format!("{}{}{}", marker.open, body, marker.close),
        }
    }

    /// 从完整块文本（形如 `[HUAIDJ_QUALITY]…[/HUAIDJ_QUALITY]`）识别标记。
    pub fn from_text(text: &str) -> anyhow::Result<Self> {
        match marker_for_open_text(text) {
            Some((spec, _)) => Ok(Self {
                marker: *spec,
                text: text.trim().to_string(),
            }),
            None => anyhow::bail!("unknown_block_marker: 找不到已知标记（[MIXTAPE]/[HUAIDJ_STYLE]/[HUAIDJ_VOL]/[HUAIDJ_QUALITY]）"),
        }
    }
}

fn append_block(out: &mut String, text: &str) {
    let base = out.trim_end();
    if base.is_empty() {
        *out = text.to_string();
    } else {
        *out = format!("{base} {text}");
    }
}

/// 合并（纯函数）。`new_blocks` 顺序即追加顺序。
pub fn merge(existing: &str, new_blocks: &[NewBlock]) -> String {
    let parsed = parse_existing(existing);
    let mut out = String::new();
    let mut used = vec![false; new_blocks.len()];
    // 已经处理过的标记（开标记，规范化）：后续同标记块一律丢弃（去重）。
    let mut handled: Vec<&'static str> = Vec::new();

    for seg in &parsed.segments {
        match seg {
            Segment::Text(t) => out.push_str(t),
            Segment::Block(idx) => {
                let block = &parsed.blocks[*idx];
                let hit = new_blocks
                    .iter()
                    .position(|nb| nb.marker.open.eq_ignore_ascii_case(&block.marker_open));
                match hit {
                    Some(nb_idx) => {
                        if handled
                            .iter()
                            .any(|m| m.eq_ignore_ascii_case(&block.marker_open))
                        {
                            // 重复的同标记块：丢弃，并收掉已输出的尾随空白。
                            while out.ends_with(' ') || out.ends_with('\t') {
                                out.pop();
                            }
                        } else {
                            handled.push(new_blocks[nb_idx].marker.open);
                            used[nb_idx] = true;
                            out.push_str(&new_blocks[nb_idx].text);
                        }
                    }
                    None => {
                        // 异源块：原样共存。
                        out.push_str(&block.raw);
                    }
                }
            }
        }
    }

    // 现有备注里没有的块：追加（空备注 → 只写机器块；有原文 → 原文 + 空格 + 块）。
    for (i, nb) in new_blocks.iter().enumerate() {
        if used[i] {
            continue;
        }
        if handled
            .iter()
            .any(|m| m.eq_ignore_ascii_case(nb.marker.open))
        {
            // new_blocks 自身重复：只保留第一个，不再追加。
            continue;
        }
        handled.push(nb.marker.open);
        append_block(&mut out, &nb.text);
    }

    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markers::{MARKER_HUAIDJ_QUALITY, MARKER_HUAIDJ_VOL, MARKER_MIXTAPE};

    fn q(body: &str) -> NewBlock {
        NewBlock::wrap(MARKER_HUAIDJ_QUALITY, body)
    }

    #[test]
    fn fixture_shape_keeps_user_text_and_appends_quality_block() {
        let out = merge(
            "manual [MIXTAPE]+1.2dB[/MIXTAPE]",
            &[q("来源 MP3 320kbps，检测未见异常")],
        );
        assert_eq!(
            out,
            "manual [MIXTAPE]+1.2dB[/MIXTAPE] [HUAIDJ_QUALITY]来源 MP3 320kbps，检测未见异常[/HUAIDJ_QUALITY]"
        );
    }

    #[test]
    fn empty_comment_yields_machine_block_only() {
        assert_eq!(
            merge("", &[q("检测未见异常")]),
            "[HUAIDJ_QUALITY]检测未见异常[/HUAIDJ_QUALITY]"
        );
        assert_eq!(
            merge("   ", &[q("检测未见异常")]),
            "[HUAIDJ_QUALITY]检测未见异常[/HUAIDJ_QUALITY]"
        );
    }

    #[test]
    fn same_marker_is_replaced_in_place_not_duplicated() {
        let existing = "用户原文 [HUAIDJ_QUALITY]旧结论[/HUAIDJ_QUALITY]";
        let out = merge(existing, &[q("新结论")]);
        assert_eq!(out, "用户原文 [HUAIDJ_QUALITY]新结论[/HUAIDJ_QUALITY]");
        // 幂等：再合并一次不变
        assert_eq!(merge(&out, &[q("新结论")]), out);
    }

    #[test]
    fn duplicate_existing_blocks_are_deduplicated() {
        let existing = "u [HUAIDJ_QUALITY]a[/HUAIDJ_QUALITY] [HUAIDJ_QUALITY]b[/HUAIDJ_QUALITY]";
        let out = merge(existing, &[q("new")]);
        assert_eq!(out, "u [HUAIDJ_QUALITY]new[/HUAIDJ_QUALITY]");
    }

    #[test]
    fn different_source_blocks_coexist() {
        let existing = "u [HUAIDJ_VOL]VOL +3dB[/HUAIDJ_VOL]";
        let out = merge(existing, &[q("来源 WAV，检测未见异常")]);
        assert!(out.contains("[HUAIDJ_VOL]VOL +3dB[/HUAIDJ_VOL]"));
        assert!(out.contains("[HUAIDJ_QUALITY]来源 WAV，检测未见异常[/HUAIDJ_QUALITY]"));
        assert!(out.starts_with("u "));
    }

    #[test]
    fn genre_block_replaces_legacy_mixtape_block() {
        let existing = "manual [MIXTAPE]+1.2dB[/MIXTAPE] 尾巴";
        let out = merge(
            existing,
            &[NewBlock::wrap(
                MARKER_MIXTAPE,
                "style=Electronic---Techno; source=model+online",
            )],
        );
        assert_eq!(
            out,
            "manual [MIXTAPE]style=Electronic---Techno; source=model+online[/MIXTAPE] 尾巴"
        );
    }

    #[test]
    fn unterminated_marker_is_never_guessed() {
        let out = merge(
            "用户 [MIXTAPE]broken",
            &[NewBlock::wrap(MARKER_MIXTAPE, "style=X---Y; source=model")],
        );
        assert_eq!(
            out,
            "用户 [MIXTAPE]broken [MIXTAPE]style=X---Y; source=model[/MIXTAPE]"
        );
    }

    #[test]
    fn user_text_and_unknown_residue_stay_byte_for_byte() {
        let existing = "163 key(Don't modify):AA ※ [USERNOTE]x[/USERNOTE]  手写";
        let out = merge(existing, &[q("检测未见异常")]);
        assert!(out.starts_with(existing));
        assert!(out.ends_with("[HUAIDJ_QUALITY]检测未见异常[/HUAIDJ_QUALITY]"));
    }

    #[test]
    fn from_text_detects_marker_and_rejects_unknown() {
        let b = NewBlock::from_text("[HUAIDJ_VOL]VOL -1dB[/HUAIDJ_VOL]").unwrap();
        assert_eq!(b.marker.open, "[HUAIDJ_VOL]");
        assert!(NewBlock::from_text("[USERNOTE]x[/USERNOTE]").is_err());
    }

    #[test]
    fn two_new_blocks_of_different_markers_append_in_order() {
        let out = merge(
            "u",
            &[
                q("来源 MP3 320kbps，检测未见异常"),
                NewBlock::wrap(MARKER_HUAIDJ_VOL, "VOL +2dB"),
            ],
        );
        let qi = out.find("[HUAIDJ_QUALITY]").unwrap();
        let vi = out.find("[HUAIDJ_VOL]").unwrap();
        assert!(qi < vi);
    }

    #[test]
    fn duplicate_new_blocks_of_same_marker_append_once() {
        let out = merge("", &[q("a"), q("b")]);
        assert_eq!(out, "[HUAIDJ_QUALITY]a[/HUAIDJ_QUALITY]");
    }
}
