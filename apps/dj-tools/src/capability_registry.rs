// SPDX-License-Identifier: GPL-3.0-or-later
//! 能力注册表：整个程序的唯一真源。
//!
//! 每条能力在这里声明自己的属性（人话名字、适用的来源、范围怎么算、风险等级、
//! 流水线步骤、进度事件、结果与撤销、写库门），界面**由这份声明生成**，
//! 不再由 13 个页面各自互写 DOM。新增能力的唯一正确做法 = 这里加一条 + 实现后端；
//! 「新增页面却没有注册表条目」的提交应当被拒收。
//!
//! 只读：这里只有静态声明，不读曲库、不打开音频、不联网、不写任何东西。
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    ReadOnly,
    NewCopies,
    LibraryWrite,
}

impl Risk {
    pub fn as_str(self) -> &'static str {
        match self {
            Risk::ReadOnly => "只读",
            Risk::NewCopies => "新建副本",
            Risk::LibraryWrite => "写曲库",
        }
    }
    /// 判据（用户 2026-10-14 定论）：**它是否会改变用户曲库或用户文件的字节**。
    /// 会 → 必须有「写库开关 + 写前备份 + 单写者锁 + 写后回读」这条门；只读 → 无门。
    pub fn writes_user_bytes(self) -> bool {
        match self {
            Risk::ReadOnly => false,
            Risk::NewCopies | Risk::LibraryWrite => true,
        }
    }
    /// 确认次数由风险决定：只读不确认；新建副本一次；写曲库一次 + 备份 + 单写者 + 前置检查。
    pub fn confirmations(self) -> u32 {
        match self {
            Risk::ReadOnly => 0,
            Risk::NewCopies | Risk::LibraryWrite => 1,
        }
    }
}

pub struct Capability {
    pub id: &'static str,
    pub name: &'static str,
    pub icon_slot: &'static str,
    pub objects: &'static [&'static str],
    pub scope: &'static str,
    pub risk: Risk,
    /// 统一的五步流水线；能力只能声明差异，不能改骨架。
    pub pipeline: &'static [&'static str],
    /// 逐项事件类型；None = 这条能力没有真实进度，界面不显示进度条。
    pub progress: Option<&'static str>,
    pub result: &'static [&'static str],
    pub gates: &'static [&'static str],
    /// 这条能力背后的产品程序（收编表，见 Q38 §五）。
    pub executables: &'static [&'static str],
    /// 旧入口的去向：这些旧页面 id 现在属于这条能力。
    pub legacy_pages: &'static [&'static str],
    /// 界面里的动作条按钮（人话动词，主按钮文字 = 动词 + 数量）。
    pub verb: &'static str,
    /// 本版本是否只产出「可审阅的写计划」（true = 现在不会写入曲库/用户文件）。
    /// 判据只有一条：**它是否会改变用户曲库或用户文件的字节**（见 `Risk::writes_user_bytes`）。
    pub plan_only: bool,
    /// 这一条对应的只读后端动作名（None = 先出计划，不直接执行）。
    pub action: Option<&'static str>,
    pub plan_text: &'static str,
}

pub const PIPELINE: [&str; 5] = ["计划", "确认", "执行", "结果", "记录"];
pub const RESULT_PARTS: [&str; 3] = ["成功项", "未完成与原因", "下一步"];

