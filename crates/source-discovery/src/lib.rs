//! 「自动只读发现」模块入口（最新计划 §08 C1）。
//!
//! 一句话：按已支持平台**只读**读取注册表、平台配置和 rekordbox 配置，
//! 解析出安装目录 / 缓存目录 / 真实下载目录 / 曲库位置，多来源并列展示；
//! 找不到时区分失败原因；发现成功只报「已找到来源／音质未检查」。
//!
//! 硬约束（写进报告 [`ScanScope`]，并被 `tests/read_only_sentinels.rs` 逐字守护）：
//! 不改注册表、不提权、不联网、不全盘扫描、不写音乐库、不打开 `master.db`。
//!
//! ```no_run
//! use huaidj_source_discovery::{env::RealEnv, scan, ScanOptions};
//! let report = scan(&RealEnv, &ScanOptions::default());
//! println!("{}", report.status_line);
//! ```

pub mod cli;
pub mod env;
pub mod model;
pub mod out;
pub mod platforms;
pub mod probe;
pub mod registry;
pub mod settings;

pub use env::{ProbeEnv, RealEnv};
pub use model::{
    Basis, Counts, DiscoveryReport, HintSource, HostFacts, Platform, Quality, ScanScope, Selection,
    SlotKind, SourceSlot, State, SCHEMA, STATUS_FOUND, STATUS_NONE,
};

use std::collections::BTreeMap;

/// 模块版本（与 `Cargo.toml` 一致，报告里逐次带出）。
pub const VERSION: &str = "0.1.0-discovery.1";

/// 用户手动指定的一条来源（CLI `--manual 平台:用途=路径`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualSelection {
    pub platform: Platform,
    pub kind: SlotKind,
    pub path: String,
}

/// 一次发现的选项。
#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    /// 是否做**有限探测**（盘根深度 1 + 配置根深度 1）。false = 只读注册表与配置。
    pub probe: bool,
    /// 用户手动选择的来源（可为空）。
    pub manual: Vec<ManualSelection>,
    /// 用户在本次范围里勾选的来源 id（默认空＝不默认全选）。
    pub selected_ids: Vec<String>,
    /// 时间戳（Unix 秒），由调用方注入以便测试可复现。
    pub now_unix: u64,
}

impl ScanOptions {
    /// 默认：做有限探测、不预选任何来源。
    pub fn probing() -> Self {
        ScanOptions {
            probe: true,
            ..ScanOptions::default()
        }
    }
}

