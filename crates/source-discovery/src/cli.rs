//! `HuaiDJSources` 的命令行接口。
//!
//! 只做发现，不转换、不写入音乐库；输出默认到 stdout，`--out` 只写调用者指定的**新文件**。
//!
//! ```text
//! HuaiDJSources [--json] [--out ABS_NEW_FILE] [--no-probe]
//!               [--manual 平台:用途=ABS_PATH]... [--select SLOT_ID]... [--recheck]
//! HuaiDJSources capabilities --json
//! ```
//!
//! 退出码：`0` 找到至少一个来源；`3` 一个都没找到（原因在输出里）；`2` 用法错误。

use crate::{
    env::ProbeEnv, model, scan, ManualSelection, Platform, RealEnv, ScanOptions, SlotKind, VERSION,
};

/// 解析后的命令行参数。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Args {
    pub json: bool,
    pub out: Option<String>,
    pub probe: bool,
    pub manual: Vec<ManualSelection>,
    pub selected_ids: Vec<String>,
    /// `--recheck`：每次运行本来就是重新检测，这个标志只是显式表达用户意图。
    pub recheck: bool,
    pub capabilities: bool,
    pub help: bool,
}

pub const HELP: &str = "HuaiDJSources core 0.1.0-discovery.1
用法：HuaiDJSources [--json] [--out 绝对路径_新文件] [--no-probe]
                    [--manual 平台:用途=绝对路径]... [--select 来源ID]... [--recheck]
      HuaiDJSources capabilities --json

只读发现：按已支持平台读取注册表、平台配置和 rekordbox 配置，解析安装目录、缓存目录、
真实下载目录与曲库位置；多来源并列展示，失败原因分开（配置过期/磁盘离线/无权限/目录为空/
版本不支持/没有配置）。不默认全选、不全盘扫描、不改注册表、不提权、不联网、不写音乐库。
发现成功只报「已找到来源／音质未检查」——质量结论要等完整解码与分析之后。
退出码：0 已找到来源；3 一个都没找到；2 用法错误。";

/// 解析参数（纯函数，便于单测）。
pub fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut args = Args {
        probe: true,
        ..Args::default()
    };
    if argv == ["capabilities", "--json"] {
        args.capabilities = true;
        return Ok(args);
    }
    let mut i = 0usize;
    while i < argv.len() {
        let a = argv[i].as_str();
        match a {
            "--json" => args.json = true,
            "--no-probe" => args.probe = false,
            "--recheck" => args.recheck = true,
            "--help" | "-h" => args.help = true,
            "--out" => {
                i += 1;
                let v = argv.get(i).ok_or("--out 需要一个绝对路径")?;
                args.out = Some(v.clone());
            }
            "--select" => {
                i += 1;
                let v = argv.get(i).ok_or("--select 需要一个来源 ID")?;
                args.selected_ids.push(v.clone());
            }
            "--manual" => {
                i += 1;
                let v = argv.get(i).ok_or("--manual 需要 平台:用途=绝对路径")?;
                args.manual.push(parse_manual(v)?);
            }
            other => return Err(format!("未知参数：{other}")),
        }
        i += 1;
    }
    Ok(args)
}

