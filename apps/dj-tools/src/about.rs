// SPDX-License-Identifier: GPL-3.0-or-later
//! 「关于」页的数据层：构建指纹、随包资源版本、脱敏诊断与「检查更新」。
//!
//! 边界（E2/E3 契约 + 本轮硬约束）：
//! - 只读：算当前进程可执行文件校验值、读运行数据目录名、调用 `huaidj-update-core`
//!   的 `check`；不下载、不安装、不写数据库、不联网；
//! - 绝不静默更新：检查只能由用户点按钮触发（脚本里没有自动检查），
//!   `auto_check` 恒为 `false`；
//! - 检查更新失败不是错误：未配置更新源时返回白话说明（离线安装是合法路径），
//!   界面照常显示，不进错误出口。
use huaidj_update_core::keyring::Keyring;
use huaidj_update_core::pipeline::{self, Options};
use huaidj_update_core::source;
use huaidj_update_core::version::Version;
use serde_json::{json, Value};
use std::path::Path;

/// 产品展示名（与 `Tool::Toolbox::title()` 相同口径）。
pub const PRODUCT: &str = "坏DJ工具箱";
/// 本地更新源环境变量：设置后指向「官方更新包」目录或清单文件。
/// 不设置 = `not_configured`（离线安装，本机不联网）。
pub const UPDATE_SOURCE_ENV: &str = "HUAIDJ_UPDATE_SOURCE";
/// 分类模型短信息（修订号登记在 `crates/style-classifier/src/lib.rs::REVISION`，
/// 由单元测试核对，避免这里成为第二份手写事实）。
pub const MODEL_REVISION: &str = "laion/larger_clap_music@a0b4534a";
/// 扫描器指纹（登记在 `crates/audio-prepare` 的能力 JSON 里，同样由测试核对）。
pub const SCANNER_VERSION: &str = "0.3.5-formats.2";

/// 版本号的唯一来源（与 `legal.version` 同源）。
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// 构建期注入的指纹：git 短哈希 + 构建时间（UTC）。
pub fn build() -> Value {
    json!({
        "git_short": env!("HUAIDJ_GIT_SHORT"),
        "built_at": env!("HUAIDJ_BUILT_AT"),
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
        "target": env!("HUAIDJ_TARGET"),
    })
}

/// 随包资源的短信息（E2-5）：模型修订号 / 词表版本 / 扫描器指纹。
pub fn resources() -> Value {
    json!({
        "style_model": MODEL_REVISION,
        "style_labels": huaidj_style_classifier::taxonomy::TAXONOMY_NAME,
        "scanner": SCANNER_VERSION,
    })
}

/// 更新入口的现状（E3）：默认离线、渠道 stable、不提供自动检查。
pub fn updates() -> Value {
    let configured = update_source().is_some();
    json!({
        "source": if configured { "configured_local" } else { "not_configured" },
        "channel": "stable",
        "auto_check": false,
        "network": false,
    })
}

