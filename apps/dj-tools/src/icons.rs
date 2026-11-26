// SPDX-License-Identifier: GPL-3.0-or-later
//! 坏DJ 官方图标包 v1（`assets/huaidj-icons-v1`）在统一入口里的接线表。
//!
//! 三个来源互相印证，缺一不可：
//! - 交付文档 `interface/README.md` / `docs/asset_mapping.json`：语义、配色与档位；
//! - 构建脚本（`build.rs`）按此表把交付 PNG 原字节嵌成 `data:` URI，并生成
//!   `icons-manifest.json`（逐文件 sha256，测试用它核对仓库里的资产文件）；
//! - 本文件的 [`SLOTS`]：每个界面槽位用哪枚图标、哪个档位、哪套配色。
//!
//! 硬规则落点：
//! - 尺寸：16 / 20 / 24 是三个独立检查档位，槽位只用交付的同档位 PNG，不做等比硬缩；
//! - 色彩：暗底用 `normal-dark`（#C5CDC2）、选中态用 `selected`（#B6FF3B）、
//!   浅色/暖色底用 `normal-light`（#080A08）—— 绿图标不上白底；
//! - 状态不靠换图标：选中态由控件（背景 + 位置标记 + 文字）声明，图标只随状态改配色。
use serde_json::{json, Value};

/// 交付包目录（相对仓库根）。
pub const PACKAGE: &str = "assets/huaidj-icons-v1";
/// 统一入口的 EXE/窗口图标（交付包里的多尺寸 ICO，RC 组 100/200）。
pub const EXE_ICON: &str = "assets/huaidj-icons-v1/brand/toolbox/toolbox.ico";
/// 品牌位用的交付资产：暗底标记（首页左栏）与横版字标（关于页；转曲版，
/// 不依赖随包字体）。两者原字节嵌进 payload，界面按原比例显示。
pub const BRAND_MARK: &str = "brand/toolbox/toolbox_green.svg";
/// 关于页的横版字标（outlined = 已转曲）。
pub const BRAND_LOCKUP: &str = "brand/lockups/toolbox_lockup_green_outlined.svg";
/// 交付包版本（`interface/manifest.json`）。
pub const PACKAGE_VERSION: &str = "1.0.0";
/// 随包嵌入的图标 payload（`window.HUAIDJ_ICONS`，构建期由交付 PNG 生成）。
pub const PAYLOAD: &str = include_str!(concat!(env!("OUT_DIR"), "/icons-data.js"));
/// 逐文件事实（id / 配色 / 档位 / 交付路径 / sha256），测试据此回读仓库资产。
#[cfg(test)]
pub const MANIFEST: &str = include_str!(concat!(env!("OUT_DIR"), "/icons-manifest.json"));

/// 一个已接线的图标槽位。
#[derive(Clone, Copy)]
pub struct Slot {
    /// 稳定槽位键（页面脚本按它取图标；也是给映射表回填用的定位符）。
    pub slot: &'static str,
    /// 交付包里的语义图标 id。
    pub icon: &'static str,
    /// 交付档位（16 / 20 / 24，独立检查档）。
    pub tier: u32,
    /// 交付配色（normal-dark / normal-light / selected）。
    pub colorway: &'static str,
}

/// 统一入口的接入位置：左能力栏各项、左栏底部、页面能力卡、主要按钮、关于页。
/// 选中态由组件把配色换成 `selected`（见 [`ACTIVE_COLORWAY`]），不换图标。
pub const SLOTS: &[Slot] = &[
    // ---- 左能力栏（20 px 档；默认 normal-dark，选中态 selected）
    slot("cap.group.prepare", "toolbox", 20, "normal-dark"),
    slot("cap.item.plan", "list", 20, "normal-dark"),
    slot("cap.item.convert", "convert", 20, "normal-dark"),
    slot("cap.item.cover", "image", 20, "normal-dark"),
    slot("cap.item.localcheck", "waveform", 20, "normal-dark"),
    slot("cap.group.organize", "library", 20, "normal-dark"),
    slot("cap.item.organize", "tag", 20, "normal-dark"),
    slot("cap.item.ratings", "star", 20, "normal-dark"),
    slot("cap.group.health", "scan", 20, "normal-dark"),
    slot("cap.item.audit", "scan-quality", 20, "normal-dark"),
    slot("cap.item.reviewlist", "layers", 20, "normal-dark"),
    slot("cap.item.history", "calendar", 20, "normal-dark"),
    // Q30：入库与分类已经是真能力，左栏给它们的组与条目各一个槽位（图标仍用交付原字节）。
    slot("cap.group.deliver", "import", 20, "normal-dark"),
    slot("cap.item.rbimport", "import", 20, "normal-dark"),
    slot("cap.item.classify", "genre", 20, "normal-dark"),
    // ---- 左栏底部
    slot("bottom.records", "article", 20, "normal-dark"),
    slot("bottom.settings", "settings", 20, "normal-dark"),
    // ---- 页面能力卡（24 px 档：主导航与工具动作）
    slot("card.plan", "list", 24, "normal-dark"),
    slot("card.convert", "convert", 24, "normal-dark"),
    slot("card.cover", "image", 24, "normal-dark"),
    slot("card.localcheck", "waveform", 24, "normal-dark"),
    slot("card.organize", "tag", 24, "normal-dark"),
    slot("card.ratings", "star", 24, "normal-dark"),
    slot("card.audit", "scan-quality", 24, "normal-dark"),
    slot("card.reviewlist", "layers", 24, "normal-dark"),
    slot("card.history", "calendar", 24, "normal-dark"),
    slot("card.rbimport", "import", 24, "normal-dark"),
    slot("card.classify", "genre", 24, "normal-dark"),
    // ---- 主要按钮（20/16 px 档；暖色主动作用 normal-light 深色图标）
    slot("button.overview.start", "start-convert", 20, "normal-light"),
    slot("button.overview.intake", "search", 20, "normal-dark"),
    slot("button.overview.refresh", "refresh", 20, "normal-dark"),
    slot("button.plan.start", "start-convert", 20, "normal-light"),
    slot("button.plan.refresh", "refresh", 16, "normal-dark"),
    slot("button.plan.select_all", "select-all", 16, "normal-dark"),
    slot("button.plan.gate_check", "refresh", 16, "normal-dark"),
    slot("button.plan.format", "convert", 20, "normal-dark"),
    slot("button.intake.scan", "search", 20, "normal-dark"),
    slot("button.intake.load", "list", 20, "normal-light"),
    slot("button.intake.add_folder", "folder", 20, "normal-dark"),
    slot("button.queue.add_files", "folder", 20, "normal-dark"),
    slot("button.queue.select_all", "select-all", 16, "normal-dark"),
    slot("button.planned.next.rbimport", "import", 20, "normal-light"),
    slot("button.planned.next.classify", "genre", 20, "normal-light"),
    // ---- 设置 → 关于 → 「关于」页
    slot("button.about.open", "info", 20, "normal-dark"),
    slot("button.about.update", "refresh", 20, "normal-dark"),
    slot("button.about.notices", "article", 20, "normal-dark"),
    slot("button.about.logs", "folder", 20, "normal-dark"),
    slot("button.about.copy", "save", 20, "normal-dark"),
];

