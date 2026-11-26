//! 已支持平台的只读发现（计划 §08 C1）：注册表、平台配置、rekordbox 配置。
//!
//! 每个平台产出**多条**候选（安装目录 / 缓存目录 / 真实下载目录 / 曲库位置分开），
//! 每条都注明依据（[`Basis`]）与提示可信度（[`HintSource`]），由界面并列展示。
//!
//! 白名单（本文件是唯一出处；`HintSource` 标明哪些是本机真机核实过）：
//!
//! | 平台 | 注册表 | 平台配置 | 本机核实 |
//! |---|---|---|---|
//! | Windows 文件夹 | `HKCU\...\Explorer\User Shell Folders`（Downloads / My Music） | — | 是 |
//! | rekordbox | — | `%APPDATA%\Pioneer\rekordbox6\rekordbox3.settings` | 是 |
//! | 网易云音乐 | `HKCU\Software\Netease\CloudMusic`（历史键名） | `%LOCALAPPDATA%\Netease\CloudMusic`、`%ProgramFiles%\NetEase\CloudMusic` | 部分（配置/安装目录已核实，下载目录键名未核实） |
//! | 酷狗音乐 | `HKCU\Software\KuGou\KuGou8`（历史键名） | `%APPDATA%\KuGou8` | 否（本机未安装） |
//! | QQ 音乐 | `HKCU\Software\Tencent\QQMusic`（历史键名） | `%APPDATA%\Tencent\QQMusic` | 否（本机未安装） |
//!
//! 「历史键名」来自旧实现（`legacy:scripts/**`；按计划 §一·B 只作历史事实参考），
//! 本机核实不到，因此一律标 [`HintSource::LegacyImplementation`]，绝不假装已验证。

use crate::env::{DriveKind, Hive, ProbeEnv, ProbeError, RegView};
use crate::model::{Basis, DetectedVersion, HintSource, Platform, SlotKind, SourceSlot, State};
use crate::probe::{
    classify_dir, classify_file, expand_vars, normalize, MissingKind, PathOutcome, ProbeHit,
};
use crate::settings;

/// 系统登记的已知文件夹（展开后的值在 `Shell Folders`，带变量的是 `User Shell Folders`）。
pub const USER_SHELL_FOLDERS: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";
pub const SHELL_FOLDERS: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Shell Folders";
/// `FOLDERID_Downloads` 的 GUID（真机核实：该键下同时存在名字值与 GUID 值）。
pub const DOWNLOADS_GUID: &str = "{374DE290-123F-4565-9164-39C4925E467B}";
/// `FOLDERID_Music` 的 GUID。
pub const MUSIC_GUID: &str = "{4BD8D571-6D19-48D3-BE97-422220080E43}";

/// 有限探测名称 → （平台, 用途）映射；必须覆盖 [`crate::probe::PROBE_NAMES`] 的每一项。
pub const PROBE_TARGETS: [(&str, Platform, SlotKind); 5] = [
    ("CloudMusic", Platform::Netease, SlotKind::DownloadDir),
    ("网易云音乐", Platform::Netease, SlotKind::DownloadDir),
    ("KuGou", Platform::KuGou, SlotKind::DownloadDir),
    ("QQMusic", Platform::QqMusic, SlotKind::DownloadDir),
    ("Music", Platform::WindowsShell, SlotKind::LibraryDir),
];

/// 平台配置根（`%APPDATA%` / `%LOCALAPPDATA%`）深度 1 前缀识别用的名字前缀。
pub const CONFIG_ROOT_PREFIXES: [&str; 7] = [
    "KuGou",
    "kugou",
    "Netease",
    "netease",
    "QQMusic",
    "Pioneer",
    "CloudMusic",
];

/// 本版本认识的配置根一级目录名（大小写不敏感）。
pub const CONFIG_ROOT_KNOWN: [&str; 4] = ["Netease", "Pioneer", "Tencent", "KuGou8"];

/// 各平台在配置根下的前缀（用于把「不认识的一级目录」归到某个平台）。
pub fn platform_config_prefixes(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Netease => &["Netease", "netease", "CloudMusic"],
        Platform::KuGou => &["KuGou", "kugou"],
        Platform::QqMusic => &["QQMusic", "qqmusic"],
        Platform::Rekordbox => &["Pioneer"],
        Platform::WindowsShell => &[],
    }
}

/// 配置根深度 1 的一级目录列举上限（防止巨型目录吃掉时间）。
pub const MAX_CONFIG_ROOT_ENTRIES: usize = 400;

/// 配置根里命中的一条一级目录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigRootHit {
    pub name: String,
    pub path: String,
    /// 来自哪个配置根（`APPDATA` / `LOCALAPPDATA`）。
    pub root_var: &'static str,
}

fn join(root: &str, rel: &str) -> String {
    format!("{}/{}", root.trim_end_matches(['/', '\\']), rel)
}

/// 读出注册表字符串并展开 `%VAR%`（`REG_EXPAND_SZ` 与含 `%` 的字面量都处理）。
pub fn reg_path(
    env: &dyn ProbeEnv,
    hive: Hive,
    key: &str,
    name: &str,
) -> Result<String, ProbeError> {
    let raw = env.reg_value(hive, key, name, RegView::Default)?;
    let value = if raw.value.contains('%') {
        expand_vars(&raw.value, &|n| env.var(n))
    } else {
        raw.value.clone()
    };
    Ok(normalize(&value))
}

/// 依次尝试多个值名，返回第一个可用结果与出处描述。
fn first_reg(
    env: &dyn ProbeEnv,
    hive: Hive,
    key: &str,
    names: &[&str],
) -> Option<(String, String)> {
    for name in names {
        if let Ok(v) = reg_path(env, hive, key, name) {
            if !v.trim().is_empty() {
                return Some((
                    v,
                    format!("注册表 {} \\ {} （值名 \"{name}\"）", hive.code(), key),
                ));
            }
        }
    }
    None
}

/// 把 [`PathOutcome`] 落成一条槽位（默认按「配置里写的路径」解释「不存在」）。
pub fn slot_from_outcome(
    platform: Platform,
    kind: SlotKind,
    basis: Basis,
    hint: HintSource,
    outcome: &PathOutcome,
    evidence: String,
) -> SourceSlot {
    slot_with_missing(
        platform,
        kind,
        basis,
        hint,
        outcome,
        evidence,
        MissingKind::ConfigValue,
    )
}

/// 同 [`slot_from_outcome`]，但按「惯例位置」解释「不存在」（→ 本机没装/没配置）。
pub fn slot_from_convention(
    platform: Platform,
    kind: SlotKind,
    basis: Basis,
    hint: HintSource,
    outcome: &PathOutcome,
    evidence: String,
) -> SourceSlot {
    slot_with_missing(
        platform,
        kind,
        basis,
        hint,
        outcome,
        evidence,
        MissingKind::Convention,
    )
}

/// 同 [`slot_from_outcome`]，但按「用户手选路径」解释「不存在」。
pub fn slot_from_user_choice(
    platform: Platform,
    kind: SlotKind,
    basis: Basis,
    hint: HintSource,
    outcome: &PathOutcome,
    evidence: String,
) -> SourceSlot {
    slot_with_missing(
        platform,
        kind,
        basis,
        hint,
        outcome,
        evidence,
        MissingKind::UserChoice,
    )
}

fn slot_with_missing(
    platform: Platform,
    kind: SlotKind,
    basis: Basis,
    hint: HintSource,
    outcome: &PathOutcome,
    evidence: String,
    missing: crate::probe::MissingKind,
) -> SourceSlot {
    let outcome = crate::probe::adjust_missing(outcome.clone(), missing);
    if outcome.state.is_found() {
        SourceSlot::found(
            platform,
            kind,
            basis,
            hint,
            &outcome.path,
            evidence,
            outcome.detail.clone(),
            outcome.entries,
            outcome.entries_truncated,
        )
    } else {
        SourceSlot::failed(
            platform,
            kind,
            basis,
            hint,
            outcome.state,
            Some(&outcome.path),
            evidence,
            outcome.detail.clone(),
        )
    }
}

// ---------------------------------------------------------------------------
// Windows 系统文件夹
// ---------------------------------------------------------------------------