pub fn entries() -> &'static [Capability] {
    &[
        Capability {
            id: "bring_in",
            name: "收进来",
            icon_slot: "cap.item.convert",
            objects: &["曲库曲目", "本地文件", "加密包"],
            scope: "选中集",
            risk: Risk::NewCopies,
            pipeline: &PIPELINE,
            progress: Some("逐首：解析→转换→落盘（N/M 来自后端事件）"),
            result: &["成功项", "未完成与原因", "下一步", "撤销：删除本次副本"],
            gates: &["保留原文件", "同名不覆盖", "输出目录可写"],
            executables: &["HuaiDJPrepare.exe", "HuaiDJAudioPrepare.exe", "HuaiDJSources.exe", "DjSetSafeCopy.exe"],
            legacy_pages: &["convert", "plan"],
            verb: "收进来",
            plan_only: false,
            action: Some("add_files"),
            plan_text: "把当前选中集加进本次处理清单，再按输出格式生成新副本；原文件和曲库都不动。",
        },
        Capability {
            id: "cover",
            name: "补封面",
            icon_slot: "cap.item.cover",
            objects: &["曲库曲目"],
            scope: "选中集",
            risk: Risk::LibraryWrite,
            pipeline: &PIPELINE,
            progress: Some("逐首：扫描→候选→写入（N/M 来自后端事件，可停止）"),
            result: &["成功项", "未完成与原因", "下一步", "撤销：回滚封面写入"],
            gates: &["写库开关", "写前备份", "单写者", "写后回读", "完全退出 rekordbox"],
            // 封面写入由统一入口自己的进程内模块完成（曲库封面库 + ImagePath），
            // 没有独立 EXE；曲库整理那个 EXE 归「音乐分类」，一个程序只能有一个归属。
            executables: &[],
            legacy_pages: &["cover"],
            verb: "扫描缺失封面",
            plan_only: false,
            action: Some("scan_covers"),
            plan_text: "先扫描缺封面的曲目；找到的图片要你确认后才写进 rekordbox 曲库（写前备份）。",
        },
        Capability {
            id: "classify",
            name: "音乐分类",
            icon_slot: "cap.item.organize",
            objects: &["曲库曲目"],
            scope: "选中集",
            risk: Risk::LibraryWrite,
            pipeline: &PIPELINE,
            progress: Some("逐首：本机分类→在线核对→写计划（N/M 来自后端事件）"),
            result: &["成功项", "未完成与原因", "下一步", "撤销：撤销本次整理"],
            gates: &["写库开关", "写前备份", "单写者", "写后回读", "完全退出 rekordbox", "冲突必停（不自动选一个）"],
            executables: &["HuaiDJLibraryOrganize.exe", "HuaiDJStyle.exe", "HuaiDJComments.exe"],
            legacy_pages: &["organize", "ratings", "classify"],
            verb: "生成建议",
            // 本版本只产「可审阅的写计划」：Q30 的实现是 auto_write=false / write_access=false。
            plan_only: true,
            action: Some("suggestions"),
            plan_text: "只读给出风格/星级/备注建议（官方分类）；逐项确认后才写入，写前备份、可撤销。",
        },
        Capability {
            id: "health",
            name: "查健康",
            icon_slot: "cap.item.audit",
            objects: &["曲库曲目", "曲库整体", "本地文件"],
            scope: "选中集 / 全库",
            risk: Risk::ReadOnly,
            pipeline: &PIPELINE,
            progress: Some("逐首：读取→测量→结论（N/M 来自后端事件，可停止）"),
            result: &["成功项", "未完成与原因", "下一步", "撤销：不需要（只读）"],
            // 只读能力：无写库门（判据：不改变用户曲库与用户文件的字节）。
            gates: &["只读", "不打开加密原文件", "不联网（除非你点联网核对）"],
            executables: &[
                "HuaiDJForensics.exe",
                "HuaiDJMp3Check.exe",
                "HuaiDJAudioCheck.exe",
                "HuaiDJLoudnessBalance.exe",
                "HuaiDJLibraryHealth.exe",
                "HuaiDJInventoryPilot.exe",
                "HuaiDJBeatgrid.exe",
            ],
            legacy_pages: &["localcheck", "audit", "reviewlist", "history"],
            verb: "检查",
            plan_only: false,
            action: Some("scan_playlists"),
            plan_text: "只读检查音质与完整性：不改音乐文件，也不写入 rekordbox。结论用人话给出。",
        },
        Capability {
            id: "to_library",
            name: "进曲库",
            icon_slot: "cap.item.rbimport",
            objects: &["本地文件", "导入集"],
            scope: "选中集",
            risk: Risk::LibraryWrite,
            pipeline: &PIPELINE,
            progress: Some("逐首：核对→预览→写入（N/M 来自后端事件）"),
            result: &["成功项", "未完成与原因", "下一步", "撤销：回滚本次导入"],
            gates: &["写库开关", "写前备份", "单写者", "写后回读", "完全退出 rekordbox", "逐行预览必须核对"],
            // 进曲库的写入由 Q1 的受控导入器在统一入口里完成（写库门 + 备份 + 单写者 + 回读），
            // 没有独立 EXE；`HuaiDJLibraryOrganize.exe` 归「音乐分类」、`HuaiDJInventoryPilot.exe`
            // 归「查健康」（Q38 §五）。每个产品 EXE 恰好一个所有者，不许两条同时认领。
            executables: &[],
            legacy_pages: &["rbimport"],
            verb: "生成分类歌单",
            // 进曲库只出计划；真实写入要走受控导入（用户在场 + 写库门），本版本不写。
            plan_only: true,
            action: None,
            plan_text: "先生成可审阅的写库计划（新建/复用/冲突各多少首）；只有你确认后才写库。",
        },
        Capability {
            id: "settings.update",
            name: "设置 · 检查更新",
            icon_slot: "bottom.settings",
            objects: &["程序自身"],
            scope: "整台机器",
            risk: Risk::ReadOnly,
            pipeline: &PIPELINE,
            progress: None,
            result: &["成功项", "未完成与原因", "下一步", "撤销：不需要（不安装）"],
            gates: &["只检查不下载", "绝不静默更新"],
            executables: &["HuaiDJUpdate.exe"],
            legacy_pages: &["settings"],
            verb: "检查更新",
            plan_only: false,
            action: Some("check_updates"),
            plan_text: "只看有没有新版本，不下载、不安装、不改动任何文件。",
        },
    ]
}

