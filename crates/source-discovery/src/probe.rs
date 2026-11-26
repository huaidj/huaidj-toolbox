//! 路径探测与失败原因分类 + **有限探测**（计划 §08 C1）。
//!
//! 分类表（找不到时绝不笼统说「没找到」）：
//!
//! | 观察到的现象 | 结论 |
//! |---|---|
//! | 路径存在、可枚举、条目数 > 0 | [`State::Found`] |
//! | 枚举返回 AccessDenied | [`State::PermissionDenied`]（不尝试提权） |
//! | 路径存在但条目数 = 0 | [`State::DirectoryEmpty`] |
//! | 路径不存在，且所在盘根也探不到 | [`State::DiskOffline`] |
//! | 路径不存在，盘根还在（含 UNC 不可达） | [`State::ConfigStale`] |
//! | 值/文件类型不认识 | [`State::UnsupportedVersion`] |
//! | 连配置出处都没有 | [`State::NotConfigured`]（由平台层给出） |
//!
//! **有限探测**的范围是写死的：只枚举 `A:\`..`Z:\` 这 26 个盘根（各一次询问），
//! 只在**盘根下一层**看固定名称表，不进子目录、不递归、不遍历整个磁盘。
//! 探测过的路径总数会写进报告，供核对。

use crate::env::{DriveRoot, ProbeEnv, ProbeError};
use crate::model::State;

/// 目录一级条目计数上限（计数被截断只影响显示，不影响判定）。
pub const MAX_LIST_ENTRIES: usize = 1000;

/// 有限探测使用的固定名称表（平台客户端默认下载目录名 + 通用音乐目录）。
pub const PROBE_NAMES: [&str; 5] = ["CloudMusic", "网易云音乐", "KuGou", "QQMusic", "Music"];

/// 探测路径数上限：26 个盘根 × 固定名称表。
pub const MAX_PROBE_PATHS: usize = 26 * PROBE_NAMES.len();

/// 一次路径判定的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathOutcome {
    /// 被判定的路径（规范化后）。
    pub path: String,
    pub state: State,
    pub entries: Option<usize>,
    pub entries_truncated: bool,
    /// 中文说明（失败时写清原因与下一步）。
    pub detail: String,
    /// 机读的细分原因（真机证据用得到，例如「期望目录却拿到文件」）。
    pub reason: Option<&'static str>,
}

/// 细分原因常量（写进 [`PathOutcome::reason`]，不直接展示）。
pub const REASON_NOT_A_DIR: &str = "expected_dir_found_file";
pub const REASON_NOT_A_FILE: &str = "expected_file_found_dir";

/// 该候选路径是「怎么来的」——决定「路径不存在」该报成哪种原因。
///
/// * [`MissingKind::ConfigValue`]：配置里写的路径 → 不存在就是**配置过期**/磁盘离线；
/// * [`MissingKind::Convention`]：我们按惯例去猜的位置 → 不存在只说明**本机没装/没配置**；
/// * [`MissingKind::UserChoice`]：用户手选的路径 → 不存在就是**手选路径已失效**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingKind {
    ConfigValue,
    Convention,
    UserChoice,
}

impl PathOutcome {
    fn found(path: &str, entries: Option<usize>, truncated: bool, detail: String) -> Self {
        PathOutcome {
            path: path.to_string(),
            state: State::Found,
            entries,
            entries_truncated: truncated,
            detail,
            reason: None,
        }
    }

    /// 失败原因 + 中文指引。`why` 只用于补充细节（例如被拒绝的具体动作）。
    fn failure(path: &str, state: State, why: &str) -> Self {
        Self::failure_typed(path, state, why, None)
    }