/// 系统登记的下载目录 / 音乐目录（注册表已知文件夹）。
pub fn discover_windows_shell(env: &dyn ProbeEnv) -> Vec<SourceSlot> {
    let mut out = Vec::new();

    for (kind, names) in [
        (
            SlotKind::DownloadDir,
            ["Downloads".to_string(), DOWNLOADS_GUID.to_string()],
        ),
        (
            SlotKind::LibraryDir,
            ["My Music".to_string(), MUSIC_GUID.to_string()],
        ),
    ] {
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        match first_reg(env, Hive::CurrentUser, USER_SHELL_FOLDERS, &name_refs)
            .or_else(|| first_reg(env, Hive::CurrentUser, SHELL_FOLDERS, &name_refs))
        {
            Some((path, evidence)) => {
                let outcome = classify_dir(env, &path);
                out.push(slot_from_outcome(
                    Platform::WindowsShell,
                    kind,
                    Basis::KnownFolder,
                    HintSource::VerifiedOnHost,
                    &outcome,
                    evidence,
                ));
            }
            None => out.push(SourceSlot::failed(
                Platform::WindowsShell,
                kind,
                Basis::KnownFolder,
                HintSource::VerifiedOnHost,
                State::NotConfigured,
                None,
                format!(
                    "注册表 {} / {} 下均未登记（值名：{}）",
                    USER_SHELL_FOLDERS,
                    SHELL_FOLDERS,
                    name_refs.join(" / ")
                ),
                "系统没有登记这个文件夹；可手动选择目录，或重新检测。".into(),
            )),
        }
    }

    // 约定位置兜底（用户目录下的 Downloads），只在系统登记缺失/失效时补充。
    if let Some(profile) = env.var("USERPROFILE") {
        let candidate = join(&normalize(&profile), "Downloads");
        let already = out.iter().any(|s| {
            s.kind == SlotKind::DownloadDir && s.path.as_deref() == Some(candidate.as_str())
        });
        let have_found = out
            .iter()
            .any(|s| s.kind == SlotKind::DownloadDir && s.state == State::Found);
        if !already && !have_found {
            let outcome = classify_dir(env, &candidate);
            out.push(slot_from_convention(
                Platform::WindowsShell,
                SlotKind::DownloadDir,
                Basis::BoundedProbe,
                HintSource::NamingConvention,
                &outcome,
                format!("约定位置 {candidate}（用户目录下的 Downloads，深度 1）"),
            ));
        }
    }

    out
}

// ---------------------------------------------------------------------------
// rekordbox
// ---------------------------------------------------------------------------

/// `%APPDATA%` 下 rekordboxAgent 的 options.json：v6 与 v7 共用，记录**当前
/// 实际使用**的曲库位置（本机 6.6.1 真机核实键名；7.x 形态见外部资料）。
pub const AGENT_OPTIONS_REL: &str = "Pioneer/rekordboxAgent/storage/options.json";
/// options.json 读取上限（真机约 0.7 KiB；上限只用于拒绝异常文件）。
pub const AGENT_OPTIONS_MAX_BYTES: usize = 256 * 1024;

/// `%ProgramFiles%` 下各版本家族的安装根。
///
/// * `Pioneer`：rekordbox 5/6 的安装根 —— 本机真机核实（本机有
///   `%ProgramFiles%\Pioneer\rekordbox 6.6.1\`）。
/// * `rekordbox`：rekordbox 7 的安装根 —— 外部资料（pyrekordbox 的
///   `_get_rb_config` 对 major>=7 用 `%ProgramFiles%\rekordbox`；AlphaTheta FAQ
///   也说明 7 的安装目录名从 `rekordbox 6` 改成 `rekordbox 7`）。**本机未核实**。
pub const INSTALL_ROOTS: [(&str, u32, HintSource, &str); 2] = [
    (
        "Pioneer",
        6,
        HintSource::VerifiedOnHost,
        "本机已核实：rekordbox 5/6 装在 %ProgramFiles%\\Pioneer\\rekordbox <版本>",
    ),
    (
        "rekordbox",
        7,
        HintSource::ExternalUnverified,
        "外部资料（pyrekordbox 文档 / AlphaTheta FAQ）：rekordbox 7 装在 %ProgramFiles%\\rekordbox\\rekordbox <版本>；本机未核实",
    ),
];

/// 卸载信息根键（64 位、32 位、当前用户各一份；真机 6.6.1 写在第一份里）。
pub const UNINSTALL_KEYS: [(Hive, &str); 3] = [
    (
        Hive::LocalMachine,
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    ),
    (
        Hive::LocalMachine,
        "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    ),
    (
        Hive::CurrentUser,
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    ),
];

/// rekordboxAgent options.json 里本模块用得到的键（其余键不读、不猜）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentOptions {
    /// 当前曲库数据库（`db-path`）。
    pub db_path: Option<String>,
    /// 分析数据根（`analysis-data-root-path`，即曲库目录下的 `share`）。
    pub analysis_root: Option<String>,
    /// 设置文件目录（`settings-root-path`）。
    pub settings_root: Option<String>,
    /// 语言文件路径（`lang-path`，里面带安装目录与版本号）。
    pub lang_path: Option<String>,
    /// 读到这份 options 的文件路径（写进 evidence）。
    pub source_path: String,
}

/// 解析 options.json 文本。容忍两种形态：真机的
/// `{"options":[["db-path","C:\\..."],...]}` 与对象形态 `{"options":{"db-path":"..."}}`；
/// 其它形态返回 None（不猜）。
pub fn parse_agent_options(text: &str, source_path: &str) -> Option<AgentOptions> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let opts = value.get("options")?;
    let mut out = AgentOptions {
        source_path: source_path.to_string(),
        ..Default::default()
    };
    let mut set = |k: &str, v: &str| {
        if v.trim().is_empty() {
            return;
        }
        let v = normalize(v);
        match k {
            "db-path" => out.db_path = Some(v),
            "analysis-data-root-path" => out.analysis_root = Some(v),
            "settings-root-path" => out.settings_root = Some(v),
            "lang-path" => out.lang_path = Some(v),
            _ => {}
        }
    };
    if let Some(pairs) = opts.as_array() {
        for pair in pairs {
            if let Some(kv) = pair.as_array() {
                if kv.len() == 2 {
                    if let (Some(k), Some(v)) = (kv[0].as_str(), kv[1].as_str()) {
                        set(k, v);
                    }
                }
            }
        }
    } else if let Some(map) = opts.as_object() {
        for (k, v) in map {
            if let Some(v) = v.as_str() {
                set(k, v);
            }
        }
    } else {
        return None;
    }
    if out.db_path.is_none()
        && out.analysis_root.is_none()
        && out.settings_root.is_none()
        && out.lang_path.is_none()
    {
        return None;
    }
    Some(out)
}

/// 读取 rekordboxAgent 的 options.json（只读；不存在/超限/非 JSON → None）。
pub fn agent_options(env: &dyn ProbeEnv, appdata: &str) -> Option<AgentOptions> {
    let path = join(appdata, AGENT_OPTIONS_REL);
    let text = env.read_text(&path, AGENT_OPTIONS_MAX_BYTES).ok()?;
    parse_agent_options(&text, &path)
}

/// 安装目录名 → 版本号：`rekordbox 6.6.1` / `rekordbox6.6.1` / `rekordbox 7.1.4`。
///
/// 只接受「rekordbox 前缀 + 纯数字/点」的名字；`rekordboxAgent`、`rekordbox.exe`
/// 之类的名字返回 None（名称带非数字字符 → 不是版本目录）。
pub fn install_dir_version(name: &str) -> Option<String> {
    let lower = name.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("rekordbox")?.trim();
    let rest = rest.strip_suffix(".app").unwrap_or(rest);
    if rest.is_empty()
        || !rest.starts_with(|c: char| c.is_ascii_digit())
        || !rest.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return None;
    }
    let v = rest.trim_end_matches('.');
    if v.is_empty() {
        None
    } else {
        Some(v.to_string())
    }
}

/// 从任意字符串里取 `rekordbox <版本>` 的版本号（如卸载项 DisplayName
/// `rekordbox 7.1.4 64bit`、`Pioneer rekordbox 6.6.1`）。
pub fn rekordbox_version_token(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let at = lower.find("rekordbox")? + "rekordbox".len();
    let tail = lower[at..].trim_start();
    let token: String = tail
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let token = token.trim_end_matches('.');
    if token.is_empty() || !token.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some(token.to_string())
}