/// 执行一次只读发现。
pub fn scan(env: &dyn ProbeEnv, opts: &ScanOptions) -> DiscoveryReport {
    let mut sources: Vec<SourceSlot> = Vec::new();

    // 1) Windows 已知文件夹（注册表）。
    sources.extend(platforms::discover_windows_shell(env));

    // 2) 有限探测：盘根深度 1 + 配置根深度 1（仅在明确范围内）。
    let (probe_hits, probed_paths, _drives_present) = if opts.probe {
        let (hits, checked, drives) = probe::bounded_drive_probe(env, &probe::PROBE_NAMES);
        // 通用音乐目录（<盘>:\Music）按 Windows 文件夹类别展示。
        for hit in platforms::windows_shell_probe_hits(&hits) {
            let outcome = probe::classify_dir(env, &hit.path);
            sources.push(platforms::slot_from_outcome(
                Platform::WindowsShell,
                SlotKind::LibraryDir,
                Basis::BoundedProbe,
                HintSource::NamingConvention,
                &outcome,
                format!(
                    "盘根有限探测：{}:/ 下固定名称「{}」命中（{}；深度 1，未递归）",
                    hit.drive,
                    hit.name,
                    hit.drive_kind.label_zh()
                ),
            ));
        }
        (hits, checked, drives)
    } else {
        (Vec::new(), 0, 0)
    };

    let config_hits = if opts.probe {
        platforms::config_root_scan(env)
    } else {
        Vec::new()
    };

    // 3) rekordbox 配置（含安装版本探测：6.x 与 7.x 的安装目录/曲库/设置位置）。
    let (rk_slots, rekordbox_versions) = platforms::discover_rekordbox_with_versions(
        env,
        &platforms::unknown_config_roots_for(&config_hits, Platform::Rekordbox),
    );
    sources.extend(rk_slots);

    // 4) 网易云音乐（安装/配置/缓存/曲库数据/下载分开）。
    sources.extend(platforms::discover_netease(
        env,
        &platforms::probe_hits_for(&probe_hits, Platform::Netease),
        &platforms::unknown_config_roots_for(&config_hits, Platform::Netease),
    ));

    // 5) QQ 音乐（顺便记录本机其它腾讯组件作为证据）。
    let tencent_subkeys = env
        .reg_subkeys(
            env::Hive::CurrentUser,
            "Software\\Tencent",
            env::RegView::Default,
            16,
        )
        .ok();
    sources.extend(platforms::discover_qqmusic(
        env,
        &platforms::probe_hits_for(&probe_hits, Platform::QqMusic),
        &platforms::unknown_config_roots_for(&config_hits, Platform::QqMusic),
        tencent_subkeys.as_deref(),
    ));

    // 6) 酷狗音乐。
    sources.extend(platforms::discover_kugou(
        env,
        &platforms::probe_hits_for(&probe_hits, Platform::KuGou),
        &platforms::unknown_config_roots_for(&config_hits, Platform::KuGou),
    ));

    // 7) 用户手动选择。
    for m in &opts.manual {
        sources.push(platforms::manual_slot(env, m.platform, m.kind, &m.path));
    }

    // 去重（同平台+同用途+同路径只留一条），再给重复 id 编号。
    dedupe(&mut sources);
    disambiguate_ids(&mut sources);

    // 勾选状态：只有用户显式给出的 id 才为 true（不默认全选）。
    let mut selected_ids = Vec::new();
    for slot in sources.iter_mut() {
        if opts.selected_ids.iter().any(|id| id == &slot.id) {
            slot.selected = true;
            selected_ids.push(slot.id.clone());
        }
    }

    let counts = counts_of(&sources);
    let status_line = if counts.found > 0 {
        STATUS_FOUND
    } else {
        STATUS_NONE
    };

    DiscoveryReport {
        schema: SCHEMA,
        module_version: VERSION.to_string(),
        generated_unix: opts.now_unix,
        host: HostFacts {
            os: std::env::consts::OS,
            windows: registry::is_windows(),
            user_profile_present: env.var("USERPROFILE").is_some(),
            drive_letters_checked: probed_paths,
        },
        scan_scope: ScanScope {
            registry_access: "read_only",
            registry_writes: false,
            elevation: false,
            network: false,
            full_disk_scan: false,
            recursion_depth: 1,
            probe_mode: if opts.probe {
                "bounded_probe"
            } else {
                "config_only"
            },
            probe_names: probe::PROBE_NAMES.to_vec(),
            max_probe_paths: probe::MAX_PROBE_PATHS,
            notes: ScanScope::policy_notes(),
        },
        sources,
        rekordbox_versions,
        counts,
        status_line,
        quality: Quality::default(),
        selection: Selection {
            default: "none",
            rule: "发现阶段不默认全选；用户勾选后才进入本次范围（selected 字段）",
            selected_ids,
        },
    }
}

/// 同平台 + 同用途 + 同路径去重（保留先出现的那条，因为越靠前的依据越直接）。
fn dedupe(sources: &mut Vec<SourceSlot>) {
    let mut seen: Vec<(Platform, SlotKind, String)> = Vec::new();
    sources.retain(|s| {
        let key = (
            s.platform,
            s.kind,
            s.path.clone().unwrap_or_default().to_lowercase(),
        );
        if seen.contains(&key) {
            return false;
        }
        seen.push(key);
        true
    });
}

/// 重复 id 加序号，保证界面能稳定引用。
fn disambiguate_ids(sources: &mut [SourceSlot]) {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for slot in sources.iter_mut() {
        let n = seen.entry(slot.id.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            slot.id = format!("{}#{}", slot.id, n);
        }
    }
}

