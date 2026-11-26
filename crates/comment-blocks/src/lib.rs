//! 「检测/分类结论 → 备注/MyTag」文本契约（Q20）。
//!
//! 纯函数核心 + 独立 CLI（`HuaiDJComments`）。**本 crate 不写任何数据库**：
//! 只把结论渲染成短中文、合并进现有备注文本、生成 MyTag 名建议；
//! 真正的写入走既有 writer 安全边界（`djmdContent.Commnt` / `djmdMyTag` /
//! `djmdSongMyTag`，且必须经过用户逐字段接受）。
//!
//! 权威依据：
//! - `findings/Q8-classification-official-taxonomy.md` §4「写入落点」（括号块追加规则）；
//! - `findings/Q21-authenticity-detection.md` §4（`mixtape.authenticity-facts.v1` 输出契约）；
//! - 执行计划 §7.2（`50-cli-tests-and-import-plan.zh.md:111-119`）；
//! - 用户 2026-10-14 夜指令（`INSTRUCTION_LEDGER.zh.md` B3/B12）：结论写备注 **+** MyTag，
//!   风格/星级/备注分字段，人工值优先，模型/检测只提建议。
//!
//! 公开 API（全部纯函数、可单测）：
//! - [`parse_existing`]：现有备注 → 用户原文 + 历史块；
//! - [`render_quality_block`]：`mixtape.authenticity-facts.v1` → 短中文音质块；
//! - [`render_genre_block`]：三源裁决（`mixtape.genre-verdict.v1`）→ Discogs-400 分类块（冲突/依据不足 → 不出块）；
//! - [`merge`]：同标记原位替换去重、异源块共存、用户原文在前；
//! - [`mytag_names`]：MyTag 名建议（只生成，不写库）。
//!
//! CLI 用法见 `HuaiDJComments --help`。

pub mod dryrun;
pub mod markers;
pub mod merge;
pub mod parse;
pub mod render;

pub use dryrun::{
    dryrun_rows, facts_cell, file_name_of, join_facts, rows_to_markdown, DryRunRow, ManifestDoc,
    ManifestItem, ManifestPlaylist,
};
pub use markers::{
    find_ci, marker_for_open, marker_for_open_text, BlockKind, MarkerSpec, ResidueSpec,
    KNOWN_MARKERS, LEGACY_RESIDUE, MARKER_HUAIDJ_QUALITY, MARKER_HUAIDJ_STYLE, MARKER_HUAIDJ_VOL,
    MARKER_MIXTAPE,
};
pub use merge::{merge, NewBlock};
pub use parse::{parse_existing, ExistingBlock, ExistingComment, Segment};
pub use render::{
    canonical_verdict_phrase, contains_forbidden_terms, mytag_names, quality_mytag_label,
    render_genre_block, render_quality_block, source_label, spec_of_block_text, verdict_phrase_zh,
    ConflictCard, FactItem, FactsReport, GenreRender, GenreVerdict, MyTagKind, MyTagPayload,
    QualityRender, StreamFacts, VerdictFacts, FORBIDDEN_TERMS,
};

/// 本 crate 版本（CLI 打印用）。
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 分类裁决输入 schema（本 crate 定义的输入契约）。
pub const GENRE_VERDICT_SCHEMA: &str = "mixtape.genre-verdict.v1";

/// 音质事实输入 schema（来自 Q21/`crates/quality-forensics`，本 crate 只读）。
pub const FACTS_SCHEMA: &str = "mixtape.authenticity-facts.v1";
