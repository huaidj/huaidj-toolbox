//! 历史备注块标记兼容表（Q20）。
//!
//! 抽自旧实现——**只用于查历史标记与既有格式**，不作为应然行为（用户 2026-10-14 夜硬规则：
//! 老代码仅供参考）。每一条都写了证据出处；核实前请直接打开对应文件。
//!
//! | 标记 | 类型 | 来源/证据 |
//! |---|---|---|
//! | `[MIXTAPE]…[/MIXTAPE]` | 风格/结论机器块 | `crates/style-classifier/src/decision.rs:219-240`（COMMENT_OPEN/CLOSE、comment_block、apply_comment_block）；历史形状 `manual [MIXTAPE]+1.2dB[/MIXTAPE]` 见 `apps/dj-tools/src/curation.rs:851` 夹具 |
//! | `[HUAIDJ_STYLE]…[/HUAIDJ_STYLE]` | 风格标签串（可含分数与来源） | `legacy:scripts/rekordbox_write_style_comments.py:31-36,117-146`（大小写不敏感、正则替换式合并） |
//! | `[HUAIDJ_VOL]…[/HUAIDJ_VOL]` | 响度增益提示（块内可含换行） | `legacy:scripts/rekordbox_loudness_comment_plan.py:90-113`（`build_vol_block`/`merge_vol_comment`） |
//! | `[HUAIDJ_QUALITY]…[/HUAIDJ_QUALITY]` | 音质结论块（本工具新增） | 本 crate（`findings/Q20-comment-blocks.md`）；命名沿用 `HUAIDJ_*` 历史惯例 |
//!
//! 未识别的括号文本（如 `[USERNOTE]`）与**未闭合**的标记一律按用户原文保留，绝不猜测、
//! 绝不删除——与旧实现“只替换自己的块”一致，也与 style-classifier 的
//! `apply_comment_block`（未闭合 → 不猜、追加新块）保持一致。

use serde::{Deserialize, Serialize};

/// 机器块的类型（合并去重的维度之一：同来源+同类型 → 替换，不重复）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    /// 风格/分类结论块。
    Style,
    /// 响度增益提示块。
    Gain,
    /// 音质/真实性检测结论块。
    Quality,
}

/// 一个已知标记对（开/闭）及其归属。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct MarkerSpec {
    pub open: &'static str,
    pub close: &'static str,
    pub kind: BlockKind,
    /// 谁拥有这个块（“同工具同类块替换”的判定依据）。
    pub owner: &'static str,
    /// 该标记的观察来源（file:line 或脚本名），供复核。
    pub evidence: &'static str,
}

pub const MARKER_MIXTAPE: MarkerSpec = MarkerSpec {
    open: "[MIXTAPE]",
    close: "[/MIXTAPE]",
    kind: BlockKind::Style,
    owner: "style-classifier (Rust)",
    evidence: "crates/style-classifier/src/decision.rs:219-240; 历史形状 apps/dj-tools/src/curation.rs:851",
};

pub const MARKER_HUAIDJ_STYLE: MarkerSpec = MarkerSpec {
    open: "[HUAIDJ_STYLE]",
    close: "[/HUAIDJ_STYLE]",
    kind: BlockKind::Style,
    owner: "legacy-python (rekordbox_write_style_comments.py)",
    evidence: "legacy:scripts/rekordbox_write_style_comments.py:31-36,117-146",
};

pub const MARKER_HUAIDJ_VOL: MarkerSpec = MarkerSpec {
    open: "[HUAIDJ_VOL]",
    close: "[/HUAIDJ_VOL]",
    kind: BlockKind::Gain,
    owner: "legacy-python (rekordbox_loudness_comment_plan.py)",
    evidence: "legacy:scripts/rekordbox_loudness_comment_plan.py:90-113",
};

pub const MARKER_HUAIDJ_QUALITY: MarkerSpec = MarkerSpec {
    open: "[HUAIDJ_QUALITY]",
    close: "[/HUAIDJ_QUALITY]",
    kind: BlockKind::Quality,
    owner: "comment-blocks (Q20, 本工具)",
    evidence: "findings/Q20-comment-blocks.md（本 crate 契约）",
};

/// 全部已知标记（顺序即扫描优先级无关——解析取最靠前者）。
pub const KNOWN_MARKERS: &[MarkerSpec] = &[
    MARKER_MIXTAPE,
    MARKER_HUAIDJ_STYLE,
    MARKER_HUAIDJ_VOL,
    MARKER_HUAIDJ_QUALITY,
];

/// 旧备注里出现过、但**不是块**的机器残留（兼容表的一部分；解析时按用户原文原样保留，
/// 绝不静默删除——删除与否属于用户决策，不属于文本契约）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ResidueSpec {
    pub pattern: &'static str,
    pub what: &'static str,
    pub evidence: &'static str,
    pub handling: &'static str,
}

pub const LEGACY_RESIDUE: &[ResidueSpec] = &[
    ResidueSpec {
        pattern: "163 key(Don't modify):…",
        what: "网易云写入备注的密钥串",
        evidence: "legacy:scripts/plan_metadata_unify.py:32（NETEASE_RE）",
        handling: "按用户原文保留（不识别为块、不删）",
    },
    ResidueSpec {
        pattern: "※ × ! ▲ ● ★ 前缀",
        what: "音频审计期「低质量标记」前缀",
        evidence: "legacy:scripts/plan_metadata_unify.py:236,385-387",
        handling: "按用户原文保留（本工具不再新写该标记）",
    },
    ResidueSpec {
        pattern: "大类｜中低频 中性 中速｜-4.4dB",
        what: "一次性写错的「风格｜音色｜增益」流水行",
        evidence: "legacy:scripts/plan_metadata_unify.py:29-30（VIBE_RE）",
        handling: "按用户原文保留；本工具不生成该形状",
    },
    ResidueSpec {
        pattern: "VOL +3dB 裸文本（无块）",
        what: "旧响度提示的裸文本形态",
        evidence: "legacy:scripts/rekordbox_loudness_comment_plan.py:80-88（format_gain_comment）",
        handling: "按用户原文保留；本工具只写 [HUAIDJ_QUALITY] 块",
    },
];

/// 大小写不敏感的子串查找（旧 `[HUAIDJ_STYLE]` 正则是 re.IGNORECASE）。
pub fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// 找出文本开头（允许前导空白）对应的已知标记；用于把一段块文本还原成 (标记, 正文)。
pub fn marker_for_open_text(text: &str) -> Option<(&'static MarkerSpec, usize)> {
    for spec in KNOWN_MARKERS {
        if let Some(off) = find_ci(text, spec.open) {
            if text[..off].trim().is_empty() {
                return Some((spec, off));
            }
        }
    }
    None
}

/// 按开标记找归属（大小写不敏感）。
pub fn marker_for_open(open: &str) -> Option<&'static MarkerSpec> {
    KNOWN_MARKERS
        .iter()
        .find(|m| m.open.eq_ignore_ascii_case(open))
}