/// 归入「内部 / 无独立界面」的产品程序：它们只提供证据，不给 DJ 单独入口。
pub const INTERNAL_EXECUTABLES: [&str; 2] = ["HuaiDJEvidence.exe", "HuaiDJJobCheck.exe"];

/// 外壳本身（统一入口窗口）。
pub const SHELL_EXECUTABLES: [&str; 2] = ["HuaiDJToolbox.exe", "HuaiDJWorkbench.exe"];

pub fn contract_value() -> Value {
    json!({
        "schema": "mixtape.dj-capabilities.v1",
        "source_of_truth": "apps/dj-tools/src/capability_registry.rs",
        "shell": {
            "zones": ["状态条（来源+数量·模式·搜索）", "左·歌单树", "中·曲目列表", "右·Info 面板", "动作面板+进度条"],
            "rule": "能力只允许出现在列表行内与动作面板；禁止能力自建整页布局",
            "implemented_by_shell": ["停止", "进度", "失败项", "撤销", "记录"],
        },
        "pipeline": PIPELINE,
        "result_parts": RESULT_PARTS,
        "capabilities": entries().iter().map(|c| json!({
            "id": c.id,
            "name": c.name,
            "icon_slot": c.icon_slot,
            "objects": c.objects,
            "scope": c.scope,
            "risk": c.risk.as_str(),
            "confirmations": c.risk.confirmations(),
            "pipeline": c.pipeline,
            "progress": c.progress,
            "result": c.result,
            "gates": c.gates,
            "writes_user_bytes": c.risk.writes_user_bytes(),
            "plan_only": c.plan_only,
            // 真的会写 = 会改用户曲库/用户文件，而且本版本不是「只出计划」。
            "write_now": !c.plan_only && c.risk.writes_user_bytes(),
            "executables": c.executables,
            "legacy_pages": c.legacy_pages,
            "verb": c.verb,
            "action": c.action,
            "plan_text": c.plan_text,
        })).collect::<Vec<_>>(),
        "internal_executables": INTERNAL_EXECUTABLES,
        "shell_executables": SHELL_EXECUTABLES,
        "product_exe_rule": "判据：用户会不会直接运行它。构建/发布工具（例如 Q39 的单文件打包器与启动器）不是产品能力，既不进 capabilities，也不算未认领。",
        "exe_ownership_rule": "每个产品 EXE 恰好被一条能力认领，或被列入 internal_executables；不许两条同时认领，也不许出现孤儿。",
        "write_gate_rule": "会不会改变用户曲库或用户文件的字节 → 会：写库开关 + 写前备份 + 单写者锁 + 写后回读；不会：无门。",
    })
}