    /// 同 [`PathOutcome::failure`]，但带上机读细分原因。
    fn failure_typed(path: &str, state: State, why: &str, reason: Option<&'static str>) -> Self {
        let detail = match state {
            State::ConfigStale => format!(
                "配置里的 {path} 现在不存在（所在磁盘还在），说明配置已过期；请重新检测，或手动选择当前实际的目录。"
            ),
            State::DiskOffline => format!(
                "{path} 所在的磁盘/网络位置当前不可用（可能未插上、已断开或未挂载）；插好后再重新检测，或手动选择其它目录。"
            ),
            State::PermissionDenied => format!(
                "{path} 存在但当前账户读不了（{why}）；本模块不提权，请换有权访问的账户运行，或手动选择可读的目录。"
            ),
            State::DirectoryEmpty => format!(
                "{path} 可以访问，但里面一个条目都没有；如果刚安装或刚清空，请先下载/导入曲目，再重新检测。"
            ),
            State::UnsupportedVersion => match reason {
                Some(REASON_NOT_A_DIR) => format!("{path} 存在，但它是文件、不是目录。"),
                Some(REASON_NOT_A_FILE) => format!("{path} 存在，但它是目录、不是文件。"),
                _ => format!(
                    "{path} 的配置存在，但不是本版本认识的格式（{why}）；请在应用里确认版本后重新检测，或手动选择目录。"
                ),
            },
            State::NotConfigured => format!("{path}：本机没有找到这条配置（{why}）；可手动选择目录。"),
            State::Found => String::new(),
        };
        PathOutcome {
            path: path.to_string(),
            state,
            entries: None,
            entries_truncated: false,
            detail,
            reason,
        }
    }
}

/// 按候选路径的来源，把「不存在」的原因改成更诚实的说法。
///
/// * 配置里写的路径（[`MissingKind::ConfigValue`]）：不存在 = 配置过期/磁盘离线，原样保留；
/// * 惯例位置（[`MissingKind::Convention`]）：不存在只说明**本机没装/没配置**，
///   不能说「配置过期」（会被理解成「你以前配过，现在坏了」）；
/// * 用户手选路径（[`MissingKind::UserChoice`]）：措辞直接说「你选的路径不在了」。
pub fn adjust_missing(outcome: PathOutcome, kind: MissingKind) -> PathOutcome {
    if kind == MissingKind::UserChoice {
        // 用户手选：措辞直接对用户说「你选的路径怎么了」。
        return match (outcome.state, outcome.reason) {
            (State::ConfigStale, _) => PathOutcome {
                detail: format!(
                    "你手选的 {} 现在不存在（所在磁盘还在）；请重新选择目录，或点重新检测。",
                    outcome.path
                ),
                ..outcome
            },
            (State::UnsupportedVersion, Some(REASON_NOT_A_DIR)) => PathOutcome {
                detail: format!(
                    "你手选的 {} 是一个文件、不是目录；请改选目录，或点重新检测。",
                    outcome.path
                ),
                ..outcome
            },
            (State::UnsupportedVersion, Some(REASON_NOT_A_FILE)) => PathOutcome {
                detail: format!(
                    "你手选的是目录 {}，但这里需要一个文件；请改选文件。",
                    outcome.path
                ),
                ..outcome
            },
            _ => outcome,
        };
    }
    if outcome.state != State::ConfigStale {
        return outcome;
    }
    match kind {
        MissingKind::ConfigValue => outcome,
        MissingKind::Convention => PathOutcome {
            state: State::NotConfigured,
            detail: format!(
                "{}：本机没有这条配置（按惯例找过，目录不存在）——通常表示该客户端没安装或从未运行；如果确实装了，请重新检测或手动选择。",
                outcome.path
            ),
            ..outcome
        },
        MissingKind::UserChoice => outcome,
    }
}

/// 把 `F:\...` / `f:/...` 统一成 `F:/...`，去掉结尾多余分隔符（用于展示与去重）。
pub fn normalize(path: &str) -> String {
    let mut s = path.trim().replace('\\', "/");
    while s.len() > 3 && s.ends_with('/') {
        s.pop();
    }
    if s.len() >= 2 && s.as_bytes()[1] == b':' {
        let mut chars = s.chars();
        let drive = chars.next().unwrap().to_ascii_uppercase();
        s = format!("{drive}{}", chars.as_str());
    }
    s
}

/// 给原生文件 API 用的路径（Windows 上把 `/` 换回 `\`）。
pub fn to_platform_path(path: &str) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        std::path::PathBuf::from(path.replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::from(path)
    }
}

/// 路径所在盘符（UNC 或相对路径时为 None）。
pub fn drive_letter(path: &str) -> Option<char> {
    let n = normalize(path);
    let mut chars = n.chars();
    let c = chars.next()?;
    if c.is_ascii_alphabetic() && n.chars().nth(1) == Some(':') {
        Some(c.to_ascii_uppercase())
    } else {
        None
    }
}

/// 是否为网络路径（`\\server\share`）。
pub fn is_unc(path: &str) -> bool {
    let t = path.trim_start();
    t.starts_with("\\\\") || t.starts_with("//")
}

