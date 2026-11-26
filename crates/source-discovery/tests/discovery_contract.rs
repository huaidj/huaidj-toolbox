//! 契约测试：一台「仿真真机」上，六类失败原因与多来源并列展示必须同时成立。
//!
//! 用假环境构造（离线可复现），真机只读证据在同名报告中单独给出。

use huaidj_source_discovery::env::{DriveKind, FakeEnv, Hive};
use huaidj_source_discovery::model::{Basis, Platform, SlotKind, State, STATUS_FOUND};
use huaidj_source_discovery::{scan, ManualSelection, ScanOptions};

fn join(root: &str, rel: &str) -> String {
    format!("{}/{}", root.trim_end_matches('/'), rel)
}

const APPDATA: &str = "C:/Users/dj/AppData/Roaming";
const LOCALAPPDATA: &str = "C:/Users/dj/AppData/Local";
const PROFILE: &str = "C:/Users/dj";

/// 一台装了 rekordbox + 网易云、没装酷狗/QQ 音乐、D 盘有下载目录的机器。
fn simulated_host() -> FakeEnv {
    let settings = join(&join(APPDATA, "Pioneer/rekordbox6"), "rekordbox3.settings");
    let lib = join(APPDATA, "Pioneer/rekordbox");
    let netease = join(&join(LOCALAPPDATA, "Netease"), "CloudMusic");
    FakeEnv::windows_like()
        .var("APPDATA", APPDATA)
        .var("LOCALAPPDATA", LOCALAPPDATA)
        .var("USERPROFILE", PROFILE)
        .var("ProgramFiles", "C:/Program Files")
        .drive('D', DriveKind::Fixed)
        // 系统登记的下载目录被拒绝访问；音乐目录是空的。
        .reg(
            Hive::CurrentUser,
            huaidj_source_discovery::platforms::USER_SHELL_FOLDERS,
            "Downloads",
            "C:/Users/dj/Downloads",
            false,
        )
        .dir_err(
            "C:/Users/dj/Downloads",
            huaidj_source_discovery::env::ProbeError::AccessDenied,
        )
        .reg(
            Hive::CurrentUser,
            huaidj_source_discovery::platforms::USER_SHELL_FOLDERS,
            "My Music",
            "C:/Users/dj/Music",
            false,
        )
        .dir("C:/Users/dj/Music", 0)
        // rekordbox：曲库在，Pioneer 目录已过期（配置里写的路径没了）。
        .text(
            &settings,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PROPERTIES>
  <VALUE name="pioneerDirectory" val="C:/Gone/Pioneer"/>
  <VALUE name="masterDbDirectory" val="C:/Users/dj/AppData/Roaming/Pioneer/rekordbox"/>
</PROPERTIES>"#,
        )
        .dir(&lib, 12)
        .file(&join(&lib, "master.db"))
        .dir(APPDATA, 12)
        .names(APPDATA, &["Pioneer", "KuGou9", "SomeUnrelatedApp"])
        // 网易云：配置/安装/缓存目录都在，下载目录只在 D 盘。
        .dir(&netease, 20)
        .dir(&join(&netease, "Cache"), 5)
        .file(&join(&join(&netease, "Library"), "library.dat"))
        .dir("C:/Program Files/NetEase/CloudMusic", 40)
        .dir("D:/CloudMusic", 621)
        .dir(LOCALAPPDATA, 8)
        .names(LOCALAPPDATA, &["Netease"])
        // 本机有别的腾讯组件，但没有 QQ 音乐。
        .reg_subkeys(
            Hive::CurrentUser,
            "Software\\Tencent",
            &["WeChat", "Weixin"],
        )
}

fn report() -> huaidj_source_discovery::DiscoveryReport {
    let env = simulated_host();
    scan(
        &env,
        &ScanOptions {
            probe: true,
            manual: vec![ManualSelection {
                platform: Platform::KuGou,
                kind: SlotKind::DownloadDir,
                path: "G:/DJLibrary".into(),
            }],
            selected_ids: Vec::new(),
            now_unix: 1_770_000_000,
        },
    )
}