/// 解析 `平台:用途=绝对路径`。
pub fn parse_manual(raw: &str) -> Result<ManualSelection, String> {
    let (head, path) = raw
        .split_once('=')
        .ok_or_else(|| format!("--manual 需要 平台:用途=绝对路径，收到：{raw}"))?;
    let (platform_code, kind_code) = head
        .split_once(':')
        .ok_or_else(|| format!("--manual 的平台与用途要用冒号分隔，收到：{head}"))?;
    let platform = Platform::ALL
        .into_iter()
        .find(|p| p.code() == platform_code)
        .ok_or_else(|| {
            format!(
                "不认识的平台 {platform_code}（可用：{}）",
                Platform::ALL
                    .iter()
                    .map(|p| p.code())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
    let kind = SlotKind::ALL
        .into_iter()
        .find(|k| k.code() == kind_code)
        .ok_or_else(|| {
            format!(
                "不认识的用途 {kind_code}（可用：{}）",
                SlotKind::ALL
                    .iter()
                    .map(|k| k.code())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
    if path.trim().is_empty() {
        return Err("--manual 的路径不能为空".into());
    }
    Ok(ManualSelection {
        platform,
        kind,
        path: path.trim().to_string(),
    })
}

/// 执行一次发现并渲染输出。返回 `(退出码, stdout 文本)`。
pub fn run(env: &dyn ProbeEnv, args: &Args, now_unix: u64) -> (i32, String) {
    if args.capabilities {
        return (
            0,
            serde_json::to_string_pretty(&capabilities()).expect("capabilities 序列化不会失败"),
        );
    }
    if args.help {
        return (0, HELP.to_string());
    }
    let report = scan(
        env,
        &ScanOptions {
            probe: args.probe,
            manual: args.manual.clone(),
            selected_ids: args.selected_ids.clone(),
            now_unix,
        },
    );

    let mut out = if args.json {
        report.to_json_pretty()
    } else {
        render_text(&report)
    };

    if let Some(path) = &args.out {
        match crate::out::write_new_file(path, &report.to_json_pretty()) {
            Ok(()) => out.push_str(&format!("\n（报告已写入新文件：{path}）")),
            Err(e) => return (1, format!("{out}\n错误：{e}")),
        }
    }

    let code = if report.counts.found > 0 { 0 } else { 3 };
    (code, out)
}

/// 机器可读能力声明（与其它工具的 `capabilities --json` 保持同一风格）。
pub fn capabilities() -> serde_json::Value {
    serde_json::json!({
        "schema": "mixtape.source-discovery-capabilities.v1",
        "module_version": VERSION,
        "commands": [
            "sources [--json] [--out ABS_NEW_FILE] [--no-probe] [--manual PLATFORM:KIND=ABS_PATH] [--select SLOT_ID]",
            "sources capabilities --json",
        ],
        "platforms": Platform::ALL.iter().map(|p| p.code()).collect::<Vec<_>>(),
        "slot_kinds": SlotKind::ALL.iter().map(|k| k.code()).collect::<Vec<_>>(),
        "failure_reasons": model::State::ALL_FAILURES
            .iter()
            .map(|s| s.code())
            .collect::<Vec<_>>(),
        "read_only": true,
        "registry_writes": false,
        "elevation": false,
        "network": false,
        "full_disk_scan": false,
        "recursion_depth": 1,
        "default_selection": "none",
        "quality_claims": false,
    })
}

/// 人读的中文输出（给普通 DJ 看的；术语都换成日常说法）。
pub fn render_text(report: &model::DiscoveryReport) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "来源发现（core {}），{}：\n",
        report.module_version, report.status_line
    ));
    s.push_str(&format!(
        "共 {} 条候选：找到 {}，未找到 {}。{}\n",
        report.counts.total, report.counts.found, report.counts.failed, report.quality.note
    ));
    s.push_str(&format!(
        "检查范围：注册表只读；{}；不全盘扫描；不改注册表、不提权、不联网。\n",
        if report.scan_scope.probe_mode == "bounded_probe" {
            "有限探测＝盘根与配置根各看一层（不递归）".to_string()
        } else {
            "本次只读注册表与配置（未做盘根探测）".to_string()
        }
    ));
    s.push_str(&format!(
        "本次范围：默认不勾选（{}）；要选哪几条，用 --select 来源ID。\n",
        report.selection.default
    ));

    for platform in Platform::ALL {
        let slots: Vec<&model::SourceSlot> = report
            .sources
            .iter()
            .filter(|s| s.platform == platform)
            .collect();
        if slots.is_empty() {
            continue;
        }
        s.push_str(&format!("\n【{}】\n", platform.label_zh()));
        for slot in slots {
            let mark = if slot.state.is_found() { "✔" } else { "✖" };
            let selected = if slot.selected { "（已选）" } else { "" };
            s.push_str(&format!(
                "  {mark} {}{} · 依据：{}（{}）\n",
                slot.kind.label_zh(),
                selected,
                slot.basis.label_zh(),
                slot.hint_source.label_zh()
            ));
            if let Some(p) = &slot.path {
                let extra = match slot.entries {
                    Some(n) if slot.entries_truncated => format!("（一级条目 ≥{n}）"),
                    Some(n) => format!("（一级条目 {n}）"),
                    None => String::new(),
                };
                s.push_str(&format!("      路径：{p}{extra}\n"));
            }
            s.push_str(&format!(
                "      状态：{}——{}\n",
                slot.state.label_zh(),
                slot.detail
            ));
            s.push_str(&format!("      出处：{}\n", slot.evidence));
            if !slot.next_actions.is_empty() {
                s.push_str(&format!(
                    "      下一步：{}\n",
                    slot.next_actions.join(" / ")
                ));
            }
            s.push_str(&format!("      来源ID：{}\n", slot.id));
        }
    }
    s
}

/// 进程入口（`main.rs` 调用）。`SystemTime` 只用来打时间戳，不参与判定。
pub fn main_entry() -> i32 {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match parse_args(&argv) {
        Ok(args) => {
            let (code, text) = run(&RealEnv, &args, now);
            println!("{text}");
            code
        }
        Err(e) => {
            eprintln!("用法错误：{e}\n\n{HELP}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{DriveKind, FakeEnv, Hive};

    #[test]
    fn parses_manual_platform_and_kind() {
        let m = parse_manual("netease_cloudmusic:download_dir=D:/CloudMusic").unwrap();
        assert_eq!(m.platform, Platform::Netease);
        assert_eq!(m.kind, SlotKind::DownloadDir);
        assert_eq!(m.path, "D:/CloudMusic");
    }

    #[test]
    fn rejects_unknown_platform_kind_and_missing_equals() {
        assert!(parse_manual("nope:download_dir=D:/x").is_err());
        assert!(parse_manual("netease_cloudmusic:nope=D:/x").is_err());
        assert!(parse_manual("netease_cloudmusic:download_dir").is_err());
    }

    #[test]
    fn parse_args_defaults_to_probing_and_no_selection() {
        let args = parse_args(&["--json".to_string()]).unwrap();
        assert!(args.json);
        assert!(args.probe);
        assert!(args.selected_ids.is_empty(), "不得默认勾选");
        assert!(parse_args(&["--no-probe".to_string()]).unwrap().probe == false);
    }

    #[test]
    fn unknown_flag_is_a_usage_error() {
        assert!(parse_args(&["--sudo".to_string()]).is_err());
    }

    fn simple_env() -> FakeEnv {
        FakeEnv::windows_like()
            .var("USERPROFILE", "C:/Users/example")
            .var("APPDATA", "C:/Users/example/AppData/Roaming")
            .var("LOCALAPPDATA", "C:/Users/example/AppData/Local")
            .dir("C:/Users/example", 5)
            .reg(
                Hive::CurrentUser,
                crate::platforms::USER_SHELL_FOLDERS,
                "Downloads",
                "C:/Users/example/Downloads",
                false,
            )
            .dir("C:/Users/example/Downloads", 3)
            .drive('D', DriveKind::Fixed)
            .dir("D:/CloudMusic", 621)
    }

    #[test]
    fn text_output_never_claims_quality_and_lists_next_steps() {
        let env = simple_env();
        let (code, text) = run(&env, &parse_args(&["--no-probe".to_string()]).unwrap(), 0);
        assert_eq!(code, 0, "至少找到一个来源");
        assert!(text.contains("已找到来源／音质未检查"));
        for banned in ["无损", "有损", "320kbps", "Hi-Res"] {
            assert!(!text.contains(banned), "文本输出不得给质量结论：{banned}");
        }
        assert!(text.contains("重新检测 / 手动选择"));
        assert!(text.contains("默认不勾选"));
    }

    #[test]
    fn exit_code_three_when_nothing_found() {
        let env = FakeEnv::windows_like()
            .var("USERPROFILE", "C:/Users/example")
            .var("APPDATA", "C:/Users/example/AppData/Roaming")
            .var("LOCALAPPDATA", "C:/Users/example/AppData/Local");
        let (code, text) = run(&env, &parse_args(&["--no-probe".to_string()]).unwrap(), 0);
        assert_eq!(code, 3);
        assert!(text.contains("未找到可用来源"));
    }

    #[test]
    fn capabilities_declares_read_only_and_no_default_selection() {
        let caps = capabilities();
        assert_eq!(caps["read_only"], serde_json::json!(true));
        assert_eq!(caps["registry_writes"], serde_json::json!(false));
        assert_eq!(caps["elevation"], serde_json::json!(false));
        assert_eq!(caps["full_disk_scan"], serde_json::json!(false));
        assert_eq!(caps["default_selection"], serde_json::json!("none"));
        assert_eq!(caps["quality_claims"], serde_json::json!(false));
        let reasons: Vec<&str> = caps["failure_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for r in [
            "config_stale",
            "disk_offline",
            "permission_denied",
            "directory_empty",
            "unsupported_version",
        ] {
            assert!(reasons.contains(&r), "能力声明缺失败原因 {r}");
        }
    }

    #[test]
    fn json_output_is_valid_and_carries_scope() {
        let env = simple_env();
        let (_, text) = run(&env, &parse_args(&["--json".to_string()]).unwrap(), 0);
        let v: serde_json::Value = serde_json::from_str(&text).expect("必须是合法 JSON");
        assert_eq!(v["scan_scope"]["registry_access"], "read_only");
        assert_eq!(v["quality"]["checked"], false);
        assert_eq!(v["selection"]["default"], "none");
        assert!(v["sources"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["selected"] == false));
    }
}