/// 展开 `%VAR%`（纯逻辑，可单测）；未知变量保持原样，绝不猜。
pub fn expand_vars(raw: &str, lookup: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find('%') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos + 1..];
        match tail.find('%') {
            Some(end) => {
                let name = &tail[..end];
                match lookup(name) {
                    Some(v) if !name.is_empty() => out.push_str(&v),
                    _ => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &tail[end + 1..];
            }
            None => {
                out.push('%');
                rest = tail;
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 盘根可用来区分「配置过期」与「磁盘离线」。
pub fn missing_reason(env: &dyn ProbeEnv, path: &str) -> State {
    if is_unc(path) {
        // 网络位置探不到时当成「离线」，不要误报成配置过期。
        return State::DiskOffline;
    }
    match drive_letter(path) {
        Some(letter) => match env.drive_root(letter) {
            DriveRoot::Absent => State::DiskOffline,
            DriveRoot::Present(_) => State::ConfigStale,
        },
        None => State::ConfigStale,
    }
}

/// 判定一个**目录**候选来源。
pub fn classify_dir(env: &dyn ProbeEnv, path: &str) -> PathOutcome {
    let norm = normalize(path);
    match env.meta(&norm) {
        Err(ProbeError::AccessDenied) => {
            PathOutcome::failure(&norm, State::PermissionDenied, "读取被拒绝")
        }
        Err(ProbeError::NotFound) | Err(ProbeError::NotADirectory) => {
            let state = missing_reason(env, &norm);
            PathOutcome::failure(&norm, state, "路径不存在")
        }
        Err(ProbeError::TooLarge) => {
            PathOutcome::failure(&norm, State::UnsupportedVersion, "路径元数据异常")
        }
        Err(ProbeError::Other(why)) => PathOutcome::failure(
            &norm,
            State::UnsupportedVersion,
            &format!("读取失败：{why}"),
        ),
        Ok(md) if !md.is_dir => PathOutcome::failure_typed(
            &norm,
            State::UnsupportedVersion,
            "期望目录但实际是文件",
            Some(REASON_NOT_A_DIR),
        ),
        Ok(_) => match env.list_dir(&norm, MAX_LIST_ENTRIES) {
            Err(ProbeError::AccessDenied) => {
                PathOutcome::failure(&norm, State::PermissionDenied, "列目录被拒绝")
            }
            Err(ProbeError::NotFound) | Err(ProbeError::NotADirectory) => {
                let state = missing_reason(env, &norm);
                PathOutcome::failure(&norm, state, "列目录时路径消失")
            }
            Err(ProbeError::TooLarge) => {
                PathOutcome::failure(&norm, State::UnsupportedVersion, "目录条目异常")
            }
            Err(ProbeError::Other(why)) => PathOutcome::failure(
                &norm,
                State::UnsupportedVersion,
                &format!("列目录失败：{why}"),
            ),
            Ok(listing) if listing.entries == 0 => {
                PathOutcome::failure(&norm, State::DirectoryEmpty, "目录为空")
            }
            Ok(listing) => PathOutcome::found(
                &norm,
                Some(listing.entries),
                listing.truncated,
                if listing.truncated {
                    format!("目录可读，一级条目超过 {MAX_LIST_ENTRIES}（只计数到上限，未递归）")
                } else {
                    format!("目录可读，一级条目 {}（未递归）", listing.entries)
                },
            ),
        },
    }
}

/// 判定一个**文件**候选来源（只做存在性，绝不打开曲库数据库）。
pub fn classify_file(env: &dyn ProbeEnv, path: &str) -> PathOutcome {
    let norm = normalize(path);
    match env.meta(&norm) {
        Err(ProbeError::AccessDenied) => {
            PathOutcome::failure(&norm, State::PermissionDenied, "读取被拒绝")
        }
        Err(ProbeError::NotFound) | Err(ProbeError::NotADirectory) => {
            let state = missing_reason(env, &norm);
            PathOutcome::failure(&norm, state, "文件不存在")
        }
        Err(ProbeError::TooLarge) => {
            PathOutcome::failure(&norm, State::UnsupportedVersion, "元数据异常")
        }
        Err(ProbeError::Other(why)) => PathOutcome::failure(
            &norm,
            State::UnsupportedVersion,
            &format!("读取失败：{why}"),
        ),
        Ok(md) if md.is_file => PathOutcome::found(
            &norm,
            None,
            false,
            "文件存在（只做存在性检查，不打开、不解析）".into(),
        ),
        Ok(_) => PathOutcome::failure_typed(
            &norm,
            State::UnsupportedVersion,
            "期望文件但实际是目录",
            Some(REASON_NOT_A_FILE),
        ),
    }
}

/// 有限探测命中的一条。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeHit {
    pub path: String,
    /// 命中的固定名称（决定它归到哪个平台）。
    pub name: String,
    pub entries: Option<usize>,
    pub drive: char,
    pub drive_kind: crate::env::DriveKind,
}

/// 在**盘根**（深度 1）按固定名称表找目录。
///
/// 返回 `(命中列表, 实际探测的路径数, 盘根存在的数量)`。
pub fn bounded_drive_probe(env: &dyn ProbeEnv, names: &[&str]) -> (Vec<ProbeHit>, usize, usize) {
    let mut hits = Vec::new();
    let mut checked = 0usize;
    let mut drives_seen = 0usize;
    for letter in 'A'..='Z' {
        let root = match env.drive_root(letter) {
            DriveRoot::Absent => continue,
            DriveRoot::Present(kind) => kind,
        };
        drives_seen += 1;
        for name in names {
            if checked >= MAX_PROBE_PATHS {
                return (hits, checked, drives_seen);
            }
            let candidate = format!("{letter}:/{name}");
            checked += 1;
            let outcome = classify_dir(env, &candidate);
            if outcome.state.is_found() {
                hits.push(ProbeHit {
                    path: normalize(&candidate),
                    name: (*name).to_string(),
                    entries: outcome.entries,
                    drive: letter,
                    drive_kind: root,
                });
            }
        }
    }
    (hits, checked, drives_seen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{DriveKind, FakeEnv};

    #[test]
    fn normalize_fixes_case_and_separators() {
        assert_eq!(normalize("d:\\CloudMusic\\"), "D:/CloudMusic");
        assert_eq!(normalize("C:/Users/example/Music"), "C:/Users/example/Music");
        assert_eq!(normalize(" C:\\x "), "C:/x");
    }

    #[test]
    fn drive_letter_and_unc_detection() {
        assert_eq!(drive_letter("d:/x"), Some('D'));
        assert_eq!(drive_letter("\\\\srv\\share"), None);
        assert!(is_unc("\\\\srv\\share"));
        assert!(!is_unc("D:/x"));
    }

    #[test]
    fn expand_vars_keeps_unknown_variables_verbatim() {
        let lookup = |n: &str| match n {
            "APPDATA" => Some("C:/Users/example/AppData/Roaming".to_string()),
            _ => None,
        };
        assert_eq!(
            expand_vars("%APPDATA%/Pioneer", &lookup),
            "C:/Users/example/AppData/Roaming/Pioneer"
        );
        assert_eq!(expand_vars("%NOPE%/x", &lookup), "%NOPE%/x");
    }

    #[test]
    fn found_when_directory_has_entries() {
        let env = FakeEnv::windows_like().dir("C:/Users/example/Music", 12);
        let out = classify_dir(&env, "C:/Users/example/Music");
        assert_eq!(out.state, State::Found);
        assert_eq!(out.entries, Some(12));
        assert!(out.detail.contains("未递归"));
    }

    #[test]
    fn empty_directory_is_its_own_reason() {
        let env = FakeEnv::windows_like().dir("C:/Users/example/Downloads", 0);
        let out = classify_dir(&env, "C:/Users/example/Downloads");
        assert_eq!(out.state, State::DirectoryEmpty);
        assert!(out.detail.contains("一个条目都没有"));
    }

    #[test]
    fn denied_is_its_own_reason_and_never_asks_for_elevation() {
        let env = FakeEnv::windows_like().dir_err("C:/locked", ProbeError::AccessDenied);
        let out = classify_dir(&env, "C:/locked");
        assert_eq!(out.state, State::PermissionDenied);
        assert!(out.detail.contains("不提权"));
    }

    #[test]
    fn missing_on_present_drive_is_stale_config() {
        let env = FakeEnv::windows_like();
        let out = classify_dir(&env, "C:/Users/example/Old");
        assert_eq!(out.state, State::ConfigStale);
        assert!(out.detail.contains("配置已过期"));
    }

    #[test]
    fn missing_on_absent_drive_is_offline_disk() {
        let env = FakeEnv::windows_like();
        let out = classify_dir(&env, "D:/CloudMusic");
        assert_eq!(out.state, State::DiskOffline);
        assert!(out.detail.contains("不可用"));
    }

    #[test]
    fn unc_path_that_is_unreachable_is_offline_not_stale() {
        let env = FakeEnv::windows_like();
        let out = classify_dir(&env, "\\\\nas\\music");
        assert_eq!(out.state, State::DiskOffline);
    }

    #[test]
    fn unexpected_value_type_is_unsupported_version() {
        let env = FakeEnv::windows_like().path_err("C:/x", ProbeError::Other("reg_type_4".into()));
        let out = classify_dir(&env, "C:/x");
        assert_eq!(out.state, State::UnsupportedVersion);
    }

    #[test]
    fn file_probe_only_checks_existence() {
        let env = FakeEnv::windows_like()
            .file("C:/Users/example/AppData/Roaming/Pioneer/rekordbox/master.db");
        let out = classify_file(
            &env,
            "C:/Users/example/AppData/Roaming/Pioneer/rekordbox/master.db",
        );
        assert_eq!(out.state, State::Found);
        assert!(out.detail.contains("不打开"));
    }

    #[test]
    fn bounded_probe_only_touches_drive_root_depth_one() {
        let env = FakeEnv::windows_like()
            .drive('D', DriveKind::Fixed)
            .dir("D:/CloudMusic", 621)
            .dir("C:/Music", 4);
        let (hits, checked, drives_seen) = bounded_drive_probe(&env, &PROBE_NAMES);
        assert_eq!(drives_seen, 2);
        assert_eq!(checked, 2 * PROBE_NAMES.len());
        assert!(checked <= MAX_PROBE_PATHS);
        let paths: Vec<&str> = hits.iter().map(|h| h.path.as_str()).collect();
        assert!(paths.contains(&"D:/CloudMusic"));
        assert!(paths.contains(&"C:/Music"));
        // 每条被探测的路径都必须是 `<盘符>:/<固定名称>`（深度 1，不递归）
        for probed in env.probed_paths() {
            if let Some(p) = probed.strip_prefix("meta:") {
                let parts: Vec<&str> = p.split('/').collect();
                assert_eq!(parts.len(), 2, "探测越界：{p}");
                assert!(PROBE_NAMES.contains(&parts[1]), "探测了非固定名称：{p}");
            }
        }
    }

    #[test]
    fn file_where_directory_expected_is_machine_readable() {
        // 真机证据：%LOCALAPPDATA%\Netease\CloudMusic\info 是文件而不是目录
        let env =
            FakeEnv::windows_like().file("C:/Users/example/AppData/Local/Netease/CloudMusic/info");
        let out = classify_dir(&env, "C:/Users/example/AppData/Local/Netease/CloudMusic/info");
        assert_eq!(out.state, State::UnsupportedVersion);
        assert_eq!(out.reason, Some(REASON_NOT_A_DIR));
        assert!(out.detail.contains("它是文件、不是目录"));
        // 用户手选时措辞换成对着用户说话
        let user = adjust_missing(out, MissingKind::UserChoice);
        assert!(user.detail.contains("你手选的"), "{}", user.detail);
        assert!(user.detail.contains("改选目录"));
    }

    #[test]
    fn directory_where_file_expected_is_machine_readable() {
        let env = FakeEnv::windows_like().dir("C:/x/master.db", 3);
        let out = classify_file(&env, "C:/x/master.db");
        assert_eq!(out.state, State::UnsupportedVersion);
        assert_eq!(out.reason, Some(REASON_NOT_A_FILE));
        assert!(out.detail.contains("它是目录、不是文件"));
    }

    #[test]
    fn bounded_probe_hits_carry_their_fixed_name() {
        let env = FakeEnv::windows_like().dir("C:/CloudMusic", 3);
        let (hits, _, _) = bounded_drive_probe(&env, &PROBE_NAMES);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "CloudMusic");
        assert_eq!(hits[0].drive, 'C');
        assert_eq!(hits[0].drive_kind, DriveKind::Fixed);
    }

    #[test]
    fn bounded_probe_reports_empty_and_denied_as_non_hits() {
        let env = FakeEnv::windows_like().dir("C:/CloudMusic", 0);
        let (hits, _, _) = bounded_drive_probe(&env, &PROBE_NAMES);
        // C:/CloudMusic 空目录 → 不算命中，但底层原因仍是 directory_empty
        assert!(hits.is_empty());
        assert_eq!(
            classify_dir(&env, "C:/CloudMusic").state,
            State::DirectoryEmpty
        );
    }
}