const fn slot(slot: &'static str, icon: &'static str, tier: u32, colorway: &'static str) -> Slot {
    Slot { slot, icon, tier, colorway }
}

/// 选中/当前态使用的交付配色。
pub const ACTIVE_COLORWAY: &str = "selected";
/// 交付包里的三套配色（顺序即契约里的声明顺序）。
pub const COLORWAYS: [&str; 3] = ["normal-dark", "normal-light", "selected"];
/// 三个独立检查档位；界面只做这三个尺寸，且各自用交付的同档位文件。
pub const TIERS: [u32; 3] = [16, 20, 24];
/// 70 枚图标的语义 id（`interface/manifest.json` 的顺序）。
pub const ICON_IDS: &[&str] = &[
    "calendar", "moon", "atlas", "info", "pin", "city", "club", "headphones", "users", "article",
    "layers", "external", "share", "heart", "toolbox", "convert", "image", "waveform", "library",
    "tag", "star", "note", "genre", "playlist", "duplicate", "purchase", "start-convert", "scan",
    "import", "export", "folder", "refresh", "search", "filter", "settings", "play", "pause",
    "stop", "close", "check", "warning", "error", "unknown", "undo", "backup", "restore", "link",
    "unlink", "chevron-left", "chevron-right", "chevron-up", "chevron-down", "menu", "download",
    "lock", "scan-cover", "scan-quality", "folder-discover", "cover-repair", "distance", "room",
    "set", "clock", "ticket", "map", "list", "locate", "sort", "select-all", "save",
];

/// 交付包里的资产相对路径（映射表回填用）。
pub fn asset_path(icon: &str, colorway: &str, tier: u32) -> String {
    format!("interface/png/{colorway}/{tier}/{icon}.png")
}

/// 契约块（只挂在统一入口的 `--describe-ui` 上，三个原工具不加任何字段）。
pub fn contract_block() -> Value {
    json!({
        "schema": "mixtape.dj-icons.v1",
        "package": PACKAGE,
        "package_version": PACKAGE_VERSION,
        "icons": ICON_IDS.len(),
        "colorways": COLORWAYS,
        "tiers": TIERS,
        "active_colorway": ACTIVE_COLORWAY,
        "embedded": env!("HUAIDJ_ICONS_EMBEDDED").parse::<u32>().unwrap_or(0),
        "payload": "window.HUAIDJ_ICONS",
        "payload_sha256": env!("HUAIDJ_ICONS_PAYLOAD_SHA256"),
        "payload_bytes": env!("HUAIDJ_ICONS_PAYLOAD_BYTES").parse::<u64>().unwrap_or(0),
        "generated_from": "assets/huaidj-icons-v1/interface/png（交付原字节，非重绘）",
        "brand": {
            "mark": BRAND_MARK,
            "lockup": BRAND_LOCKUP,
            "slots": ["sidebar.brand_mark（首页品牌位）", "about.brand_lockup（关于页品牌位）"],
        },
        "slots": SLOTS.iter().map(|entry| json!({
            "slot": entry.slot,
            "icon": entry.icon,
            "tier": entry.tier,
            "colorway": entry.colorway,
            "asset": asset_path(entry.icon, entry.colorway, entry.tier),
        })).collect::<Vec<_>>(),
    })
}