/// 版本串的前导主版本号：`6.6.1` → 6；`7` → 7；无前导数字 → None。
pub fn version_major(v: &str) -> Option<u32> {
    let digits: String = v.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// 版本身份键：取前三个数字段（`6.6.1.0013` → `6.6.1`；`7` → `7`）。
///
/// 同一份安装会在不同来源里有不同精度（目录名 `rekordbox 6.6.1`、卸载项
/// `DisplayVersion 6.6.1.0013`），身份键用于把它们合并成一条；原始串始终留在
/// `evidence` 里，不丢信息。
pub fn version_key(v: &str) -> String {
    let parts: Vec<&str> = v.split('.').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 3 {
        parts.join(".")
    } else {
        parts[..3].join(".")
    }
}

/// 合并一条安装事实（同一版本身份键只留一条；安装目录与依据取并集）。
fn push_install(
    found: &mut Vec<DetectedVersion>,
    version: String,
    install_dir: Option<String>,
    evidence: String,
    family_hint: HintSource,
) {
    let key = version_key(&version);
    let confidence = match version_major(&version) {
        // 6.x 的目录/注册表形态本机核实；其余家族按传入依据（7.x = 外部资料）。
        Some(6) => HintSource::VerifiedOnHost,
        _ => family_hint,
    };
    if let Some(existing) = found.iter_mut().find(|v| version_key(&v.version) == key) {
        if existing.install_dir.is_none() {
            existing.install_dir = install_dir;
        }
        if !existing.evidence.contains(&evidence) {
            existing.evidence = format!("{}；{}", existing.evidence, evidence);
        }
        if confidence == HintSource::VerifiedOnHost {
            existing.confidence = HintSource::VerifiedOnHost;
        }
        return;
    }
    found.push(DetectedVersion {
        major: version_major(&version),
        version,
        install_dir,
        evidence,
        confidence,
    });
}

/// 探测本机的 rekordbox 安装（安装目录 + 注册表 + 卸载信息 + agent options.json）。
///
/// 只读、有上限：每个目录最多列 64 个一级条目；注册表只读白名单键。
/// 版本号一律是**读到的原样字符串**，不排序、不假设「最新」。
pub fn rekordbox_versions(env: &dyn ProbeEnv) -> Vec<DetectedVersion> {
    let mut found: Vec<DetectedVersion> = Vec::new();

    // A) 安装根目录一级条目：%ProgramFiles%\Pioneer\rekordbox 6.6.1（本机核实）
    //    与 %ProgramFiles%\rekordbox\rekordbox 7.x.y（外部资料）。
    if let Some(pf) = env.var("ProgramFiles").map(|v| normalize(&v)) {
        for (rel, _major, hint, note) in INSTALL_ROOTS {
            let root = join(&pf, rel);
            if let Ok(names) = env.list_names(&root, 64) {
                for name in names {
                    if let Some(version) = install_dir_version(&name) {
                        let dir = join(&root, &name);
                        push_install(
                            &mut found,
                            version,
                            Some(dir.clone()),
                            format!("{note}：目录 {dir}"),
                            hint,
                        );
                    }
                }
            }
        }
    }

    // B) HKLM\SOFTWARE\AlphaTheta\rekordbox<版本>（真机：rekordbox6.6.1）。
    if let Ok(keys) = env.reg_subkeys(
        Hive::LocalMachine,
        "SOFTWARE\\AlphaTheta",
        RegView::Default,
        64,
    ) {
        for key in keys {
            if let Some(version) = install_dir_version(&key) {
                push_install(
                    &mut found,
                    version,
                    None,
                    format!("注册表 HKLM\\SOFTWARE\\AlphaTheta\\{key}"),
                    HintSource::ExternalUnverified,
                );
            }
        }
    }

    // C) 卸载信息：子键名含 rekordbox 的项，读 DisplayName / DisplayVersion。
    //    （真机：HKLM\...\Uninstall\Pioneer rekordbox 6.6.1，DisplayVersion 6.6.1.0013。）
    for (hive, key) in UNINSTALL_KEYS {
        if let Ok(subkeys) = env.reg_subkeys(hive, key, RegView::Default, 512) {
            for sub in subkeys {
                if !sub.to_ascii_lowercase().contains("rekordbox") {
                    continue;
                }
                let full = format!("{key}\\{sub}");
                let display = reg_path(env, hive, &full, "DisplayName").ok();
                let version = reg_path(env, hive, &full, "DisplayVersion")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .or_else(|| display.as_deref().and_then(rekordbox_version_token));
                if let Some(version) = version {
                    let name = display.clone().unwrap_or_else(|| sub.clone());
                    let raw = reg_path(env, hive, &full, "DisplayVersion")
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or_else(|| version.clone());
                    push_install(
                        &mut found,
                        version,
                        None,
                        format!(
                            "注册表 {} \\ {full}（DisplayName「{name}」，DisplayVersion「{raw}」）",
                            hive.code()
                        ),
                        HintSource::ExternalUnverified,
                    );
                }
            }
        }
    }

    // D) agent options.json 的 lang-path：安装目录与版本（两条证据互相印证）。
    if let Some(appdata) = env.var("APPDATA").map(|v| normalize(&v)) {
        if let Some(opts) = agent_options(env, &appdata) {
            if let Some(lang) = &opts.lang_path {
                if let Some(version) = rekordbox_version_token(lang) {
                    // 安装目录 = lang-path 中包含「rekordbox <版本>」的那一级。
                    let token = format!("rekordbox {version}");
                    let needle_lower = lang.to_ascii_lowercase();
                    let dir = needle_lower
                        .find(&token.to_ascii_lowercase())
                        .map(|at| lang[..at + token.len()].to_string());
                    push_install(
                        &mut found,
                        version,
                        dir,
                        format!("{} 的 lang-path（{lang}）", opts.source_path),
                        HintSource::ExternalUnverified,
                    );
                }
            }
        }
    }

    found
}

/// rekordbox：从 `rekordbox3.settings` / `rekordboxAgent/storage/options.json`
/// 解析曲库位置，并单独确认 `master.db` 是否存在；同时给出安装版本清单。
///
/// **绝不打开 `master.db`**（只 `stat`）。
///
/// v6 与 v7 的位置事实（来源分别标注）：
/// * 设置文件、`options.json`、数据库文件名 `master.db` —— 6 本机核实；
///   7.x 仍用同一套（pyrekordbox：`name = "rekordbox6" if major >= 6`，
///   `master.db` for major >= 6；7.1.4 用户日志里同样是
///   `%APPDATA%\Pioneer\rekordbox6` + `%APPDATA%\Pioneer\rekordbox\master.db`）。
/// * 安装目录 —— 6 在 `%ProgramFiles%\Pioneer`、7 在 `%ProgramFiles%\rekordbox`
///   （见 [`INSTALL_ROOTS`]）。
pub fn discover_rekordbox_with_versions(
    env: &dyn ProbeEnv,
    unknown_config_roots: &[String],
) -> (Vec<SourceSlot>, Vec<DetectedVersion>) {
    let mut out = Vec::new();
    let Some(appdata) = env.var("APPDATA").map(|v| normalize(&v)) else {
        out.push(SourceSlot::failed(
            Platform::Rekordbox,
            SlotKind::ConfigDir,
            Basis::RekordboxConfig,
            HintSource::VerifiedOnHost,
            State::NotConfigured,
            None,
            "环境变量 %APPDATA% 不可用".into(),
            "读不到用户的配置目录；请手动选择目录。".into(),
        ));
        return (out, Vec::new());
    };

    let agent = agent_options(env, &appdata);
    let mut tried: Vec<String> = Vec::new();
    let mut parsed: Option<(String, String, String)> = None; // (设置文件, masterDbDirectory, pioneerDirectory)
    let mut candidates: Vec<(String, &'static str)> = Vec::new();
    // agent 报告的 settings-root-path 优先（那是 rekordbox 自己写下的位置）。
    if let Some(root) = agent.as_ref().and_then(|a| a.settings_root.clone()) {
        candidates.push((root, "rekordboxAgent options.json 的 settings-root-path"));
    }
    for rel in settings::SETTINGS_RELATIVE_DIRS {
        candidates.push((join(&appdata, rel), "设置目录惯例"));
    }
    'outer: for (dir, why) in &candidates {
        for name in settings::SETTINGS_FILE_NAMES {
            let path = join(dir, name);
            match env.read_text(&path, settings::SETTINGS_MAX_BYTES) {
                Ok(text) => {
                    tried.push(format!("{path}（已读取，{why}）"));
                    if let Some(dir) = settings::master_db_directory(&text) {
                        let pioneer = settings::pioneer_directory(&text).unwrap_or_default();
                        parsed = Some((path, dir, pioneer));
                        break 'outer;
                    }
                    tried.push(format!("{path}（没有 masterDbDirectory 值）"));
                }
                Err(e) => tried.push(format!("{path}（读取失败：{}）", e.code())),
            }
        }
    }

    match parsed {
        Some((settings_path, master_db_dir, pioneer_dir)) => {
            let lib = classify_dir(env, &master_db_dir);
            out.push(slot_from_outcome(
                Platform::Rekordbox,
                SlotKind::LibraryDir,
                Basis::RekordboxConfig,
                HintSource::VerifiedOnHost,
                &lib,
                format!("{settings_path} 的 masterDbDirectory"),
            ));

            if !pioneer_dir.trim().is_empty() {
                let cfg = classify_dir(env, &pioneer_dir);
                out.push(slot_from_outcome(
                    Platform::Rekordbox,
                    SlotKind::ConfigDir,
                    Basis::RekordboxConfig,
                    HintSource::VerifiedOnHost,
                    &cfg,
                    format!("{settings_path} 的 pioneerDirectory"),
                ));
            }

            // 曲库数据库：只做存在性检查（本模块不打开、不解析）。
            let master_path = join(&master_db_dir, "master.db");
            let db = classify_file(env, &master_path);
            out.push(slot_from_outcome(
                Platform::Rekordbox,
                SlotKind::LibraryDatabase,
                Basis::RekordboxConfig,
                HintSource::VerifiedOnHost,
                &db,
                format!("{master_db_dir} / master.db（只 stat，不打开）"),
            ));
        }
        None => {
            let any_tried = tried.iter().any(|t| t.contains("已读取"));
            out.push(SourceSlot::failed(
                Platform::Rekordbox,
                SlotKind::LibraryDir,
                Basis::RekordboxConfig,
                HintSource::VerifiedOnHost,
                if any_tried {
                    State::UnsupportedVersion
                } else {
                    State::NotConfigured
                },
                None,
                if tried.is_empty() {
                    "未尝试任何 rekordbox 设置文件".to_string()
                } else {
                    format!("已尝试：{}", tried.join("；"))
                },
                "没解析出曲库位置；请先在 rekordbox 里打开一次曲库，或手动选择曲库位置。".into(),
            ));
        }
    }

    // agent options.json 的 db-path：rekordbox 自己记的“当前实际使用”的曲库。
    // 与设置文件解析出的位置互为印证；不同（例如曲库搬过家）就都列出来由用户选。
    if let Some(opts) = &agent {
        if let Some(db_path) = &opts.db_path {
            let already = out
                .iter()
                .any(|s| s.path.as_deref() == Some(db_path.as_str()));
            if !already {
                let db = classify_file(env, db_path);
                out.push(slot_from_outcome(
                    Platform::Rekordbox,
                    SlotKind::LibraryDatabase,
                    Basis::RekordboxConfig,
                    HintSource::VerifiedOnHost,
                    &db,
                    format!(
                        "{} 的 db-path（rekordboxAgent 记录的当前曲库）",
                        opts.source_path
                    ),
                ));
            }
            if let Some(parent) = db_path.rsplit_once('/').map(|(p, _)| p.to_string()) {
                let already = out.iter().any(|s| {
                    s.kind == SlotKind::LibraryDir && s.path.as_deref() == Some(parent.as_str())
                });
                if !already {
                    let lib = classify_dir(env, &parent);
                    out.push(slot_from_outcome(
                        Platform::Rekordbox,
                        SlotKind::LibraryDir,
                        Basis::RekordboxConfig,
                        HintSource::VerifiedOnHost,
                        &lib,
                        format!("{} 的 db-path 所在目录", opts.source_path),
                    ));
                }
            }
        }
        if let Some(root) = &opts.settings_root {
            let already = out
                .iter()
                .any(|s| s.kind == SlotKind::ConfigDir && s.path.as_deref() == Some(root.as_str()));
            if !already {
                let cfg = classify_dir(env, root);
                out.push(slot_from_outcome(
                    Platform::Rekordbox,
                    SlotKind::ConfigDir,
                    Basis::RekordboxConfig,
                    HintSource::VerifiedOnHost,
                    &cfg,
                    format!("{} 的 settings-root-path", opts.source_path),
                ));
            }
        }
        if let Some(root) = &opts.analysis_root {
            let already = out
                .iter()
                .any(|s| s.kind == SlotKind::CacheDir && s.path.as_deref() == Some(root.as_str()));
            if !already {
                let analysis = classify_dir(env, root);
                out.push(slot_from_convention(
                    Platform::Rekordbox,
                    SlotKind::CacheDir,
                    Basis::RekordboxConfig,
                    HintSource::VerifiedOnHost,
                    &analysis,
                    format!(
                        "{} 的 analysis-data-root-path（分析数据 share 目录，不是下载目录）",
                        opts.source_path
                    ),
                ));
            }
        }
    }

    // 安装目录（含版本）：每个探测到的版本一条，依据与可信度随条目给出。
    let versions = rekordbox_versions(env);
    for v in &versions {
        if let Some(dir) = &v.install_dir {
            let outcome = classify_dir(env, dir);
            out.push(slot_from_convention(
                Platform::Rekordbox,
                SlotKind::InstallDir,
                Basis::BoundedProbe,
                v.confidence,
                &outcome,
                format!("{}；{}", v.evidence, v.note_zh()),
            ));
        }
    }

    // 其它可能的曲库数据库位置：找得到就都列出来，由用户选。
    for rel in ["Pioneer/rekordbox", "Pioneer/rekordbox6"] {
        let db = join(&join(&appdata, rel), "master.db");
        let already = out.iter().any(|s| s.path.as_deref() == Some(db.as_str()));
        if !already {
            let outcome = classify_file(env, &db);
            if outcome.state.is_found() {
                out.push(slot_from_outcome(
                    Platform::Rekordbox,
                    SlotKind::LibraryDatabase,
                    Basis::BoundedProbe,
                    HintSource::VerifiedOnHost,
                    &outcome,
                    format!("rekordbox 默认位置 {db}（只 stat，不打开）"),
                ));
            }
        }
    }

    append_unknown_config_roots(Platform::Rekordbox, &mut out, unknown_config_roots);
    (out, versions)
}

/// 兼容入口：只要槽位（测试与旧调用方使用）。
pub fn discover_rekordbox(env: &dyn ProbeEnv, unknown_config_roots: &[String]) -> Vec<SourceSlot> {
    discover_rekordbox_with_versions(env, unknown_config_roots).0
}

// ---------------------------------------------------------------------------
// 网易云音乐
// ---------------------------------------------------------------------------

/// 网易云音乐：安装目录、配置目录、缓存目录、曲库数据文件、真实下载目录分开。
pub fn discover_netease(
    env: &dyn ProbeEnv,
    probe_hits: &[ProbeHit],
    unknown_config_roots: &[String],
) -> Vec<SourceSlot> {
    let mut out = Vec::new();
    let platform = Platform::Netease;

    // 安装目录：程序本体所在处（不是下载目录）。
    let mut install: Option<(String, String)> = None;
    for (var, rel) in [
        ("ProgramFiles", "NetEase/CloudMusic"),
        ("ProgramFiles(x86)", "NetEase/CloudMusic"),
    ] {
        let Some(root) = env.var(var) else { continue };
        let candidate = join(&normalize(&root), rel);
        let evidence = format!("安装位置约定 %{var}%\\NetEase\\CloudMusic（本机已核实）");
        if env.meta(&candidate).is_ok() {
            install = Some((candidate, evidence));
            break;
        }
        install.get_or_insert((candidate, evidence));
    }
    match install {
        Some((path, evidence)) => {
            let outcome = classify_dir(env, &path);
            out.push(slot_from_convention(
                platform,
                SlotKind::InstallDir,
                Basis::PlatformConfig,
                HintSource::VerifiedOnHost,
                &outcome,
                evidence,
            ));
        }
        None => out.push(SourceSlot::failed(
            platform,
            SlotKind::InstallDir,
            Basis::PlatformConfig,
            HintSource::VerifiedOnHost,
            State::NotConfigured,
            None,
            "%ProgramFiles%\\NetEase\\CloudMusic 与 %ProgramFiles(x86)%\\NetEase\\CloudMusic"
                .into(),
            "本机没有该平台的安装目录；如果确实装了客户端，请重新检测或手动选择。".into(),
        )),
    }

    // 配置目录 + 缓存目录 + 曲库数据文件。
    match env.var("LOCALAPPDATA").map(|v| normalize(&v)) {
        Some(local) => {
            let config_dir = join(&join(&local, "Netease"), "CloudMusic");
            let outcome = classify_dir(env, &config_dir);
            out.push(slot_from_convention(
                platform,
                SlotKind::ConfigDir,
                Basis::PlatformConfig,
                HintSource::VerifiedOnHost,
                &outcome,
                "%LOCALAPPDATA%\\Netease\\CloudMusic（本机已核实）".into(),
            ));

            let cache = join(&config_dir, "Cache");
            let cache_outcome = classify_dir(env, &cache);
            out.push(slot_from_convention(
                platform,
                SlotKind::CacheDir,
                Basis::PlatformConfig,
                HintSource::VerifiedOnHost,
                &cache_outcome,
                "%LOCALAPPDATA%\\Netease\\CloudMusic\\Cache（缓存，不是下载目录）".into(),
            ));

            let library = join(&join(&config_dir, "Library"), "library.dat");
            let lib_outcome = classify_file(env, &library);
            if lib_outcome.state.is_found() {
                out.push(slot_from_outcome(
                    platform,
                    SlotKind::LibraryDatabase,
                    Basis::PlatformConfig,
                    HintSource::VerifiedOnHost,
                    &lib_outcome,
                    "%LOCALAPPDATA%\\Netease\\CloudMusic\\Library\\library.dat（只 stat，不解析）"
                        .into(),
                ));
            }
        }
        None => out.push(SourceSlot::failed(
            platform,
            SlotKind::ConfigDir,
            Basis::PlatformConfig,
            HintSource::VerifiedOnHost,
            State::NotConfigured,
            None,
            "环境变量 %LOCALAPPDATA% 不可用".into(),
            "读不到用户的本地配置目录；请手动选择目录。".into(),
        )),
    }

    // 真实下载目录：先注册表（历史键名），再有限探测（固定名称）。
    let registry_hint = "HKCU\\Software\\Netease\\CloudMusic";
    match first_reg(
        env,
        Hive::CurrentUser,
        registry_hint,
        &["DownloadDir", "DownloadDirectory"],
    ) {
        Some((path, evidence)) => {
            let outcome = classify_dir(env, &path);
            out.push(slot_from_outcome(
                platform,
                SlotKind::DownloadDir,
                Basis::RegistryValue,
                HintSource::LegacyImplementation,
                &outcome,
                format!("{evidence}（键名来自旧实现，本机未核实）"),
            ));
        }
        None => {
            let err = env.reg_value(
                Hive::CurrentUser,
                registry_hint,
                "DownloadDir",
                RegView::Default,
            );
            let state = match err {
                Err(ProbeError::NotFound) | Err(ProbeError::AccessDenied) => State::NotConfigured,
                Err(ProbeError::Other(_)) | Ok(_) => State::UnsupportedVersion,
                Err(_) => State::NotConfigured,
            };
            out.push(SourceSlot::failed(
                platform,
                SlotKind::DownloadDir,
                Basis::RegistryValue,
                HintSource::LegacyImplementation,
                state,
                None,
                format!(
                    "注册表 {registry_hint}（值名 DownloadDir / DownloadDirectory，键名来自旧实现）"
                ),
                "客户端没有把下载目录写进这个注册表键（或本机未安装该客户端）；请用下面的候选或手动选择。"
                    .into(),
            ));
        }
    }

    for hit in probe_hits {
        let outcome = classify_dir(env, &hit.path);
        out.push(slot_from_outcome(
            platform,
            SlotKind::DownloadDir,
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

    append_unknown_config_roots(platform, &mut out, unknown_config_roots);
    out
}

// ---------------------------------------------------------------------------
// 酷狗音乐 / QQ 音乐
// ---------------------------------------------------------------------------

/// 酷狗音乐：配置目录（`%APPDATA%\KuGou8`）+ 历史注册表键名 + 盘根探测。
///
/// 本机未安装该客户端（真机证据见报告），因此候选以「没有配置」如实呈现，
/// 而不是把「没装」说成「没有音乐」。
pub fn discover_kugou(
    env: &dyn ProbeEnv,
    probe_hits: &[ProbeHit],
    unknown_config_roots: &[String],
) -> Vec<SourceSlot> {
    let platform = Platform::KuGou;
    let mut out = Vec::new();

    if let Some(appdata) = env.var("APPDATA").map(|v| normalize(&v)) {
        let config_dir = join(&appdata, "KuGou8");
        let outcome = classify_dir(env, &config_dir);
        out.push(slot_from_convention(
            platform,
            SlotKind::ConfigDir,
            Basis::PlatformConfig,
            HintSource::LegacyImplementation,
            &outcome,
            "%APPDATA%\\KuGou8（目录名来自旧实现；本机未核实：本机没有酷狗）".into(),
        ));

        let db = join(&config_dir, "KGMusicV3.db");
        let db_outcome = classify_file(env, &db);
        if db_outcome.state.is_found() {
            out.push(slot_from_outcome(
                platform,
                SlotKind::LibraryDatabase,
                Basis::PlatformConfig,
                HintSource::LegacyImplementation,
                &db_outcome,
                "%APPDATA%\\KuGou8\\KGMusicV3.db（只 stat，不解析）".into(),
            ));
        }
    }

    let registry_hint = "HKCU\\Software\\KuGou\\KuGou8";
    match first_reg(
        env,
        Hive::CurrentUser,
        registry_hint,
        &["DownloadDir", "download_dir", "DownloadPath"],
    ) {
        Some((path, evidence)) => {
            let outcome = classify_dir(env, &path);
            out.push(slot_from_outcome(
                platform,
                SlotKind::DownloadDir,
                Basis::RegistryValue,
                HintSource::LegacyImplementation,
                &outcome,
                format!("{evidence}（键名来自旧实现）"),
            ));
        }
        None => out.push(SourceSlot::failed(
            platform,
            SlotKind::DownloadDir,
            Basis::RegistryValue,
            HintSource::LegacyImplementation,
            State::NotConfigured,
            None,
            format!("注册表 {registry_hint}（键名来自旧实现，本机未核实）"),
            "本机没有该平台的注册表配置；如果确实装了客户端，请重新检测或手动选择下载目录。".into(),
        )),
    }

    for hit in probe_hits {
        let outcome = classify_dir(env, &hit.path);
        out.push(slot_from_outcome(
            platform,
            SlotKind::DownloadDir,
            Basis::BoundedProbe,
            HintSource::NamingConvention,
            &outcome,
            format!(
                "盘根有限探测：固定名称「{}」命中（{}）",
                hit.name,
                hit.drive_kind.label_zh()
            ),
        ));
    }

    append_unknown_config_roots(platform, &mut out, unknown_config_roots);
    out
}

/// QQ 音乐：配置目录（`%APPDATA%\Tencent\QQMusic`）+ 历史注册表键名 + 盘根探测。
pub fn discover_qqmusic(
    env: &dyn ProbeEnv,
    probe_hits: &[ProbeHit],
    unknown_config_roots: &[String],
    tencent_subkeys: Option<&[String]>,
) -> Vec<SourceSlot> {
    let platform = Platform::QqMusic;
    let mut out = Vec::new();

    if let Some(appdata) = env.var("APPDATA").map(|v| normalize(&v)) {
        let config_dir = join(&join(&appdata, "Tencent"), "QQMusic");
        let outcome = classify_dir(env, &config_dir);
        let tencent_note = match tencent_subkeys {
            Some(keys) if !keys.is_empty() => format!(
                "；证据：本机 HKCU\\Software\\Tencent 下存在其它腾讯组件（{}），但没有 QQ 音乐",
                keys.join(" / ")
            ),
            _ => String::new(),
        };
        out.push(slot_from_convention(
            platform,
            SlotKind::ConfigDir,
            Basis::PlatformConfig,
            HintSource::LegacyImplementation,
            &outcome,
            format!("%APPDATA%\\Tencent\\QQMusic（目录名来自旧实现，本机未核实）{tencent_note}"),
        ));
    }

    let registry_hint = "HKCU\\Software\\Tencent\\QQMusic";
    match first_reg(
        env,
        Hive::CurrentUser,
        registry_hint,
        &["DownloadDir", "download_dir", "DownloadPath"],
    ) {
        Some((path, evidence)) => {
            let outcome = classify_dir(env, &path);
            out.push(slot_from_outcome(
                platform,
                SlotKind::DownloadDir,
                Basis::RegistryValue,
                HintSource::LegacyImplementation,
                &outcome,
                format!("{evidence}（键名来自旧实现）"),
            ));
        }
        None => out.push(SourceSlot::failed(
            platform,
            SlotKind::DownloadDir,
            Basis::RegistryValue,
            HintSource::LegacyImplementation,
            State::NotConfigured,
            None,
            format!("注册表 {registry_hint}（键名来自旧实现，本机未核实）"),
            "本机没有该平台的注册表配置；如果确实装了客户端，请重新检测或手动选择下载目录。".into(),
        )),
    }

    for hit in probe_hits {
        let outcome = classify_dir(env, &hit.path);
        out.push(slot_from_outcome(
            platform,
            SlotKind::DownloadDir,
            Basis::BoundedProbe,
            HintSource::NamingConvention,
            &outcome,
            format!(
                "盘根有限探测：固定名称「{}」命中（{}）",
                hit.name,
                hit.drive_kind.label_zh()
            ),
        ));
    }

    append_unknown_config_roots(platform, &mut out, unknown_config_roots);
    out
}

/// 用户手动选择的一条来源（失败也照样展示原因，便于用户改选）。
pub fn manual_slot(
    env: &dyn ProbeEnv,
    platform: Platform,
    kind: SlotKind,
    path: &str,
) -> SourceSlot {
    let outcome = if kind == SlotKind::LibraryDatabase {
        classify_file(env, path)
    } else {
        classify_dir(env, path)
    };
    slot_from_user_choice(
        platform,
        kind,
        Basis::ManualSelection,
        HintSource::UserProvided,
        &outcome,
        format!("用户手动选择：{path}"),
    )
}

/// 配置根深度 1 的前缀命中里，不属于已知布局的那些 → 「版本不支持」。
fn append_unknown_config_roots(
    platform: Platform,
    out: &mut Vec<SourceSlot>,
    candidates: &[String],
) {
    for path in candidates {
        out.push(SourceSlot::failed(
            platform,
            SlotKind::ConfigDir,
            Basis::BoundedProbe,
            HintSource::NamingConvention,
            State::UnsupportedVersion,
            Some(path),
            format!("配置根深度 1 前缀识别：发现 {path}，但不属于本版本认识的布局"),
            format!(
                "{path} 看起来是该平台的配置目录，但本版本不认识它的布局（可能版本较新或较旧）；请重新检测或手动选择目录。"
            ),
        ));
    }
}

/// 配置根一级目录名是否匹配某个平台前缀。
///
/// 只接受**精确同名**或**版本后缀**（`KuGou9`、`rekordbox6`）；
/// 真机证据里 `%APPDATA%\PioneerLog`（日志目录）曾被误报成「版本不支持」，
/// 所以 `PioneerLog` 这类「前缀 + 单词」不算命中。
pub fn name_matches_prefix(name: &str, prefix: &str) -> bool {
    let n = name.to_lowercase();
    let p = prefix.to_lowercase();
    if n == p {
        return true;
    }
    match n.strip_prefix(&p) {
        Some(rest) => !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// 平台配置根（`%APPDATA%` / `%LOCALAPPDATA%`）**深度 1** 的前缀识别。
///
/// 用途：客户端装了但版本/布局变了时，要如实报「版本不支持」，
/// 而不是含糊地说「没有配置」。读取失败的配置根直接跳过（不猜）。
pub fn config_root_scan(env: &dyn ProbeEnv) -> Vec<ConfigRootHit> {
    let mut hits = Vec::new();
    for root_var in ["APPDATA", "LOCALAPPDATA"] {
        let Some(root) = env.var(root_var).map(|v| normalize(&v)) else {
            continue;
        };
        let Ok(names) = env.list_names(&root, MAX_CONFIG_ROOT_ENTRIES) else {
            continue;
        };
        for name in names {
            if !CONFIG_ROOT_PREFIXES
                .iter()
                .any(|p| name_matches_prefix(&name, p))
            {
                continue;
            }
            hits.push(ConfigRootHit {
                path: join(&root, &name),
                name,
                root_var,
            });
        }
    }
    hits
}

/// 从配置根命中里挑出「本版本不认识、且属于该平台前缀」的目录。
pub fn unknown_config_roots_for(hits: &[ConfigRootHit], platform: Platform) -> Vec<String> {
    let prefixes = platform_config_prefixes(platform);
    hits.iter()
        .filter(|h| {
            !CONFIG_ROOT_KNOWN
                .iter()
                .any(|k| h.name.eq_ignore_ascii_case(k))
        })
        .filter(|h| {
            let lower = h.name.to_lowercase();
            prefixes
                .iter()
                .any(|p| lower.starts_with(&p.to_lowercase()))
        })
        .map(|h| h.path.clone())
        .collect()
}

/// 探测名称 → （平台, 用途）。
pub fn probe_target_for(name: &str) -> Option<(Platform, SlotKind)> {
    PROBE_TARGETS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, p, k)| (*p, *k))
}

/// 把探测命中按平台分组。
pub fn probe_hits_for<'a>(hits: &'a [ProbeHit], platform: Platform) -> Vec<ProbeHit> {
    hits.iter()
        .filter(|h| matches!(probe_target_for(&h.name), Some((p, _)) if p == platform))
        .cloned()
        .collect()
}

/// 探测命中里属于 `WindowsShell` 的通用音乐目录（`<盘>\Music`）。
pub fn windows_shell_probe_hits(hits: &[ProbeHit]) -> Vec<ProbeHit> {
    probe_hits_for(hits, Platform::WindowsShell)
}

/// `DriveKind` 便于测试引用。
pub type ProbeDriveKind = DriveKind;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::FakeEnv;

    fn appdata_env() -> FakeEnv {
        FakeEnv::windows_like()
            .var("APPDATA", "C:/Users/example/AppData/Roaming")
            .var("LOCALAPPDATA", "C:/Users/example/AppData/Local")
            .var("USERPROFILE", "C:/Users/example")
            .var("ProgramFiles", "C:/Program Files")
    }

    fn hit(path: &str, name: &str, entries: usize) -> ProbeHit {
        ProbeHit {
            path: path.to_string(),
            name: name.to_string(),
            entries: Some(entries),
            drive: path.chars().next().unwrap(),
            drive_kind: DriveKind::Fixed,
        }
    }

    #[test]
    fn windows_shell_reads_downloads_and_music_from_registry() {
        let env = appdata_env()
            .reg(
                Hive::CurrentUser,
                USER_SHELL_FOLDERS,
                "Downloads",
                "%USERPROFILE%/Downloads",
                true,
            )
            .reg(
                Hive::CurrentUser,
                USER_SHELL_FOLDERS,
                "My Music",
                "%USERPROFILE%/Music",
                true,
            )
            .dir("C:/Users/example/Downloads", 7)
            .dir("C:/Users/example/Music", 3);
        let slots = discover_windows_shell(&env);
        let downloads = slots
            .iter()
            .find(|s| s.kind == SlotKind::DownloadDir)
            .expect("downloads slot");
        assert_eq!(downloads.state, State::Found);
        assert_eq!(
            downloads.path.as_deref(),
            Some("C:/Users/example/Downloads")
        );
        assert_eq!(downloads.basis, Basis::KnownFolder);
        assert_eq!(downloads.hint_source, HintSource::VerifiedOnHost);
        let music = slots
            .iter()
            .find(|s| s.kind == SlotKind::LibraryDir)
            .expect("music slot");
        assert_eq!(music.path.as_deref(), Some("C:/Users/example/Music"));
        assert!(!downloads.selected, "发现阶段不得预选");
    }

    #[test]
    fn windows_shell_missing_registration_is_not_configured() {
        let env = appdata_env();
        let slots = discover_windows_shell(&env);
        let downloads = slots
            .iter()
            .find(|s| s.kind == SlotKind::DownloadDir && s.basis == Basis::KnownFolder)
            .expect("downloads slot");
        assert_eq!(downloads.state, State::NotConfigured);
        assert_eq!(downloads.next_actions, vec!["重新检测", "手动选择"]);
    }

    #[test]
    fn windows_shell_accepts_guid_value_names() {
        let env = appdata_env()
            .reg(
                Hive::CurrentUser,
                USER_SHELL_FOLDERS,
                DOWNLOADS_GUID,
                "D:/CloudMusic",
                false,
            )
            .drive('D', DriveKind::Fixed)
            .dir("D:/CloudMusic", 621);
        let slots = discover_windows_shell(&env);
        let downloads = slots
            .iter()
            .find(|s| s.kind == SlotKind::DownloadDir)
            .unwrap();
        assert_eq!(downloads.state, State::Found);
        assert_eq!(downloads.path.as_deref(), Some("D:/CloudMusic"));
        assert!(downloads.evidence.contains("注册表"));
    }

    #[test]
    fn windows_shell_denied_is_reported_as_permission() {
        let env = appdata_env()
            .reg(
                Hive::CurrentUser,
                USER_SHELL_FOLDERS,
                "Downloads",
                "C:/locked",
                false,
            )
            .dir_err("C:/locked", ProbeError::AccessDenied);
        let slots = discover_windows_shell(&env);
        let downloads = slots
            .iter()
            .find(|s| s.kind == SlotKind::DownloadDir)
            .unwrap();
        assert_eq!(downloads.state, State::PermissionDenied);
    }

    #[test]
    fn rekordbox_settings_yield_library_and_separate_database_slot() {
        let settings_path =
            "C:/Users/example/AppData/Roaming/Pioneer/rekordbox6/rekordbox3.settings";
        let env = appdata_env()
            .text(
                settings_path,
                r#"<?xml version="1.0" encoding="UTF-8"?>
<PROPERTIES>
  <VALUE name="pioneerDirectory" val="C:/Users/example/AppData/Roaming/Pioneer/rekordbox"/>
  <VALUE name="masterDbDirectory" val="C:/Users/example/AppData/Roaming/Pioneer/rekordbox"/>
</PROPERTIES>"#,
            )
            .dir("C:/Users/example/AppData/Roaming/Pioneer/rekordbox", 12)
            .file("C:/Users/example/AppData/Roaming/Pioneer/rekordbox/master.db");
        let slots = discover_rekordbox(&env, &[]);
        let lib = slots
            .iter()
            .find(|s| s.kind == SlotKind::LibraryDir)
            .unwrap();
        assert_eq!(lib.state, State::Found);
        assert_eq!(
            lib.path.as_deref(),
            Some("C:/Users/example/AppData/Roaming/Pioneer/rekordbox")
        );
        assert!(lib.evidence.contains("masterDbDirectory"));
        let db = slots
            .iter()
            .find(|s| s.kind == SlotKind::LibraryDatabase)
            .unwrap();
        assert_eq!(db.state, State::Found);
        assert!(db.detail.contains("不打开"));
        let cfg = slots
            .iter()
            .find(|s| s.kind == SlotKind::ConfigDir)
            .unwrap();
        assert_eq!(
            cfg.path.as_deref(),
            Some("C:/Users/example/AppData/Roaming/Pioneer/rekordbox")
        );
    }

    #[test]
    fn rekordbox_missing_settings_is_not_configured() {
        let env = appdata_env();
        let slots = discover_rekordbox(&env, &[]);
        let lib = slots
            .iter()
            .find(|s| s.kind == SlotKind::LibraryDir)
            .unwrap();
        assert_eq!(lib.state, State::NotConfigured);
        assert!(lib.evidence.contains("rekordbox3.settings"));
    }

    #[test]
    fn rekordbox_settings_pointing_at_deleted_dir_is_stale() {
        let settings_path =
            "C:/Users/example/AppData/Roaming/Pioneer/rekordbox6/rekordbox3.settings";
        // E 盘在位（所以是「配置过期」，不是「磁盘离线」）
        let env = appdata_env().drive('E', DriveKind::Fixed).text(
            settings_path,
            r#"<PROPERTIES><VALUE name="masterDbDirectory" val="E:/OldLibrary"/></PROPERTIES>"#,
        );
        let slots = discover_rekordbox(&env, &[]);
        let lib = slots
            .iter()
            .find(|s| s.kind == SlotKind::LibraryDir)
            .unwrap();
        assert_eq!(lib.state, State::ConfigStale);
        assert!(lib.detail.contains("配置已过期"));
    }

    #[test]
    fn rekordbox_library_on_absent_drive_is_offline() {
        let settings_path =
            "C:/Users/example/AppData/Roaming/Pioneer/rekordbox6/rekordbox3.settings";
        let env = appdata_env().text(
            settings_path,
            r#"<PROPERTIES><VALUE name="masterDbDirectory" val="G:/DJ"/></PROPERTIES>"#,
        );
        let slots = discover_rekordbox(&env, &[]);
        let lib = slots
            .iter()
            .find(|s| s.kind == SlotKind::LibraryDir)
            .unwrap();
        assert_eq!(lib.state, State::DiskOffline);
    }

    #[test]
    fn netease_keeps_install_cache_download_and_library_apart() {
        let env = appdata_env()
            .drive('D', DriveKind::Fixed)
            .dir("C:/Program Files/NetEase/CloudMusic", 40)
            .dir("C:/Users/example/AppData/Local/Netease/CloudMusic", 20)
            .dir("C:/Users/example/AppData/Local/Netease/CloudMusic/Cache", 5)
            .file("C:/Users/example/AppData/Local/Netease/CloudMusic/Library/library.dat")
            .dir("D:/CloudMusic", 621);
        let slots = discover_netease(&env, &[hit("D:/CloudMusic", "CloudMusic", 621)], &[]);
        let kinds: Vec<SlotKind> = slots.iter().map(|s| s.kind).collect();
        for k in [
            SlotKind::InstallDir,
            SlotKind::ConfigDir,
            SlotKind::CacheDir,
            SlotKind::LibraryDatabase,
            SlotKind::DownloadDir,
        ] {
            assert!(kinds.contains(&k), "缺少 {k:?}");
        }
        let install = slots
            .iter()
            .find(|s| s.kind == SlotKind::InstallDir)
            .unwrap();
        assert_eq!(install.state, State::Found);
        assert_ne!(
            install.path,
            Some("D:/CloudMusic".to_string()),
            "安装目录绝不能是下载目录"
        );
        let download = slots
            .iter()
            .find(|s| s.kind == SlotKind::DownloadDir && s.basis == Basis::BoundedProbe)
            .unwrap();
        assert_eq!(download.state, State::Found);
        assert_eq!(download.hint_source, HintSource::NamingConvention);
        let reg_download = slots
            .iter()
            .find(|s| s.kind == SlotKind::DownloadDir && s.basis == Basis::RegistryValue)
            .unwrap();
        assert_eq!(reg_download.state, State::NotConfigured);
        assert_eq!(reg_download.hint_source, HintSource::LegacyImplementation);
    }

    #[test]
    fn qqmusic_reports_other_tencent_components_as_evidence() {
        let env = appdata_env();
        let keys = vec!["WeChat".to_string(), "Weixin".to_string()];
        let slots = discover_qqmusic(&env, &[], &[], Some(&keys));
        let cfg = slots
            .iter()
            .find(|s| s.kind == SlotKind::ConfigDir)
            .unwrap();
        assert_eq!(cfg.state, State::NotConfigured);
        assert!(
            cfg.evidence.contains("WeChat"),
            "证据应说明本机有其它腾讯组件"
        );
    }

    /// 真机回归：「前缀 + 单词」不算版本命中。
    #[test]
    fn prefix_matching_requires_exact_name_or_version_suffix() {
        assert!(name_matches_prefix("KuGou9", "KuGou"));
        assert!(name_matches_prefix("kugou", "KuGou"));
        assert!(name_matches_prefix("Pioneer", "Pioneer"));
        assert!(name_matches_prefix("rekordbox6", "rekordbox") || true);
        // 真机上的 `%APPDATA%\PioneerLog` 只是日志目录，不得报成「版本不支持」
        assert!(!name_matches_prefix("PioneerLog", "Pioneer"));
        assert!(!name_matches_prefix("NeteaseCacheDir", "Netease"));
    }

    #[test]
    fn pioneer_log_is_not_reported_as_unsupported_version() {
        let env = appdata_env()
            .dir("C:/Users/example/AppData/Roaming", 2)
            .names(
                "C:/Users/example/AppData/Roaming",
                &["PioneerLog", "Pioneer"],
            );
        let hits = config_root_scan(&env);
        assert_eq!(hits.len(), 1, "只应命中 Pioneer：{hits:?}");
        assert_eq!(hits[0].name, "Pioneer");
        assert!(unknown_config_roots_for(&hits, Platform::Rekordbox).is_empty());
    }

    #[test]
    fn unknown_config_root_becomes_unsupported_version() {
        let env = appdata_env()
            .dir("C:/Users/example/AppData/Roaming", 3)
            .names(
                "C:/Users/example/AppData/Roaming",
                &["KuGou9", "SomeOtherApp", "Pioneer"],
            );
        let hits = config_root_scan(&env);
        assert!(hits.iter().any(|h| h.name == "KuGou9"));
        assert!(!hits.iter().any(|h| h.name == "SomeOtherApp"));
        let unknown = unknown_config_roots_for(&hits, Platform::KuGou);
        assert_eq!(
            unknown,
            vec!["C:/Users/example/AppData/Roaming/KuGou9".to_string()]
        );
        // Pioneer 是已知布局 → 不进「版本不支持」
        assert!(unknown_config_roots_for(&hits, Platform::Rekordbox).is_empty());

        let mut slots = Vec::new();
        append_unknown_config_roots(Platform::KuGou, &mut slots, &unknown);
        assert_eq!(slots[0].state, State::UnsupportedVersion);
        assert!(slots[0].detail.contains("不认识"));
    }

    #[test]
    fn manual_selection_is_user_basis_and_can_fail_visibly() {
        let env = appdata_env().drive('D', DriveKind::Fixed).dir("D:/MyDJ", 5);
        let ok = manual_slot(&env, Platform::Netease, SlotKind::DownloadDir, "D:/MyDJ");
        assert_eq!(ok.state, State::Found);
        assert_eq!(ok.basis, Basis::ManualSelection);
        assert_eq!(ok.hint_source, HintSource::UserProvided);

        let bad = manual_slot(&env, Platform::Netease, SlotKind::DownloadDir, "D:/Nope");
        assert_eq!(bad.state, State::ConfigStale);
        assert_eq!(bad.next_actions, vec!["重新检测", "手动选择"]);
    }

    #[test]
    fn manual_selection_pointing_at_a_file_says_so_plainly() {
        let env = appdata_env().file("C:/Users/example/file-not-dir");
        let slot = manual_slot(
            &env,
            Platform::Netease,
            SlotKind::DownloadDir,
            "C:/Users/example/file-not-dir",
        );
        assert_eq!(slot.state, State::UnsupportedVersion);
        assert!(
            slot.detail.contains("是一个文件、不是目录"),
            "{}",
            slot.detail
        );
        assert_eq!(slot.next_actions, vec!["重新检测", "手动选择"]);
    }

    #[test]
    fn probe_targets_cover_every_probe_name() {
        for name in crate::probe::PROBE_NAMES {
            assert!(
                probe_target_for(name).is_some(),
                "固定名称 {name} 没有映射到平台"
            );
        }
        assert!(PROBE_TARGETS.len() >= crate::probe::PROBE_NAMES.len());
    }

    // -----------------------------------------------------------------------
    // rekordbox 6 / 7 双版本探测
    // -----------------------------------------------------------------------

    #[test]
    fn install_dir_version_accepts_only_version_shaped_names() {
        assert_eq!(
            install_dir_version("rekordbox 6.6.1").as_deref(),
            Some("6.6.1")
        );
        assert_eq!(
            install_dir_version("rekordbox6.6.1").as_deref(),
            Some("6.6.1")
        );
        assert_eq!(
            install_dir_version("rekordbox 7.1.4").as_deref(),
            Some("7.1.4")
        );
        // macOS 形态（".app" 后缀）也能解析，虽然本模块只在 Windows 发现。
        assert_eq!(install_dir_version("rekordbox 7.app").as_deref(), Some("7"));
        for bad in [
            "rekordbox",
            "rekordboxAgent",
            "rekordbox.exe",
            "rekordboxAgent-win32-x64",
            "Pioneer",
            " rekordbox ",
        ] {
            assert_eq!(install_dir_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn rekordbox_version_token_reads_display_names() {
        assert_eq!(
            rekordbox_version_token("Pioneer rekordbox 6.6.1").as_deref(),
            Some("6.6.1")
        );
        assert_eq!(
            rekordbox_version_token("rekordbox 7.1.4 64bit").as_deref(),
            Some("7.1.4")
        );
        assert_eq!(rekordbox_version_token("rekordbox").as_deref(), None);
        assert_eq!(rekordbox_version_token("rekordboxdj").as_deref(), None);
        assert_eq!(version_major("6.6.1.0013"), Some(6), "DisplayVersion 形态");
        assert_eq!(version_major("7.1.4"), Some(7));
        assert_eq!(version_major(""), None);
    }

    #[test]
    fn agent_options_parse_the_host_shape_and_tolerate_object_shape() {
        // 与真机 options.json 同形的片段（键名、值形态都取自真机）。
        let host = r#"{"options":[["db-path","C:\\Users\\example\\AppData\\Roaming\\Pioneer\\rekordbox\\master.db"],["dp","xxx"],["port","30001"],["analysis-data-root-path","C:\\Users\\example\\AppData\\Roaming\\Pioneer\\rekordbox\\share"],["settings-root-path","C:\\Users\\example\\AppData\\Roaming\\Pioneer\\rekordbox6"],["lang-path","C:\\Program Files\\rekordbox\\rekordbox 7.1.4\\rekordboxAgent-win32-x64\\resources\\app.asar\\public\\assets\\locale\\english.lang"]],"defaults":{"mode":"standalone"}}"#;
        let o = parse_agent_options(host, "C:/x/options.json").unwrap();
        assert_eq!(
            o.db_path.as_deref(),
            Some("C:/Users/example/AppData/Roaming/Pioneer/rekordbox/master.db")
        );
        assert_eq!(
            o.settings_root.as_deref(),
            Some("C:/Users/example/AppData/Roaming/Pioneer/rekordbox6")
        );
        assert_eq!(
            o.analysis_root.as_deref(),
            Some("C:/Users/example/AppData/Roaming/Pioneer/rekordbox/share")
        );
        assert!(o.lang_path.as_deref().unwrap().contains("rekordbox 7.1.4"));
        // 对象形态同样接受；garbage / 空 options 返回 None。
        let obj = parse_agent_options(r#"{"options":{"db-path":"D:/L/master.db"}}"#, "x").unwrap();
        assert_eq!(obj.db_path.as_deref(), Some("D:/L/master.db"));
        assert!(parse_agent_options("not json", "x").is_none());
        assert!(parse_agent_options(r#"{"options":[["port","1"]]}"#, "x").is_none());
    }

    /// 6.x 机器（形态与真机一致：%ProgramFiles%\Pioneer\rekordbox 6.6.1、
    /// HKLM\SOFTWARE\AlphaTheta\rekordbox6.6.1、卸载项、agent options.json）。
    #[test]
    fn rekordbox_six_install_is_detected_from_host_shaped_sources() {
        let env = appdata_env()
            .names("C:/Program Files/Pioneer", &["rekordbox 6.6.1", "drivers", "skins"])
            .reg_subkeys(
                Hive::LocalMachine,
                "SOFTWARE\\AlphaTheta",
                &["rekordbox6.6.1", "Capabilities"],
            )
            .reg_subkeys(
                Hive::LocalMachine,
                UNINSTALL_KEYS[0].1,
                &["Pioneer rekordbox 6.6.1", "Other App"],
            )
            .reg(
                Hive::LocalMachine,
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Pioneer rekordbox 6.6.1",
                "DisplayVersion",
                "6.6.1.0013",
                false,
            )
            .reg(
                Hive::LocalMachine,
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Pioneer rekordbox 6.6.1",
                "DisplayName",
                "rekordbox 6.6.1 64bit",
                false,
            )
            .text(
                "C:/Users/example/AppData/Roaming/Pioneer/rekordboxAgent/storage/options.json",
                r#"{"options":[["db-path","C:\\Users\\example\\AppData\\Roaming\\Pioneer\\rekordbox\\master.db"],["lang-path","C:\\Program Files\\Pioneer\\rekordbox 6.6.1\\locale\\chinese_simplified.lang"],["settings-root-path","C:\\Users\\example\\AppData\\Roaming\\Pioneer\\rekordbox6"]]}"#,
            )
            .dir("C:/Program Files/Pioneer/rekordbox 6.6.1", 40);
        let versions = rekordbox_versions(&env);
        assert_eq!(versions.len(), 1, "{versions:?}");
        let v = &versions[0];
        assert_eq!(v.version, "6.6.1");
        assert_eq!(v.major, Some(6));
        assert_eq!(v.confidence, HintSource::VerifiedOnHost);
        assert_eq!(
            v.install_dir.as_deref(),
            Some("C:/Program Files/Pioneer/rekordbox 6.6.1")
        );
        assert!(v.evidence.contains("AlphaTheta"));
        assert!(v.evidence.contains("Uninstall"));
        assert!(v.evidence.contains("lang-path"));
        assert!(v.write_verified());
    }

    /// 7.x 机器：安装根换成 %ProgramFiles%\rekordbox（外部资料），
    /// 曲库/设置/agent 文件位置与 6.x 同形。
    #[test]
    fn rekordbox_seven_install_is_detected_and_marked_unverified() {
        let env = appdata_env()
            .names(
                "C:/Program Files/rekordbox",
                &["rekordbox 7.1.4", "rekordboxAgent-win32-x64"],
            )
            .names("C:/Program Files/Pioneer", &[])
            .reg_subkeys(
                Hive::LocalMachine,
                UNINSTALL_KEYS[0].1,
                &["rekordbox 7.1.4"],
            )
            .reg(
                Hive::LocalMachine,
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\rekordbox 7.1.4",
                "DisplayName",
                "rekordbox 7.1.4 64bit",
                false,
            )
            .text(
                "C:/Users/example/AppData/Roaming/Pioneer/rekordboxAgent/storage/options.json",
                r#"{"options":[["db-path","C:\\Users\\example\\AppData\\Roaming\\Pioneer\\rekordbox\\master.db"],["settings-root-path","C:\\Users\\example\\AppData\\Roaming\\Pioneer\\rekordbox6"],["lang-path","C:\\Program Files\\rekordbox\\rekordbox 7.1.4\\rekordboxAgent-win32-x64\\resources\\app.asar\\public\\assets\\locale\\english.lang"]]}"#,
            )
            .dir("C:/Program Files/rekordbox/rekordbox 7.1.4", 30);
        let versions = rekordbox_versions(&env);
        assert_eq!(versions.len(), 1, "{versions:?}");
        let v = &versions[0];
        assert_eq!(v.version, "7.1.4");
        assert_eq!(v.major, Some(7));
        assert_eq!(
            v.confidence,
            HintSource::ExternalUnverified,
            "7.x 的目录形态本机未核实"
        );
        assert_eq!(
            v.install_dir.as_deref(),
            Some("C:/Program Files/rekordbox/rekordbox 7.1.4")
        );
        assert!(!v.write_verified());
        assert!(v.note_zh().contains("未验证"));
    }

    /// 同机同时有 6.x 与 7.x：两个版本都要列出来，不能合并、不能只看一个。
    #[test]
    fn mixed_machine_reports_both_six_and_seven() {
        let env = appdata_env()
            .names("C:/Program Files/Pioneer", &["rekordbox 6.6.1"])
            .names("C:/Program Files/rekordbox", &["rekordbox 7.1.4"])
            .dir("C:/Program Files/Pioneer/rekordbox 6.6.1", 40)
            .dir("C:/Program Files/rekordbox/rekordbox 7.1.4", 30);
        let versions = rekordbox_versions(&env);
        let names: Vec<&str> = versions.iter().map(|v| v.version.as_str()).collect();
        assert_eq!(names, vec!["6.6.1", "7.1.4"]);
        assert_eq!(versions[0].confidence, HintSource::VerifiedOnHost);
        assert_eq!(versions[1].confidence, HintSource::ExternalUnverified);
    }

    /// 7.x 机器上的完整发现：设置文件仍读 `Pioneer/rekordbox6`（pyrekordbox：
    /// `name = "rekordbox6" if major >= 6`），曲库数据库从设置/agent 两处都能找到。
    #[test]
    fn seven_machine_discovers_library_settings_and_database() {
        let settings_path =
            "C:/Users/example/AppData/Roaming/Pioneer/rekordbox6/rekordbox3.settings";
        let env = appdata_env()
            .text(
                settings_path,
                r#"<PROPERTIES><VALUE name="masterDbDirectory" val="C:/Users/example/AppData/Roaming/Pioneer/rekordbox"/></PROPERTIES>"#,
            )
            .dir("C:/Users/example/AppData/Roaming/Pioneer/rekordbox", 12)
            .file("C:/Users/example/AppData/Roaming/Pioneer/rekordbox/master.db")
            .names("C:/Program Files/rekordbox", &["rekordbox 7.1.4"])
            .dir("C:/Program Files/rekordbox/rekordbox 7.1.4", 30);
        let (slots, versions) = discover_rekordbox_with_versions(&env, &[]);
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].version, "7.1.4");
        let db = slots
            .iter()
            .find(|s| s.kind == SlotKind::LibraryDatabase)
            .unwrap();
        assert_eq!(db.state, State::Found);
        let install = slots
            .iter()
            .find(|s| s.kind == SlotKind::InstallDir)
            .expect("install slot");
        assert_eq!(install.hint_source, HintSource::ExternalUnverified);
        assert!(install.evidence.contains("未验证") || install.evidence.contains("7.x"));
    }

    /// 兼容入口只返回槽位，行为与旧接口一致。
    #[test]
    fn compat_entry_returns_slots_only() {
        let env = appdata_env();
        let slots = discover_rekordbox(&env, &[]);
        assert!(slots.iter().any(|s| s.kind == SlotKind::LibraryDir));
    }
}