fn counts_of(sources: &[SourceSlot]) -> Counts {
    let mut by_state: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_platform_found: BTreeMap<String, usize> = BTreeMap::new();
    let mut found = 0usize;
    for s in sources {
        *by_state.entry(s.state.code().to_string()).or_insert(0) += 1;
        if s.state.is_found() {
            found += 1;
            *by_platform_found
                .entry(s.platform.code().to_string())
                .or_insert(0) += 1;
        }
    }
    Counts {
        total: sources.len(),
        found,
        failed: sources.len() - found,
        by_state,
        by_platform_found,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use env::{DriveKind, FakeEnv, Hive};

    fn rich_fake() -> FakeEnv {
        FakeEnv::windows_like()
            .var("APPDATA", "C:/Users/example/AppData/Roaming")
            .var("LOCALAPPDATA", "C:/Users/example/AppData/Local")
            .var("USERPROFILE", "C:/Users/example")
            .var("ProgramFiles", "C:/Program Files")
            .drive('D', DriveKind::Fixed)
            .reg(
                Hive::CurrentUser,
                platforms::USER_SHELL_FOLDERS,
                "Downloads",
                "%USERPROFILE%/Downloads",
                true,
            )
            .reg(
                Hive::CurrentUser,
                platforms::USER_SHELL_FOLDERS,
                "My Music",
                "%USERPROFILE%/Music",
                true,
            )
            .dir("C:/Users/example/Downloads", 9)
            .dir("C:/Users/example/Music", 4)
            .dir("C:/Users/example/AppData/Roaming", 20)
            .names(
                "C:/Users/example/AppData/Roaming",
                &["Pioneer", "Tencent", "Unrelated"],
            )
            .dir("C:/Users/example/AppData/Local", 10)
            .names("C:/Users/example/AppData/Local", &["Netease"])
            .text(
                "C:/Users/example/AppData/Roaming/Pioneer/rekordbox6/rekordbox3.settings",
                r#"<PROPERTIES><VALUE name="pioneerDirectory" val="C:/Users/example/AppData/Roaming/Pioneer/rekordbox"/><VALUE name="masterDbDirectory" val="C:/Users/example/AppData/Roaming/Pioneer/rekordbox"/></PROPERTIES>"#,
            )
            .dir("C:/Users/example/AppData/Roaming/Pioneer/rekordbox", 12)
            .file("C:/Users/example/AppData/Roaming/Pioneer/rekordbox/master.db")
            .dir("C:/Program Files/NetEase/CloudMusic", 40)
            .dir("C:/Users/example/AppData/Local/Netease/CloudMusic", 20)
            .dir("C:/Users/example/AppData/Local/Netease/CloudMusic/Cache", 5)
            .file("C:/Users/example/AppData/Local/Netease/CloudMusic/Library/library.dat")
            .dir("D:/CloudMusic", 621)
    }

    #[test]
    fn scan_reports_multiple_sources_and_never_selects_by_default() {
        let env = rich_fake();
        let report = scan(
            &env,
            &ScanOptions {
                probe: true,
                now_unix: 1_760_000_000,
                ..Default::default()
            },
        );
        assert_eq!(report.schema, SCHEMA);
        assert!(report.counts.found >= 5, "应同时给出多个来源");
        assert!(report.sources.iter().all(|s| !s.selected));
        assert!(report.selection.selected_ids.is_empty());
        assert_eq!(report.selection.default, "none");
        assert_eq!(report.status_line, STATUS_FOUND);
        assert!(!report.quality.checked);
        // 多平台同时出现
        let platforms: Vec<&str> = report.sources.iter().map(|s| s.platform.code()).collect();
        for p in ["windows_shell", "rekordbox", "netease_cloudmusic"] {
            assert!(platforms.contains(&p), "缺少平台 {p}");
        }
    }

    #[test]
    fn scan_reports_failure_reasons_separately() {
        let env = rich_fake();
        let report = scan(
            &env,
            &ScanOptions {
                probe: true,
                now_unix: 0,
                ..Default::default()
            },
        );
        let states: Vec<&str> = report.sources.iter().map(|s| s.state.code()).collect();
        assert!(
            states.contains(&"not_configured"),
            "未安装的平台应报「没有配置」"
        );
        assert!(states.contains(&"found"));
        // 失败项必须带下一步
        for s in report.sources.iter().filter(|s| !s.state.is_found()) {
            assert_eq!(s.next_actions, vec!["重新检测", "手动选择"], "{}", s.id);
        }
    }

    #[test]
    fn config_only_mode_does_not_sweep_drive_roots() {
        let env = rich_fake();
        let report = scan(&env, &ScanOptions::default());
        assert_eq!(report.scan_scope.probe_mode, "config_only");
        assert_eq!(report.host.drive_letters_checked, 0);
        // 分类「配置过期 vs 磁盘离线」允许问某个具体盘根，但绝不做 26 个盘符的探测扫描。
        let drive_queries = env
            .probed_paths()
            .iter()
            .filter(|p| p.starts_with("drive:"))
            .count();
        assert!(
            drive_queries < 26,
            "config_only 模式不得扫描盘符，实际问了 {drive_queries} 次"
        );
        assert!(report
            .sources
            .iter()
            .all(|s| s.basis != Basis::BoundedProbe));
    }

    #[test]
    fn bounded_probe_mode_does_sweep_every_drive_letter() {
        let env = rich_fake();
        let report = scan(
            &env,
            &ScanOptions {
                probe: true,
                now_unix: 0,
                ..Default::default()
            },
        );
        let drive_queries = env
            .probed_paths()
            .iter()
            .filter(|p| p.starts_with("drive:"))
            .count();
        assert!(
            drive_queries >= 26,
            "有限探测必须逐个问 26 个盘符（实际 {drive_queries}）"
        );
        // 只有 C/D 两个盘在位：探测路径数 = 在位盘数 × 固定名称数
        assert_eq!(
            report.host.drive_letters_checked,
            2 * crate::probe::PROBE_NAMES.len()
        );
    }

    #[test]
    fn selected_ids_mark_only_the_chosen_sources() {
        let env = rich_fake();
        let probe = ScanOptions {
            probe: true,
            now_unix: 0,
            ..Default::default()
        };
        let first = scan(&env, &probe);
        let target = first
            .sources
            .iter()
            .find(|s| s.state.is_found())
            .unwrap()
            .id
            .clone();
        let report = scan(
            &env,
            &ScanOptions {
                probe: true,
                now_unix: 0,
                selected_ids: vec![target.clone()],
                ..Default::default()
            },
        );
        assert_eq!(report.selection.selected_ids, vec![target.clone()]);
        assert_eq!(
            report.sources.iter().filter(|s| s.selected).count(),
            1,
            "只有被勾选的那条为 true"
        );
    }

    #[test]
    fn manual_selection_appears_as_its_own_source() {
        let env = rich_fake().dir("D:/MyOwnLibrary", 30);
        let report = scan(
            &env,
            &ScanOptions {
                probe: false,
                now_unix: 0,
                manual: vec![ManualSelection {
                    platform: Platform::Netease,
                    kind: SlotKind::DownloadDir,
                    path: "D:/MyOwnLibrary".into(),
                }],
                ..Default::default()
            },
        );
        let manual = report
            .sources
            .iter()
            .find(|s| s.basis == Basis::ManualSelection)
            .expect("手动选择应出现在来源列表里");
        assert_eq!(manual.state, State::Found);
        assert_eq!(manual.path.as_deref(), Some("D:/MyOwnLibrary"));
    }

    #[test]
    fn duplicate_bounded_probe_hits_get_distinct_ids() {
        let env = rich_fake().dir("D:/网易云音乐", 3);
        let report = scan(
            &env,
            &ScanOptions {
                probe: true,
                now_unix: 0,
                ..Default::default()
            },
        );
        let ids: Vec<&str> = report
            .sources
            .iter()
            .filter(|s| s.kind == SlotKind::DownloadDir && s.basis == Basis::BoundedProbe)
            .map(|s| s.id.as_str())
            .collect();
        let unique: std::collections::BTreeSet<&&str> = ids.iter().collect();
        assert_eq!(ids.len(), unique.len(), "id 必须唯一：{ids:?}");
    }

    #[test]
    fn report_json_never_claims_audio_quality() {
        let env = rich_fake();
        let report = scan(
            &env,
            &ScanOptions {
                probe: true,
                now_unix: 0,
                ..Default::default()
            },
        );
        let json = report.to_json_pretty();
        for banned in [
            "无损", "有损", "320kbps", "Hi-Res", "hi_res", "bitrate", "码率",
        ] {
            assert!(!json.contains(banned), "发现报告不得出现质量结论：{banned}");
        }
        assert!(json.contains("音质未检查"));
        assert!(json.contains("\"checked\": false"));
    }
}