#[test]
fn shows_every_source_kind_separately() {
    let r = report();
    for kind in SlotKind::ALL {
        assert!(
            r.sources.iter().any(|s| s.kind == kind),
            "缺少用途分类 {kind:?}"
        );
    }
    let found_paths: Vec<&str> = r
        .sources
        .iter()
        .filter(|s| s.state == State::Found)
        .filter_map(|s| s.path.as_deref())
        .collect();
    assert!(found_paths.contains(&"C:/Users/dj/AppData/Roaming/Pioneer/rekordbox"));
    assert!(found_paths.contains(&"D:/CloudMusic"));
}

#[test]
fn distinguishes_all_failure_reasons() {
    let r = report();
    let states: Vec<State> = r.sources.iter().map(|s| s.state).collect();
    for expected in State::ALL_FAILURES {
        assert!(
            states.contains(&expected),
            "这台仿真机器上应覆盖失败原因 {expected:?}；实际：{states:?}"
        );
    }
    // 失败原因在文本上也是分开的，不是笼统「没找到」
    let text = huaidj_source_discovery::cli::render_text(&r);
    for label in [
        "配置过期",
        "磁盘离线",
        "无权限",
        "目录为空",
        "版本不支持",
        "没有配置",
    ] {
        assert!(text.contains(label), "文本输出缺少失败原因：{label}");
    }
}

#[test]
fn never_selects_by_default_and_quality_stays_unchecked() {
    let r = report();
    assert!(r.sources.iter().all(|s| !s.selected));
    assert!(r.selection.selected_ids.is_empty());
    assert_eq!(r.selection.default, "none");
    assert_eq!(r.status_line, STATUS_FOUND);
    assert!(!r.quality.checked);
    assert_eq!(r.quality.state, "unchecked");
}

#[test]
fn scope_stays_bounded_and_declared() {
    let r = report();
    let scope = &r.scan_scope;
    assert_eq!(scope.probe_mode, "bounded_probe");
    assert_eq!(scope.recursion_depth, 1);
    assert_eq!(scope.registry_access, "read_only");
    assert!(!scope.registry_writes && !scope.elevation && !scope.network && !scope.full_disk_scan);
    assert_eq!(scope.max_probe_paths, 26 * scope.probe_names.len());
    assert!(r.host.drive_letters_checked <= scope.max_probe_paths);
    assert!(
        scope.notes.iter().any(|n| n.contains("不默认全选")),
        "范围声明必须写清不默认全选"
    );
    // 探测只发生在「盘根 + 固定名称」上：报告的每条探测来源都能对上一个固定名称
    for s in r.sources.iter().filter(|s| s.basis == Basis::BoundedProbe) {
        if let Some(p) = &s.path {
            let name = p.rsplit('/').next().unwrap_or("");
            assert!(
                scope.probe_names.contains(&name)
                    || s.kind == SlotKind::ConfigDir
                    || s.kind == SlotKind::LibraryDatabase
                    || s.kind == SlotKind::DownloadDir && name == "Downloads",
                "探测来源 {p} 不在固定名称表里"
            );
        }
    }
}

#[test]
fn report_ids_are_unique_and_evidence_is_specific() {
    let r = report();
    let mut ids: Vec<&str> = r.sources.iter().map(|s| s.id.as_str()).collect();
    ids.sort_unstable();
    let before = ids.len();
    ids.dedup();
    assert_eq!(before, ids.len(), "来源 ID 必须唯一");

    for s in &r.sources {
        assert!(!s.evidence.is_empty(), "{} 缺少依据说明", s.id);
        assert!(!s.detail.is_empty(), "{} 缺少说明", s.id);
        if !s.state.is_found() {
            assert_eq!(s.next_actions, vec!["重新检测", "手动选择"]);
        }
    }
}