/// 环境里配置的本地更新源（目录或清单文件）；未配置返回 `None`。
pub fn update_source() -> Option<String> {
    std::env::var(UPDATE_SOURCE_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 「关于」页的运行期字段：当前 EXE 的校验值与字节数、脱敏后的位置、诊断正文。
/// 每个窗口只算一次；调用方（`Action::About`）把结果缓存进视图。
pub fn runtime(exe: &Path, log_dir: &Path, key_loaded: bool) -> Result<Value, String> {
    let (sha256, bytes) = huaidj_update_core::sha256::hash_file_with_size(exe).map_err(|e| e.to_string())?;
    let update_state = updates();
    let diagnostics = diagnostics(exe, log_dir, key_loaded, &update_state, &sha256);
    Ok(json!({
        "schema": "mixtape.dj-about.v1",
        "product": PRODUCT,
        "version": version(),
        "build": build(),
        "exe": {
            "name": exe.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
            "path_display": mask_user_path(&exe.to_string_lossy()),
            "sha256": sha256,
            "bytes": bytes,
        },
        "logs": { "dir_display": mask_user_path(&log_dir.to_string_lossy()) },
        "resources": resources(),
        "updates": update_state,
        "diagnostics": diagnostics,
    }))
}

/// 「检查更新」：调用 `huaidj-update-core` 的 check，把结果整理成界面可直接显示的形状。
///
/// 返回的 `status` 只有四类：`update_available` / `already_up_to_date` /
/// `not_configured` / `refused`；后两类都带白话 `message_zh` 与 `exit_code`，
/// 由界面原样显示，**不**进错误出口。函数本身不下载、不安装、不联网。
pub fn check_updates(current: &str, keyring: Option<Keyring>, checked_at: &str) -> Value {
    check_updates_with(current, update_source().as_deref(), keyring, checked_at)
}

/// 同上，但更新源显式传入（测试用它覆盖「已配置本地源」分支）。
pub fn check_updates_with(current: &str, source_spec: Option<&str>, keyring: Option<Keyring>, checked_at: &str) -> Value {
    let configured = source_spec.map(str::trim).filter(|value| !value.is_empty());
    let base = |status: &str, kind: &str, exit_code: i32, message_zh: String| {
        json!({
            "status": status,
            "kind": kind,
            "exit_code": exit_code,
            "message_zh": message_zh,
            "current_version": current,
            "source": if configured.is_some() { "configured_local" } else { "not_configured" },
            "update_source": if configured.is_some() { "local" } else { "not_configured" },
            "checked_at": checked_at,
            "auto": false,
        })
    };
    let mut options = match Version::parse(current) {
        Ok(parsed) => Options::new(parsed),
        Err(error) => {
            return base(
                "version_unreadable",
                "current_version_unreadable",
                20,
                format!("当前版本号「{current}」无法解析（{error}），检查更新没有开始。"),
            );
        }
    };
    options.source = source::parse_source(configured);
    options.channel = Some(huaidj_update_core::manifest::Channel::Stable);
    options.keyring = keyring;
    options.deep = false;
    match pipeline::check(&options) {
        Ok(report) => {
            let mut value = base("ok", "ok", report.exit_code, report.summary_zh.clone());
            value["status"] = json!(report.status);
            value["available_version"] = json!(report.available_version);
            value["channel"] = json!(report.channel);
            value["key_id"] = json!(report.signature_key_id);
            value["assets"] = json!(report.assets.len());
            value["published_at"] = json!(report.published_at);
            value["network_request_sent"] = json!(false);
            value
        }
        Err(failure) => {
            let status = if failure.exit_code == pipeline::exit::SOURCE_UNAVAILABLE {
                "not_configured"
            } else {
                "refused"
            };
            let mut value = base(status, failure.kind, failure.exit_code, failure.message_zh);
            value["network_request_sent"] = json!(false);
            value
        }
    }
}

/// 脱敏：把用户主页相关前缀换成环境变量占位符，绝不带上用户名原文。
pub fn mask_user_path(text: &str) -> String {
    let mut out = text.to_string();
    for (var, placeholder) in [
        ("USERPROFILE", "%USERPROFILE%"),
        ("LOCALAPPDATA", "%LOCALAPPDATA%"),
        ("APPDATA", "%APPDATA%"),
        ("TEMP", "%TEMP%"),
    ] {
        if let Ok(value) = std::env::var(var) {
            let value = value.trim_end_matches(['\\', '/']);
            if value.len() >= 4 {
                out = out.replace(value, placeholder);
                out = out.replace(&value.replace('\\', "/"), placeholder);
            }
        }
    }
    if let Ok(user) = std::env::var("USERNAME") {
        if user.len() >= 2 {
            out = out.replace(&format!("\\Users\\{user}"), "\\Users\\%USERNAME%");
            out = out.replace(&format!("/Users/{user}"), "/Users/%USERNAME%");
        }
    }
    out
}

/// 「复制诊断信息」的正文：只有版本/指纹/资源版本/位置（脱敏），
/// 不含曲目清单、密钥内容、登录资料或任何凭据。
pub fn diagnostics(exe_path: &Path, log_dir: &Path, key_loaded: bool, update_state: &Value, sha256: &str) -> String {
    let build = build();
    let resources = resources();
    let file = exe_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "（无法读取）".into());
    let dir = exe_path
        .parent()
        .map(|dir| mask_user_path(&dir.to_string_lossy()))
        .unwrap_or_else(|| "（无法读取）".into());
    let source = update_state["source"].as_str().unwrap_or("not_configured");
    format!(
        "坏DJ工具箱 诊断信息（已脱敏）\n\
         产品：{PRODUCT}\n\
         版本：{}\n\
         构建：git {} · {} · {}/{}\n\
         程序文件：{}\n\
         程序文件校验值：{}\n\
         程序所在位置：{}\n\
         运行数据与日志位置：{}\n\
         资源版本：分类模型 {} · 词表 {} · 扫描器 {}\n\
         更新源：{}（本工具不联网更新；离线安装是正常路径）\n\
         歌曲密钥：{}\n\
         说明：这份信息不含曲目清单、密钥内容、登录资料或任何凭据。",
        version(),
        build["git_short"].as_str().unwrap_or("unknown"),
        build["built_at"].as_str().unwrap_or("unknown"),
        build["profile"].as_str().unwrap_or("unknown"),
        build["target"].as_str().unwrap_or("unknown"),
        file,
        sha256,
        dir,
        mask_user_path(&log_dir.to_string_lossy()),
        resources["style_model"].as_str().unwrap_or("unknown"),
        resources["style_labels"].as_str().unwrap_or("unknown"),
        resources["scanner"].as_str().unwrap_or("unknown"),
        source,
        if key_loaded { "本次已提供（只报有无，不包含密钥内容）" } else { "本次未提供" },
    )
}