pub fn exec() -> Result<()> {
    println!("{}", contract_value());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_capability_declares_every_required_field() {
        let ids: BTreeSet<&str> = entries().iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), entries().len(), "能力 id 必须唯一");
        for c in entries() {
            assert!(!c.id.is_empty() && !c.name.is_empty() && !c.icon_slot.is_empty(), "{}", c.id);
            assert!(!c.objects.is_empty() && !c.scope.is_empty(), "{}", c.id);
            assert_eq!(c.pipeline, PIPELINE, "流水线骨架只允许一套：{}", c.id);
            assert!(!c.result.is_empty() && !c.gates.is_empty(), "{}", c.id);
            assert!(!c.verb.is_empty(), "{}", c.id);
            // 结果必须交代「能不能撤销」，要么给撤销，要么明说不需要。
            assert!(c.result.iter().any(|r| r.contains("撤销")), "{}", c.id);
            // 写库类必须带齐门；只读类不许声明写库门。
            if c.risk == Risk::LibraryWrite {
                // 写库能力必须声明完整的写库门（用户 2026-10-14 定论）。
                for gate in ["写库开关", "写前备份", "单写者", "写后回读"] {
                    assert!(c.gates.iter().any(|g| g.contains(gate)), "{} 缺少 {} 门", c.id, gate);
                }
                assert!(c.risk.writes_user_bytes(), "{} 会改变用户曲库字节", c.id);
                assert_eq!(c.risk.confirmations(), 1, "{}", c.id);
            } else {
                if !c.risk.writes_user_bytes() {
                    // 只读：无写库门。
                    assert!(!c.gates.iter().any(|g| g.contains("写前备份")), "{}", c.id);
                    assert!(!c.gates.iter().any(|g| g.contains("写库开关")), "{}", c.id);
                    assert!(!c.gates.iter().any(|g| g.contains("写后回读")), "{}", c.id);
                } else {
                    // 新建副本：写到用户自己的输出目录，不碰曲库。
                    assert!(c.gates.iter().any(|g| g.contains("同名不覆盖")), "{}", c.id);
                    assert!(c.gates.iter().any(|g| g.contains("保留原文件")), "{}", c.id);
                }
                // 只读能力不许要确认；「新建副本」按 Q38 §四 只确认一次（不动曲库，不需要门）。
                if c.risk == Risk::ReadOnly {
                    assert_eq!(c.risk.confirmations(), 0, "只读能力不许要确认：{}", c.id);
                } else {
                    assert_eq!(c.risk.confirmations(), 1, "新建副本类只确认一次：{}", c.id);
                }
            }
            // 上屏名字不许出现实现术语。
            for term in ["PCM", "RMS", "dBFS", "LUFS", "SHA", "JSON"] {
                assert!(!c.name.contains(term) && !c.plan_text.contains(term), "{} {}", c.id, term);
            }
        }
    }

    #[test]
    fn every_product_executable_is_claimed_or_internal() {
        let mut claimed: BTreeSet<&str> = BTreeSet::new();
        for c in entries() {
            for e in c.executables {
                assert!(claimed.insert(e), "{e} 被两条能力同时认领");
            }
        }
        let all: BTreeSet<&str> = claimed
            .iter()
            .copied()
            .chain(INTERNAL_EXECUTABLES)
            .chain(SHELL_EXECUTABLES)
            .collect();
        assert_eq!(all.len(), 19, "产品程序清单应为 19 个：{all:?}");
        // 映射表逐行核（Q38 §五）。
        for expected in [
            "HuaiDJToolbox.exe", "HuaiDJWorkbench.exe", "HuaiDJPrepare.exe", "HuaiDJAudioPrepare.exe",
            "HuaiDJSources.exe", "HuaiDJLibraryOrganize.exe", "HuaiDJStyle.exe", "HuaiDJComments.exe",
            "HuaiDJForensics.exe", "HuaiDJMp3Check.exe", "HuaiDJAudioCheck.exe", "HuaiDJLoudnessBalance.exe",
            "HuaiDJLibraryHealth.exe", "HuaiDJInventoryPilot.exe", "HuaiDJBeatgrid.exe", "HuaiDJEvidence.exe",
            "HuaiDJJobCheck.exe", "HuaiDJUpdate.exe", "DjSetSafeCopy.exe",
        ] {
            assert!(all.contains(expected), "映射表遗漏 {expected}");
        }
    }

    #[test]
    fn legacy_pages_all_have_a_capability_and_none_is_orphaned() {
        let legacy = ["convert", "plan", "cover", "organize", "ratings", "classify", "localcheck", "audit", "reviewlist", "history", "rbimport", "settings"];
        let mapped: BTreeSet<&str> = entries().iter().flat_map(|c| c.legacy_pages.iter().copied()).collect();
        for page in legacy {
            assert!(mapped.contains(page), "旧入口 {page} 没有归入任何能力");
        }
        // 首页/记录由外壳承担（不是能力页）。
        let contract = contract_value();
        assert_eq!(contract["schema"], "mixtape.dj-capabilities.v1");
        assert_eq!(contract["pipeline"].as_array().unwrap().len(), 5);
        let names: Vec<&str> = entries().iter().map(|c| c.name).collect();
        for expected in ["收进来", "补封面", "音乐分类", "查健康", "进曲库"] {
            assert!(names.contains(&expected), "缺少面向 DJ 的名字 {expected}");
        }
    }

    /// 左栏与面板的图标来自注册表的 icon_slot；槽位必须在图标体系里真实存在，
    /// 否则界面会静默少一个图标（Q8 的「图标也由注册表驱动」）。
    #[test]
    fn every_icon_slot_exists_in_the_icon_system() {
        for c in entries() {
            assert!(
                icons::SLOTS.iter().any(|s| s.slot == c.icon_slot),
                "{} 的图标槽位不在图标体系里：{}",
                c.id,
                c.icon_slot
            );
        }
    }

    #[test]
    fn progress_is_only_promised_where_the_backend_streams_items() {
        for c in entries() {
            if c.progress.is_none() {
                assert!(!c.result.iter().any(|r| r.contains("N/M")), "{} 声明了进度却没有事件", c.id);
            }
        }
        let streamed: Vec<&str> = entries().iter().filter(|c| c.progress.is_some()).map(|c| c.id).collect();
        assert_eq!(streamed.len(), entries().len() - 1, "只有「设置 · 检查更新」没有逐项事件");
    }
}