#[test]
fn json_contract_has_stable_keys() {
    let r = report();
    let v: serde_json::Value = serde_json::from_str(&r.to_json_pretty()).unwrap();
    assert_eq!(v["schema"], "mixtape.source-discovery.v1");
    for key in [
        "schema",
        "module_version",
        "generated_unix",
        "host",
        "scan_scope",
        "sources",
        "counts",
        "status_line",
        "quality",
        "selection",
    ] {
        assert!(v.get(key).is_some(), "报告缺少字段 {key}");
    }
    let first = &v["sources"][0];
    for key in [
        "id",
        "platform",
        "kind",
        "basis",
        "hint_source",
        "state",
        "path",
        "evidence",
        "detail",
        "next_actions",
        "entries",
        "entries_truncated",
        "selected",
    ] {
        assert!(first.get(key).is_some(), "来源条目缺少字段 {key}");
    }
    assert_eq!(v["counts"]["total"], r.sources.len());
    assert_eq!(
        v["counts"]["found"].as_u64().unwrap() as usize,
        r.sources.iter().filter(|s| s.state == State::Found).count()
    );
}

#[test]
fn legacy_hints_are_flagged_as_unverified() {
    let r = report();
    let legacy: Vec<&str> = r
        .sources
        .iter()
        .filter(|s| s.hint_source == huaidj_source_discovery::HintSource::LegacyImplementation)
        .map(|s| s.platform.code())
        .collect();
    assert!(legacy.contains(&"kugou"), "酷狗键名必须标为旧实现未核实");
    assert!(
        legacy.contains(&"qqmusic"),
        "QQ 音乐键名必须标为旧实现未核实"
    );
}

#[test]
fn missing_convention_dirs_are_not_reported_as_stale_config() {
    // 真机回归：没装酷狗 / QQ 音乐时，惯例目录不存在必须报「没有配置」，
    // 不能报「配置过期」（那会被用户理解成「以前配过、现在坏了」）。
    let r = report();
    for platform in [Platform::KuGou, Platform::QqMusic] {
        let cfg = r
            .sources
            .iter()
            .find(|s| s.platform == platform && s.kind == SlotKind::ConfigDir)
            .expect("每个平台都应有配置目录候选");
        assert_eq!(
            cfg.state,
            State::NotConfigured,
            "{} 的惯例配置目录不存在 → 应报「没有配置」，实际 {:?}",
            platform.code(),
            cfg.state
        );
        assert!(cfg.detail.contains("按惯例找过"), "{}", cfg.detail);
    }
    // 而配置里**写过**的路径不存在，才是「配置过期」（这里是 rekordbox 的 pioneerDirectory）
    let stale = r
        .sources
        .iter()
        .filter(|s| s.state == State::ConfigStale)
        .collect::<Vec<_>>();
    assert_eq!(stale.len(), 1, "只有配置值指向的路径算过期：{stale:?}");
    assert_eq!(stale[0].path.as_deref(), Some("C:/Gone/Pioneer"));
}

#[test]
fn json_platform_names_match_source_id_prefixes() {
    let r = report();
    let v: serde_json::Value = serde_json::from_str(&r.to_json_pretty()).unwrap();
    for slot in v["sources"].as_array().unwrap() {
        let platform = slot["platform"].as_str().unwrap();
        let id = slot["id"].as_str().unwrap();
        assert!(
            id.starts_with(&format!("{platform}.")),
            "来源 ID {id} 与 platform 字段 {platform} 不一致"
        );
    }
}

#[test]
fn text_output_is_readable_for_djs() {
    let text = huaidj_source_discovery::cli::render_text(&report());
    assert!(text.contains("已找到来源／音质未检查"));
    assert!(text.contains("【rekordbox】"));
    assert!(text.contains("【网易云音乐】"));
    assert!(text.contains("默认不勾选"));
    for banned in ["lossless", "bitrate", "无损", "有损"] {
        assert!(
            !text.to_lowercase().contains(banned),
            "不得出现质量结论：{banned}"
        );
    }
}
