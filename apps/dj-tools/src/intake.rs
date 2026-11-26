// SPDX-License-Identifier: GPL-3.0-or-later
//! 面向普通人的「智能化准备」层：只读列出「今天下载的音乐」、展开拖入的文件、
//! 在开始之前先给出一份人话清单，并检查写库前的环境状态。
//!
//! 边界（与整机铁律一致）：
//! * 只读：不打开音乐内容、不改原文件、不写曲库、不联网；
//! * 只有本工具自己的运行数据目录会被写（来源目录与自动载入开关，均由用户动作触发）；
//! * 用户点「开始」之前不产生任何破坏性动作；入库、分类等还没有后端的能力一律
//!   以「还没做好 + 计划做什么 + 现在能不能写入 + 一个下一步按钮」呈现。
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_identity_cover::public_source::origin;
use std::collections::{BTreeMap, BTreeSet};

/// 与本地选择器一致的候选扩展名：普通音频 + 加密包。
const AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "flac", "mp3", "m4a", "aac", "aiff", "aif", "ogg", "opus", "wma", "wv", "caf", "ape",
];
const ENCRYPTED_PREFIXES: &[&str] = &[
    "ncm", "qmc", "mflac", "mgg", "mmp4", "tkm", "kgm", "kgg", "vpr", "kwm", "bkc",
];
const MAX_DEPTH: usize = 3;
const MAX_VISITED: usize = 40_000;
const MAX_DIRECTORIES: usize = 4_000;
const MAX_LISTED: usize = 400;
const MAX_DROP_FILES: usize = 2_000;
const MAX_FOLDERS: usize = 32;
const RECORD_LIMIT: usize = 200;
const CONFIG_FILE: &str = "来源目录.json";
/// 刚下载完、还在被写入的文件先不列出来（参考成熟工具会给新文件留一小段稳定期）。
const SETTLE_SECONDS: u64 = 5;

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}
pub(super) fn is_encrypted(path: &Path) -> bool {
    let ext = extension(path);
    ENCRYPTED_PREFIXES.iter().any(|p| ext.starts_with(p))
}
pub(super) fn is_audio_file(path: &Path) -> bool {
    AUDIO_EXTENSIONS.contains(&extension(path).as_str())
}
/// What the user would call this file. Plain words only; no format jargon.
pub(super) fn kind_label(path: &Path) -> &'static str {
    if is_encrypted(path) {
        "加密歌曲（要先解包）"
    } else {
        "音乐文件"
    }
}
fn candidate(path: &Path) -> bool {
    is_encrypted(path) || is_audio_file(path)
}
fn normalized(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}
fn same(a: &Path, b: &Path) -> bool {
    normalized(a) == normalized(b)
}
fn inside(path: &Path, root: &Path) -> bool {
    if same(path, root) {
        return true;
    }
    normalized(path).starts_with(&format!("{}\\", normalized(root)))
}

// ---------------------------------------------------------------------------
// 时间窗：今天 / 近 3 天 / 本周 / 自定义（最近 N 天）。默认今天。
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Window {
    Today,
    Last3Days,
    ThisWeek,
    Custom { days: u32 },
}
impl Window {
    pub(super) fn parse(name: &str, days: Option<u32>) -> Result<Self> {
        match name {
            "" | "today" => Ok(Self::Today),
            "last3" => Ok(Self::Last3Days),
            "week" => Ok(Self::ThisWeek),
            "custom" => match days.unwrap_or(7) {
                1..=365 => Ok(Self::Custom {
                    days: days.unwrap_or(7),
                }),
                _ => Err("时间范围请在 1 到 365 天之间选择".into()),
            },
            _ => Err("时间范围选择已变化，请重新选择".into()),
        }
    }
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Last3Days => "last3",
            Self::ThisWeek => "week",
            Self::Custom { .. } => "custom",
        }
    }
    pub(super) fn label(self) -> String {
        match self {
            Self::Today => "今天".into(),
            Self::Last3Days => "近 3 天".into(),
            Self::ThisWeek => "本周".into(),
            Self::Custom { days } => format!("最近 {days} 天"),
        }
    }
    pub(super) fn windows() -> Value {
        json!([
            {"id":"today","label":"今天"},
            {"id":"last3","label":"近 3 天"},
            {"id":"week","label":"本周"},
            {"id":"custom","label":"自定义（最近几天）"}
        ])
    }
}

/// Local clock read once per scan: local seconds since midnight plus weekday.
#[derive(Clone, Copy, Debug)]
pub(super) struct LocalClock {
    pub unix: u64,
    pub since_midnight: u64,
    /// 0 = Sunday, matching the Windows weekday field.
    pub weekday: u32,
}
impl LocalClock {
    pub(super) fn from_parts(unix: u64, hour: u32, minute: u32, second: u32, weekday: u32) -> Self {
        Self {
            unix,
            since_midnight: u64::from(hour) * 3600 + u64::from(minute) * 60 + u64::from(second),
            weekday: weekday % 7,
        }
    }
    fn midnight(&self) -> u64 {
        self.unix.saturating_sub(self.since_midnight)
    }
}
/// Start of the chosen window as a local wall-clock boundary. China has no
/// daylight saving time; the boundary is documented as local midnight based.
pub(super) fn window_start(window: Window, clock: LocalClock) -> u64 {
    let midnight = clock.midnight();
    match window {
        Window::Today => midnight,
        Window::Last3Days => midnight.saturating_sub(2 * 86_400),
        Window::ThisWeek => {
            let days_since_monday = (clock.weekday + 6) % 7;
            midnight.saturating_sub(u64::from(days_since_monday) * 86_400)
        }
        Window::Custom { days } => midnight.saturating_sub(u64::from(days.max(1) - 1) * 86_400),
    }
}
/// 「今天 10:23」「昨天 21:02」「3 天前 08:15」——给人看的时间，不出现时间码。
pub(super) fn friendly_time(modified: u64, clock: LocalClock) -> String {
    let (day, rest) = if modified >= clock.midnight() {
        (0, modified - clock.midnight())
    } else {
        let back = clock.midnight() - modified;
        ((back / 86_400) + 1, 86_400 - (back % 86_400))
    };
    let rest = rest % 86_400;
    let stamp = format!("{:02}:{:02}", rest / 3600, (rest % 3600) / 60);
    match day {
        0 => format!("今天 {stamp}"),
        1 => format!("昨天 {stamp}"),
        n => format!("{n} 天前 {stamp}"),
    }
}

#[cfg(windows)]
fn local_clock() -> Result<LocalClock> {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct SystemTime {
        year: u16,
        month: u16,
        weekday: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(target: *mut SystemTime);
    }
    let mut now = SystemTime::default();
    unsafe { GetLocalTime(&mut now) };
    let unix = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    Ok(LocalClock::from_parts(
        unix,
        u32::from(now.hour),
        u32::from(now.minute),
        u32::from(now.second),
        u32::from(now.weekday),
    ))
}

#[cfg(not(windows))]
fn local_clock() -> Result<LocalClock> {
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    Ok(LocalClock {
        unix,
        since_midnight: unix % 86_400,
        weekday: 0,
    })
}

// ---------------------------------------------------------------------------
// 来源目录：常见位置 + 用户添加；自动识别平台下载目录仍未完成。
// ---------------------------------------------------------------------------

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Settings {
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    #[serde(default)]
    pub auto_load_today: bool,
}
fn config_path(c: &Controller) -> PathBuf {
    c.state.join(CONFIG_FILE)
}
pub(super) fn settings(c: &Controller) -> Settings {
    let path = config_path(c);
    let Ok(pin) = ReadOnlyFile::open(&path) else {
        return Settings::default();
    };
    let Ok(mut value) = pin
        .raw_limit(64 * 1024)
        .and_then(|raw| serde_json::from_slice::<Settings>(&raw).map_err(|e| e.to_string()))
    else {
        // An unreadable settings file never blocks the tools; defaults stay.
        return Settings::default();
    };
    value.folders.truncate(MAX_FOLDERS);
    value
}
fn save_settings(c: &Controller, settings: &Settings) -> Result<()> {
    data_directory(&c.state)?;
    fs::create_dir_all(&c.state).map_err(|e| e.to_string())?;
    let path = config_path(c);
    let temporary = c.state.join(format!("{CONFIG_FILE}.tmp"));
    let document = json!({
        "schema":"mixtape.dj-source-folders.v1",
        "folders":settings.folders,
        "auto_load_today":settings.auto_load_today,
        "write_access":"settings_only",
        "note":"这里只记录「去哪里找今天下载的音乐」和是否在启动时自动加入清单；不记录音乐内容。"
    });
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&temporary)
        .map_err(|e| e.to_string())?;
    use std::io::Write;
    file.write_all(&serde_json::to_vec(&document).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    fs::rename(&temporary, &path).map_err(|e| e.to_string())
}

fn user_profile() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}
/// Common locations only: the downloads folder and the desktop. Platform
/// download folders are discovered by the source-discovery work, which is not
/// finished yet; that gap is shown to the user instead of being guessed.
fn common_folders() -> Vec<(PathBuf, &'static str)> {
    let Some(home) = user_profile() else {
        return vec![];
    };
    vec![
        (home.join("Downloads"), "下载文件夹"),
        (home.join("Desktop"), "桌面"),
    ]
}
pub(super) fn folder_rows(c: &Controller) -> Value {
    let settings = settings(c);
    let mut rows = vec![];
    for (path, label) in common_folders() {
        if path.is_dir() {
            rows.push(json!({"kind":"common","label":label,"path":path}));
        }
    }
    for (index, path) in settings.folders.iter().enumerate() {
        rows.push(json!({"kind":"added","index":index,"label":format!(
            "你添加的文件夹：{}",
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        ),"path":path}));
    }
    json!(rows)
}
pub(super) fn add_folder(c: &mut Controller, path: PathBuf) -> Result<()> {
    data_directory(&path)?;
    huaidj_conversion_outcome::validate_local_path(&path)?;
    huaidj_identity_cover::source_index::no_links(&path)?;
    if !path.is_dir() {
        return Err("请选择文件夹，而不是单个文件".into());
    }
    if inside(&path, &c.state) || inside(&path, &c.output) {
        return Err("这个文件夹是本工具自己的存放位置，不能作为音乐来源".into());
    }
    let mut settings = settings(c);
    if settings.folders.iter().any(|p| same(p, &path)) {
        return Ok(());
    }
    if settings.folders.len() >= MAX_FOLDERS {
        return Err("添加的文件夹太多，请先移除几个再试".into());
    }
    settings.folders.push(path);
    save_settings(c, &settings)
}
pub(super) fn remove_folder(c: &mut Controller, index: usize) -> Result<()> {
    let mut settings = settings(c);
    if index >= settings.folders.len() {
        return Err("这个文件夹已经不在列表里了".into());
    }
    settings.folders.remove(index);
    save_settings(c, &settings)
}
pub(super) fn set_auto_load(c: &mut Controller, enabled: bool) -> Result<()> {
    let mut settings = settings(c);
    settings.auto_load_today = enabled;
    save_settings(c, &settings)
}

// ---------------------------------------------------------------------------
// 只读扫描：按文件时间列出新音乐（含加密包）。
// ---------------------------------------------------------------------------

struct Walk {
    items: Vec<Value>,
    visited: usize,
    directories: usize,
    capped: bool,
    unreadable: usize,
}
impl Walk {
    fn new() -> Self {
        Self {
            items: vec![],
            visited: 0,
            directories: 0,
            capped: false,
            unreadable: 0,
        }
    }
    fn full(&self) -> bool {
        self.visited >= MAX_VISITED || self.directories >= MAX_DIRECTORIES || self.items.len() >= MAX_LISTED
    }
}
/// 一次扫描的固定条件：看哪些位置、从什么时候起、现在几点。
struct Scope<'a> {
    skip_state: &'a Path,
    skip_output: &'a Path,
    since: u64,
    now: u64,
    clock: LocalClock,
}
fn collect(root: &Path, scope: &Scope, walk: &mut Walk) {
    if walk.full() {
        walk.capped = true;
        return;
    }
    if inside(root, scope.skip_state) || inside(root, scope.skip_output) {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        walk.unreadable += 1;
        return;
    };
    walk.directories += 1;
    for entry in entries.flatten() {
        if walk.full() {
            walk.capped = true;
            return;
        }
        walk.visited += 1;
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
                continue;
            }
            collect(&path, scope, walk);
            continue;
        }
        if !candidate(&path) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else { continue };
        let modified = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if modified < scope.since {
            continue;
        }
        if scope.now != u64::MAX && modified > scope.now.saturating_sub(SETTLE_SECONDS) {
            // 还在下载中的文件先不列出；扫描说明里会写清这一点。
            continue;
        }
        walk.items.push(json!({
            "path":path,
            "name":path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            "folder":path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "kind":kind_label(&path),
            "encrypted":is_encrypted(&path),
            "bytes":metadata.len(),
            "modified":modified,
            "modified_text":friendly_time(modified, scope.clock)
        }));
        if walk.items.len() >= MAX_LISTED {
            walk.capped = true;
        }
    }
}

/// 只读扫描这次时间窗内的新音乐。不打开文件内容，不修改任何东西。
pub(super) fn scan(c: &Controller, window: Window, processed: &BTreeMap<String, Value>) -> Result<Value> {
    let clock = local_clock()?;
    let since = window_start(window, clock);
    let settings = settings(c);
    let mut roots = common_folders()
        .into_iter()
        .map(|(path, label)| (path, label.to_string(), "common", None))
        .collect::<Vec<_>>();
    for (index, path) in settings.folders.iter().enumerate() {
        let label = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        roots.push((
            path.clone(),
            format!("你添加的文件夹：{label}"),
            "added",
            Some(index),
        ));
    }
    let mut walk = Walk::new();
    let mut directories = vec![];
    let mut seen = BTreeSet::new();
    for (path, label, kind, index) in roots {
        if !seen.insert(normalized(&path)) {
            continue;
        }
        let state = if !path.exists() {
            "没有这个文件夹"
        } else if !path.is_dir() {
            "不是文件夹"
        } else if inside(&path, &c.state) || inside(&path, &c.output) {
            "已跳过（是本工具的存放位置）"
        } else {
            "已读取"
        };
        if state == "已读取" {
            collect(
                &path,
                &Scope {
                    skip_state: &c.state,
                    skip_output: &c.output,
                    since,
                    now: clock.unix,
                    clock,
                },
                &mut walk,
            );
        }
        directories.push(json!({"path":path,"label":label,"kind":kind,"index":index,"state":state}));
    }
    let mut items = walk.items;
    for item in items.iter_mut() {
        let key = item["path"]
            .as_str()
            .map(|p| normalized(Path::new(p)))
            .unwrap_or_default();
        if let Some(evidence) = processed.get(&key) {
            item["already_processed"] = json!(true);
            item["processed_basis"] = evidence.clone();
        } else {
            item["already_processed"] = json!(false);
        }
    }
    items.sort_by(|a, b| b["modified"].as_u64().cmp(&a["modified"].as_u64()));
    let listed = items.len();
    Ok(json!({
        "schema":"mixtape.dj-intake-scan.v1",
        "window":window.id(),
        "window_label":window.label(),
        "since":since,
        "since_text":format!("从{} 00:00 起", if window.id()=="today" {"今天"} else {"这个范围的起点"}),
        "directories":directories,
        "items":items,
        "found":listed,
        "listed":listed,
        "limit_reached":walk.capped,
        "unreadable_directories":walk.unreadable,
        "scan_performed":true,
        "audio_read":false,
        "file_write":false,
        "database_write":false,
        "automatic_scan":false,
        "note":format!("只看了文件的位置和修改时间；没有打开音乐内容，也没有改动任何文件。刚下载完的文件会在 {SETTLE_SECONDS} 秒后出现在这里。"),
        "source_discovery":source_discovery_card()
    }))
}

/// 「自动找出各平台的下载文件夹」能力卡：真动作。点它就跑一次后端
/// `huaidj-source-discovery` 的只读发现（注册表 / 平台配置 / rekordbox 配置 /
/// 盘根固定名称有限探测），找到的多个来源由 [`discovery_view`] 列出，谁都不预选。
pub(super) fn source_discovery_card() -> Value {
    json!({
        "state":"ready",
        "title":"自动找出各平台的下载文件夹",
        "note":"点下面的按钮：只读看一眼系统记录与已安装音乐软件（网易云、酷狗、QQ 音乐、rekordbox）的设置，把找到的下载/曲库文件夹都列出来，由你决定加哪些。",
        "boundary":"只看固定范围：系统登记的文件夹、已安装软件的配置、每个磁盘根目录下的固定名称（深度 1）；不扫全盘、不改任何文件、不联网，也不会替你预先勾选。",
        "action":{"label":"自动找出下载文件夹","kind":"discover_folders"}
    })
}

/// 跑一次「自动只读发现」，把结果整理成界面视图存进控制器。
/// 只读且不预选：不改注册表、不改用户文件、不写曲库、不联网（见 D14 硬约束）。
pub(super) fn discover_folders(c: &mut Controller) -> Result<()> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let report = huaidj_source_discovery::scan(
        &huaidj_source_discovery::env::RealEnv,
        &huaidj_source_discovery::ScanOptions {
            probe: true,
            manual: vec![],
            selected_ids: vec![],
            now_unix: now,
        },
    );
    let existing = settings(c).folders;
    c.source_discovery = Some(discovery_view(&report, &existing));
    Ok(())
}

/// 把一份发现报告整理成界面视图：找到的多个来源逐条列出（路径、依据、是否本机
/// 核实过、条目数），找不到的用白话说明；`preselection` 恒为 `none`。
pub(super) fn discovery_view(
    report: &huaidj_source_discovery::DiscoveryReport,
    existing: &[PathBuf],
) -> Value {
    use huaidj_source_discovery::{HintSource, SlotKind, State};
    let mut found = vec![];
    let mut missing = vec![];
    let mut seen_platforms: Vec<String> = vec![];
    for slot in &report.sources {
        if slot.state.is_found() {
            let path = slot.path.clone().unwrap_or_default();
            if path.is_empty() {
                continue;
            }
            let pathbuf = PathBuf::from(&path);
            let already = existing.iter().any(|p| same(p, &pathbuf));
            let music_folder = matches!(slot.kind, SlotKind::DownloadDir | SlotKind::LibraryDir);
            let addable = !already && music_folder && pathbuf.is_dir();
            found.push(json!({
                "id": slot.id,
                "platform": slot.platform.code(),
                "platform_label": slot.platform.label_zh(),
                "kind": slot.kind.code(),
                "kind_label": slot.kind.label_zh(),
                "basis": slot.basis.code(),
                "basis_label": slot.basis.label_zh(),
                "hint_source": slot.hint_source.code(),
                "hint_label": slot.hint_source.label_zh(),
                "verified": slot.hint_source == HintSource::VerifiedOnHost,
                "path": path,
                "entries": slot.entries,
                "entries_text": entries_text(slot.entries, slot.entries_truncated),
                "addable": addable,
                "already_added": already,
                "music_folder": music_folder,
                "detail": slot.detail,
                "evidence": slot.evidence,
            }));
        } else {
            let platform_label = slot.platform.label_zh().to_string();
            if slot.state == State::NotConfigured {
                // 同一平台「没装/没配过」只讲一遍，避免同一句话重复三遍。
                if seen_platforms.contains(&platform_label) {
                    continue;
                }
                seen_platforms.push(platform_label.clone());
            }
            missing.push(json!({
                "platform": slot.platform.code(),
                "platform_label": platform_label,
                "kind_label": slot.kind.label_zh(),
                "state": slot.state.code(),
                "path": slot.path,
                "sentence": missing_sentence(slot),
                "detail": slot.detail,
            }));
        }
    }
    let found_count = found.len();
    let missing_count = missing.len();
    json!({
        "schema":"mixtape.dj-folder-discovery.v1",
        "status_line": report.status_line,
        "quality_note": report.quality.note,
        "module_version": report.module_version,
        "found": found,
        "found_count": found_count,
        "missing": missing,
        "missing_count": missing_count,
        "preselection":"none",
        "selection_rule":"发现阶段不预选：所有来源默认没勾选；勾选后才加入来源文件夹",
        "note":"找到的都列在这里了，谁都没预先勾选；勾好再点「把勾选的加入来源文件夹」。",
        "scope":"只看固定范围：注册表白名单键、平台配置、rekordbox 配置、每个磁盘根目录下的固定名称（深度 1）；不扫全盘。",
        "scan_scope": serde_json::to_value(&report.scan_scope).unwrap_or(Value::Null)
    })
}

/// 找不到的白话原因（用 D14 的六类状态分类；能带上平台名或盘符就带上）。
fn missing_sentence(slot: &huaidj_source_discovery::SourceSlot) -> String {
    use huaidj_source_discovery::State;
    let platform = slot.platform.label_zh();
    match slot.state {
        State::NotConfigured => format!("你机器上没找到{platform}，所以不查它。"),
        State::ConfigStale => format!("{platform}的设置里写过这个目录，现在不在了（设置过期）；要用它就去{platform}里确认一下下载位置。"),
        State::DiskOffline => match slot.path.as_deref().and_then(drive_hint) {
            Some(drive) => format!("{drive}现在不在（没插上、没挂载或已断开）。"),
            None => "它所在的磁盘或网络位置现在不在（没插上、没挂载或已断开）。".to_owned(),
        },
        State::PermissionDenied => "没权限看这个目录，先跳过（程序不会提权去硬闯）。".to_owned(),
        State::DirectoryEmpty => "这个目录是空的，先跳过。".to_owned(),
        State::UnsupportedVersion => format!("{platform}的这个位置长得不一样（可能是新版本），先跳过。"),
        State::Found => String::new(),
    }
}

/// 路径里的盘符（`Z:/…` → `Z: 盘`），用于「Z: 盘现在不在」这种白话。
fn drive_hint(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        Some(format!("{}: 盘", (bytes[0] as char).to_ascii_uppercase()))
    } else {
        None
    }
}

/// 「里面 N 项」（只数一级，不递归）；被上限截断时说「至少有」。
fn entries_text(entries: Option<usize>, truncated: bool) -> Option<String> {
    entries.map(|n| {
        if truncated {
            format!("里面至少有 {n} 项")
        } else {
            format!("里面 {n} 项")
        }
    })
}

/// 把用户勾选的发现来源加入来源文件夹 —— 走现有 [`add_folder`] 路径（同一套
/// 校验、同一个上限），不勾就什么都不加；界面上没有任何预选。
pub(super) fn add_discovered(c: &mut Controller, ids: &[String]) -> Result<()> {
    if ids.is_empty() {
        return Err("请先勾选要加入的文件夹，再点加入".into());
    }
    let mut view = c
        .source_discovery
        .clone()
        .ok_or("请先点「自动找出下载文件夹」，再选择要加入的文件夹")?;
    let rows = view["found"].as_array().cloned().unwrap_or_default();
    let mut added = 0usize;
    let mut already = 0usize;
    let mut failed: Vec<String> = vec![];
    for id in ids {
        let Some(row) = rows.iter().find(|row| row["id"] == json!(id.as_str())) else {
            failed.push("有一条选择已经过期，请重新点「自动找出下载文件夹」".to_owned());
            continue;
        };
        if row["already_added"] == json!(true) {
            already += 1;
            continue;
        }
        if row["addable"] != json!(true) {
            failed.push(format!(
                "「{}」不是可以加入的音乐文件夹",
                row["kind_label"].as_str().unwrap_or("这一条")
            ));
            continue;
        }
        let Some(path) = row["path"].as_str().map(PathBuf::from) else {
            failed.push("这一条没有可用的文件夹路径".to_owned());
            continue;
        };
        if settings(c).folders.iter().any(|p| same(p, &path)) {
            already += 1;
            continue;
        }
        match add_folder(c, path) {
            Ok(()) => added += 1,
            Err(e) => failed.push(e),
        }
    }
    let folders = settings(c).folders;
    let updated = view["found"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|mut row| {
            let in_list = row["path"]
                .as_str()
                .map(PathBuf::from)
                .is_some_and(|p| folders.iter().any(|f| same(f, &p)));
            if in_list {
                row["already_added"] = json!(true);
                row["addable"] = json!(false);
            }
            row
        })
        .collect::<Vec<_>>();
    view["found_count"] = json!(updated.len());
    view["found"] = json!(updated);
    let mut message = format!("已加入 {added} 个文件夹。");
    if already > 0 {
        message.push_str(&format!("有 {already} 个已经在清单里，没有重复加。"));
    }
    if !failed.is_empty() {
        message.push_str(&format!(
            "有 {} 条没能加入：{}",
            failed.len(),
            failed.join("；")
        ));
    }
    message.push_str("「查找下载的音乐」现在会把它们一起看。");
    view["added"] = json!({"count":added,"already":already,"failed":failed,"message":message});
    c.source_discovery = Some(view);
    Ok(())
}

// ---------------------------------------------------------------------------
// 写入前唯一一次确认之后：只关 rekordbox 的后台小助手（rekordboxAgent.exe）。
// ---------------------------------------------------------------------------

/// 用户点过唯一一次确认之后由工具自己动手：只结束后台小助手，绝不碰主程序或
/// 别的进程（双重匹配见 [`crate::rb_agent`]）。结束完重新看一眼进程状态，
/// 让调用方（写库流程）决定是否继续。没有小助手在跑时是空操作。
pub(super) fn stop_rekordbox_agent() -> Result<Value> {
    let outcome = crate::rb_agent::stop_rekordbox_agents();
    let state = match huaidj_rekordbox_scope::closed::classify() {
        Ok(state) => state.as_str().to_owned(),
        Err(_) => "unknown".to_owned(),
    };
    Ok(json!({
        "schema":"mixtape.dj-rekordbox-agent-stop.v1",
        "stopped":outcome.stopped.iter().map(|p|json!({"pid":p.pid,"name":p.name,"path":p.path})).collect::<Vec<_>>(),
        "failed":outcome.failed.iter().map(|p|json!({"pid":p.pid,"name":p.name,"path":p.path})).collect::<Vec<_>>(),
        "process_state_after":state,
        "message":outcome.message()
    }))
}

// ---------------------------------------------------------------------------
// 拖入展开：文件夹里的音乐一并加入，非音乐文件如实跳过。
// ---------------------------------------------------------------------------

pub(super) fn expand_drop(paths: &[PathBuf]) -> Value {
    let mut files = vec![];
    let mut folders = vec![];
    let mut skipped = vec![];
    let mut seen = BTreeSet::new();
    let mut walk = Walk::new();
    let clock = LocalClock::from_parts(0, 0, 0, 0, 0);
    for path in paths {
        if path.is_dir() {
            folders.push(path.to_string_lossy().into_owned());
            walk.items.clear();
            walk.capped = false;
            // 拖入是用户明确的动作：不设时间窗，也不给新文件留稳定期。
            collect(
                path,
                &Scope {
                    skip_state: Path::new(""),
                    skip_output: Path::new(""),
                    since: 0,
                    now: u64::MAX,
                    clock,
                },
                &mut walk,
            );
            for item in &walk.items {
                let Some(candidate_path) = item["path"].as_str().map(PathBuf::from) else {
                    continue;
                };
                if files.len() >= MAX_DROP_FILES {
                    break;
                }
                if seen.insert(normalized(&candidate_path))
                    && huaidj_conversion_outcome::validate_local_path(&candidate_path).is_ok()
                    && huaidj_identity_cover::source_index::no_links(&candidate_path).is_ok()
                {
                    files.push(candidate_path);
                }
            }
            if walk.items.is_empty() {
                skipped.push(json!({"path":path,"reason":"这个文件夹里没有找到音乐文件"}));
            }
        } else if candidate(path) {
            if files.len() >= MAX_DROP_FILES {
                skipped.push(json!({"path":path,"reason":"一次加入的音乐太多，请分批拖入"}));
                continue;
            }
            if huaidj_conversion_outcome::validate_local_path(path).is_err()
                || huaidj_identity_cover::source_index::no_links(path).is_err()
                || !path.is_file()
            {
                skipped.push(json!({"path":path,"reason":"这个位置暂时读不到"}));
                continue;
            }
            if seen.insert(normalized(path)) {
                files.push(path.clone());
            }
        } else {
            skipped.push(json!({"path":path,"reason":"不是音乐文件"}));
        }
    }
    json!({"files":files,"folders":folders,"skipped":skipped,"capped":files.len() >= MAX_DROP_FILES})
}

// ---------------------------------------------------------------------------
// 已经处理过的音乐：来自本工具保存的处理记录（逐份核验后才算依据）。
// ---------------------------------------------------------------------------

pub(super) fn processed(c: &Controller) -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    let folder = c.state.join("最近处理");
    let Ok(entries) = fs::read_dir(&folder) else {
        return map;
    };
    let mut dirs = vec![];
    for entry in entries.flatten().take(RECORD_LIMIT) {
        let path = entry.path();
        if path.join("record.json").is_file() {
            dirs.push(path);
        }
    }
    dirs.sort();
    for dir in dirs {
        let Some(id) = dir.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if !id.starts_with("task-") || id.len() > 100 {
            continue;
        }
        let Ok(pin) = ReadOnlyFile::open(&dir.join("record.json")) else {
            continue;
        };
        let Ok(raw) = pin.raw_limit(4 * 1024 * 1024) else {
            continue;
        };
        let Ok(document) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        if origin::verify_recent_task(&c.state, &dir, &document).is_err() {
            continue;
        }
        let report = &document["report"];
        let saved_at = document["saved_at"].as_u64().unwrap_or(0);
        let task = report["adapter_task"].as_str().unwrap_or("").to_owned();
        if let Some(outputs) = report["outputs"].as_array() {
            for row in outputs {
                let Some(source) = row["source"]["path"].as_str().map(PathBuf::from) else {
                    continue;
                };
                map.entry(normalized(&source)).or_insert_with(|| {
                    json!({
                        "reason":"上次已经处理过这首，并且已经有了新的副本",
                        "output":row["output"]["path"],
                        "task":task,
                        "saved_at":saved_at
                    })
                });
            }
        }
        for row in document["files"].as_array().into_iter().flatten() {
            let Some(source) = row.as_str().map(PathBuf::from) else {
                continue;
            };
            map.entry(normalized(&source)).or_insert_with(|| {
                json!({
                    "reason":"处理记录里已经有这首音乐",
                    "task":task,
                    "saved_at":saved_at
                })
            });
        }
    }
    map
}

/// 保存的检查记录里已经有的音质线索（只读引用，不改写任何结论）。
pub(super) fn quality_notes(c: &Controller) -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    let folder = c.state.join("最近处理");
    let Ok(entries) = fs::read_dir(&folder) else {
        return map;
    };
    let mut dirs = vec![];
    for entry in entries.flatten().take(RECORD_LIMIT) {
        let path = entry.path();
        if path.join("record.json").is_file() {
            dirs.push(path);
        }
    }
    dirs.sort();
    for dir in dirs {
        let Ok(pin) = ReadOnlyFile::open(&dir.join("record.json")) else {
            continue;
        };
        let Ok(raw) = pin.raw_limit(4 * 1024 * 1024) else {
            continue;
        };
        let Ok(document) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        if origin::verify_recent_task(&c.state, &dir, &document).is_err() {
            continue;
        }
        let report = &document["report"];
        if !matches!(report["adapter_task"].as_str(), Some("localcheck" | "audit")) {
            continue;
        }
        for row in report["result"]["items"].as_array().into_iter().flatten() {
            let Some(source) = row["fact"]["path"].as_str().or(row["path"].as_str()) else {
                continue;
            };
            let quality = &row["quality"];
            let clipped = quality["pcm_facts"]["clipped_samples"].as_u64().unwrap_or(0);
            let spectrum = &quality["spectrum"];
            let notes = if spectrum["possible_lossy_transcode_or_filtered_master"] == json!(true) {
                "上次检查看到高频被截断，可能是转码或低通；这只是线索，判断不了真假无损。"
            } else if clipped > 0 {
                "上次检查看到有音量超出的位置，播放时可能失真。"
            } else if quality["scan_status"] == json!("encrypted_unavailable") {
                "上次没能测：这首是加密歌曲。"
            } else if quality["scan_status"] == json!("unsupported") {
                "上次没能测：这个格式暂时不支持检查。"
            } else {
                continue;
            };
            map.entry(normalized(Path::new(source)))
                .or_insert_with(|| json!({"note":notes,"saved_at":document["saved_at"]}));
        }
    }
    map
}

// ---------------------------------------------------------------------------
// 开始前的清单：要做什么、为什么这么挑、以及写库前的状态。
// ---------------------------------------------------------------------------

fn file_row(path: &Path, key: usize, processed: &BTreeMap<String, Value>, notes: &BTreeMap<String, Value>, clock: LocalClock) -> Value {
    let modified = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key_text = normalized(path);
    let already = processed.get(&key_text);
    let mut basis = vec![format!(
        "文件位置：{}",
        path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    )];
    basis.push(format!("加入时间：{}", friendly_time(modified, clock)));
    if is_encrypted(path) {
        basis.push("根据扩展名判断是加密歌曲，开始后先解包再处理。".into());
    } else if is_audio_file(path) {
        basis.push("根据扩展名判断是音乐文件，开始后按所选格式处理。".into());
    }
    if let Some(evidence) = already {
        if let Some(reason) = evidence["reason"].as_str() {
            basis.push(reason.into());
        }
    }
    if let Some(note) = notes.get(&key_text).and_then(|n| n["note"].as_str()) {
        basis.push(note.into());
    }
    json!({
        "key":key,
        "path":path,
        "name":path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        "folder":path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        "kind":kind_label(path),
        "encrypted":is_encrypted(path),
        "already_processed":already.is_some(),
        "basis":basis,
        "quality_note":notes.get(&key_text).map(|n| n["note"].clone()).unwrap_or(Value::Null)
    })
}

/// 试写样本：1~3 首覆盖「新 WAV / 新 MP3 / 库内已有复用」，并说明为什么挑它。
fn sample_picks(rows: &[Value]) -> (Vec<Value>, String) {
    let pick = |index: usize, why: &str, rows: &[Value]| {
        rows.get(index).map(|row| {
            json!({
                "name":row["name"],
                "path":row["path"],
                "kind":row["kind"],
                "why":why
            })
        })
    };
    let mut used = BTreeSet::new();
    let mut picks = vec![];
    let fresh = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row["already_processed"] == json!(false))
        .collect::<Vec<_>>();
    let lossless = fresh.iter().find(|(_, row)| {
        row["encrypted"] == json!(true)
            || is_audio_file(Path::new(row["name"].as_str().unwrap_or_default()))
                && ["wav", "flac", "aiff", "aif", "ape", "caf", "wv"]
                    .contains(&extension(Path::new(row["name"].as_str().unwrap_or_default())).as_str())
    });
    if let Some((index, _)) = lossless {
        used.insert(*index);
        picks.push(
            pick(
                *index,
                "挑这首走「无损来源 → 新 WAV」这条路：体积最大、只要参数不对最容易听出来，先拿它试。",
                rows,
            )
            .unwrap(),
        );
    }
    let lossy = fresh.iter().find(|(index, row)| {
        !used.contains(index)
            && (row["encrypted"] == json!(false)
                && ["mp3", "m4a", "aac", "ogg", "opus", "wma"]
                    .contains(&extension(Path::new(row["name"].as_str().unwrap_or_default())).as_str()))
    });
    if let Some((index, _)) = lossy {
        used.insert(*index);
        picks.push(
            pick(
                *index,
                "挑这首走「有损来源 → 新 MP3」这条路：和上一首不是同一类，用来看这类文件也能正常出结果。",
                rows,
            )
            .unwrap(),
        );
    }
    let reuse = rows
        .iter()
        .enumerate()
        .find(|(index, row)| !used.contains(index) && row["already_processed"] == json!(true));
    if let Some((index, _)) = reuse {
        used.insert(index);
        picks.push(
            pick(
                index,
                "挑这首是因为处理记录里已经有它：用来确认「已经做过的音乐不会被重复处理」，不用重新做整首。",
                rows,
            )
            .unwrap(),
        );
    }
    if needs_an_extra_sample(&picks) {
        if let Some(index) = (0..rows.len()).find(|index| !used.contains(index)) {
            used.insert(index);
            picks.push(
                pick(
                    index,
                    "清单里还需要一首别的文件凑够覆盖：这首的格式和前面几首不一样。",
                    rows,
                )
                .unwrap(),
            );
        }
    }
    let note = if picks.is_empty() {
        "清单里还没有音乐，试写样本等你加了文件再挑。".to_owned()
    } else if !rows.iter().any(|row| row["already_processed"] == json!(true)) {
        format!(
            "这次没有已经处理过的音乐，所以只挑了 {} 首；等做过一次后，会自动补上「库内已有复用」那一首。",
            picks.len()
        )
    } else {
        format!(
            "这 {} 首覆盖了三种情况：新 WAV、新 MP3、库内已有复用。先看它们的结果，再决定要不要整批处理。",
            picks.len()
        )
    };
    (picks, note)
}
fn needs_an_extra_sample(picks: &[Value]) -> bool {
    picks.len() == 1
}

pub(super) fn plan(c: &Controller) -> Result<Value> {
    let clock = local_clock()?;
    let processed = processed(c);
    let notes = quality_notes(c);
    let rows = c
        .files
        .iter()
        .enumerate()
        .map(|(key, path)| file_row(path, key, &processed, &notes, clock))
        .collect::<Vec<_>>();
    let encrypted = rows.iter().filter(|row| row["encrypted"] == json!(true)).count();
    let skipped = rows.iter().filter(|row| row["already_processed"] == json!(true)).count();
    let fresh = rows.len().saturating_sub(skipped);
    let convert = fresh.saturating_sub(encrypted);
    // 同名同样大小 = 看起来是同一首；只提示，不替你删。
    let mut seen = BTreeMap::new();
    let mut duplicates = vec![];
    for row in &rows {
        let name = row["name"].as_str().unwrap_or_default().to_lowercase();
        let bytes = fs::metadata(Path::new(row["path"].as_str().unwrap_or_default()))
            .map(|m| m.len())
            .unwrap_or(0);
        let key = format!("{name}:{bytes}");
        if let Some(first) = seen.get(&key) {
            duplicates.push(json!({
                "first":first,
                "second":row["path"],
                "name":row["name"],
                "bytes":bytes,
                "basis":"两个文件的名称和大小一样，看起来是同一首；程序不会自己删，交给你确认。"
            }));
        } else {
            seen.insert(key, row["path"].clone());
        }
    }
    let suspicious = rows
        .iter()
        .filter(|row| row["quality_note"].is_string())
        .count();
    let covers = cover_state(c);
    let gate = write_gate(c);
    let (samples, sample_note) = sample_picks(&rows);
    let risks = risks(c, &rows);
    let mut parts = vec![];
    if encrypted > 0 {
        parts.push(format!("解密 {encrypted}"));
    }
    if convert > 0 {
        parts.push(format!("转换 {convert}"));
    }
    if skipped > 0 {
        parts.push(format!("跳过 {skipped}（已处理）"));
    }
    let summary = if rows.is_empty() {
        "本次清单还是空的：先拖入或添加音乐，再回来看这里。".to_owned()
    } else if parts.is_empty() {
        format!("本次 {} 首都已经处理过，可以直接跳过。", rows.len())
    } else {
        format!(
            "本次要做 {} 件事：{}；{}。",
            parts.len(),
            parts.join("、"),
            cover_hint(&covers)
        )
    };
    Ok(json!({
        "schema":"mixtape.dj-intake-plan.v1",
        "summary":summary,
        "items":[
            {"id":"decrypt","label":"解包加密歌曲","count":encrypted,"state":if encrypted>0 {"ready"} else {"nothing"},
             "basis":rows.iter().filter(|row| row["encrypted"]==json!(true)).map(|row| row["name"].clone()).collect::<Vec<_>>()},
            {"id":"convert","label":"按所选格式生成新副本","count":convert,"state":if convert>0 {"ready"} else {"nothing"},
             "basis":rows.iter().filter(|row| row["encrypted"]==json!(false)&&row["already_processed"]==json!(false)).map(|row| row["name"].clone()).collect::<Vec<_>>()},
            {"id":"skip","label":"跳过已经处理过的音乐","count":skipped,"state":if skipped>0 {"ready"} else {"nothing"},
             "basis":rows.iter().filter(|row| row["already_processed"]==json!(true)).map(|row| {
                 json!({"name":row["name"],"reason":row["basis"].as_array().into_iter().flatten().filter(|b|b.as_str().is_some_and(|t|t.starts_with("上次")||t.starts_with("处理记录"))).cloned().collect::<Vec<_>>()})
             }).collect::<Vec<_>>()},
            {"id":"covers","label":"补齐缺失封面","count":covers["count"],"state":covers["state"],
             "note":covers["note"],"basis":covers["basis"]},
            {"id":"import","label":"入库 rekordbox","count":Value::Null,"state":"planned",
             "badge":"还没做好",
             "note":"计划做什么：把处理好的音乐和分类歌单列出来，你核对之后再写进 rekordbox。",
             "boundary":"现在还不能写入：入库功能没有可用的后端，点了也不会改你的曲库。",
             "next":{"label":"先做曲库整理","kind":"route","page":"organize"}}
        ],
        "counts":{"total":rows.len(),"encrypted":encrypted,"convert":convert,"skip":skipped,"duplicates":duplicates.len(),"suspicious":suspicious},
        "queue":rows,
        "duplicates":duplicates,
        "samples":samples,
        "samples_note":sample_note,
        "risks":risks,
        "write_gate":gate,
        "confirm":"这是开始之前的清单。点开始之前，程序不会改动任何文件，也不会写入曲库。",
        "start_label":format!("开始处理（{} 首）", fresh.max(1)),
        "fresh":fresh
    }))
}
fn cover_hint(covers: &Value) -> String {
    match covers["state"].as_str() {
        Some("known") => format!("封面要补 {} 首", covers["count"].as_u64().unwrap_or(0)),
        _ => "封面数量要开始扫描后才知道".to_owned(),
    }
}
fn cover_state(c: &Controller) -> Value {
    let Some(report) = c.last.as_ref() else {
        return json!({"state":"unknown","count":Value::Null,
            "note":"这次还没有扫描过封面，所以数量先留白；开始后会先扫描再让你核对。",
            "basis":["依据不足：本次没有封面扫描结果。"]});
    };
    if let Some(auto) = report["automatic_cover"].as_object() {
        let ready = auto.get("ready").and_then(Value::as_u64).unwrap_or(0);
        return json!({"state":"known","count":ready,
            "note":"来自上次封面扫描的结果；开始前保持原样。",
            "basis":["上次封面扫描记录的待补封面数量。"]});
    }
    if let Some(index) = report["local_index"].as_object() {
        let ready = index.get("ready_images").and_then(Value::as_u64).unwrap_or(0);
        return json!({"state":"known","count":ready,
            "note":"来自上次封面清单的待核对图片数量。",
            "basis":["上次封面清单记录。"]});
    }
    json!({"state":"unknown","count":Value::Null,
        "note":"这次还没有扫描过封面，所以数量先留白；开始后会先扫描再让你核对。",
        "basis":["依据不足：本次没有封面扫描结果。"]})
}
/// 预检：能明确说清的就说，说不清的不猜（空间、过长路径、看起来重复的文件）。
fn risks(c: &Controller, rows: &[Value]) -> Value {
    let mut risks = vec![];
    let long = rows
        .iter()
        .filter(|row| row["path"].as_str().map(str::chars).map(|c| c.count()).unwrap_or(0) > 220)
        .count();
    if long > 0 {
        risks.push(json!({
            "id":"long_path","count":long,"state":"warn",
            "text":format!("有 {long} 首音乐的文件夹路径很长，生成新副本时可能放不下；如果处理失败，可以先把它们移到更短的文件夹。"),
            "basis":"按文件完整路径的长度判断（超过 220 个字符）。"
        }));
    }
    let total_bytes = rows
        .iter()
        .filter_map(|row| row["path"].as_str())
        .filter_map(|p| fs::metadata(p).ok())
        .map(|m| m.len())
        .sum::<u64>();
    if let Some(free) = free_space(&c.output) {
        if free < total_bytes.max(1) {
            risks.push(json!({
                "id":"space","count":1,"state":"warn",
                "text":format!("保存位置剩下的空间看起来不够：还差 {}", human_bytes(total_bytes.saturating_sub(free))),
                "basis":"对比了保存位置的剩余空间和本次音乐的总大小；具体需要多少要转换后才知道。"
            }));
        } else {
            risks.push(json!({
                "id":"space","count":0,"state":"ok",
                "text":format!("保存位置剩余空间 {}", human_bytes(free)),
                "basis":"读取了保存位置所在磁盘的可用空间。"
            }));
        }
    }
    json!(risks)
}
fn human_bytes(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.0} MB", value / MB)
    } else {
        format!("{:.0} KB", value / 1024.0)
    }
}
#[cfg(windows)]
fn free_space(path: &Path) -> Option<u64> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            available: *mut u64,
            total: *mut u64,
            total_free: *mut u64,
        ) -> i32;
    }
    use std::os::windows::ffi::OsStrExt;
    for candidate in path.ancestors() {
        if candidate.as_os_str().is_empty() {
            break;
        }
        let name = candidate
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        let mut available = 0u64;
        let mut total = 0u64;
        let mut total_free = 0u64;
        if unsafe {
            GetDiskFreeSpaceExW(name.as_ptr(), &mut available, &mut total, &mut total_free)
        } != 0
        {
            return Some(available);
        }
    }
    None
}
#[cfg(not(windows))]
fn free_space(_: &Path) -> Option<u64> {
    None
}

// ---------------------------------------------------------------------------
// 写库前的红绿灯：只读检查进程、写库锁与曲库文件；判定与 D24 的锁语义一致。
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn exclusively_occupied(path: &Path) -> Option<bool> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            attributes: *mut std::ffi::c_void,
            disposition: u32,
            flags: u32,
            template: *mut std::ffi::c_void,
        ) -> *mut std::ffi::c_void;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        fn GetLastError() -> u32;
    }
    const GENERIC_READ: u32 = 0x8000_0000;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const INVALID: isize = -1;
    let name = path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ,
            0,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if handle as isize == INVALID {
        return match unsafe { GetLastError() } {
            32 | 33 => Some(true), // 正被别的程序占用
            _ => None,            // 读不到（权限、不存在等）→ 不猜
        };
    }
    unsafe { CloseHandle(handle) };
    Some(false)
}
#[cfg(not(windows))]
fn exclusively_occupied(_: &Path) -> Option<bool> {
    None
}

fn sidecar_rows(database: &Path) -> Vec<Value> {
    let mut rows = vec![];
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = database.as_os_str().to_os_string();
        name.push(suffix);
        let path = PathBuf::from(name);
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if !metadata.is_file() || metadata.len() == 0 {
            continue;
        }
        rows.push(json!({
            "path":path,
            "bytes":metadata.len(),
            "label": match suffix {
                "-wal" => "曲库里还有没合并的改动（这不等于被占用）",
                "-shm" => "曲库正在按正常方式共享使用（这不等于被占用）",
                _ => "曲库上次操作没有正常收尾"
            }
        }));
    }
    rows
}

/// 一个写库锁文件的只读判定。`blocks` = 现在写库会被它挡住（与 D24 的
/// `Verdict::refuses()` 同一口径：真活写者 / 来自另一台电脑 / 无法确认）。
#[derive(Debug, Clone)]
struct LockCheck {
    name: String,
    /// live_holder / owner_alive / foreign_host / owner_unverifiable /
    /// stale_owner / corrupt_or_legacy / unknown_name / unreadable
    kind: &'static str,
    blocks: bool,
    stale: bool,
    day: String,
    sentence: String,
}

/// 本项目写库器自己写过的锁文件名（D24：`{brand}-cover-writer.lock`、
/// `{brand}-artwork-writer.lock`、`master.db.{brand}-writer.lock`；跨
/// Mixtape → 坏DJ 改名沿用）。
fn own_writer_lock_name(name: &str) -> bool {
    let n = name.to_lowercase();
    ["huaidj", "mixtape"].iter().any(|brand| {
        n == format!("{brand}-cover-writer.lock")
            || n == format!("{brand}-artwork-writer.lock")
            || n == format!("master.db.{brand}-writer.lock")
    })
}

/// 曲库目录里名字像写库锁的文件（与 Curator 侧 `writer_holds` 同一张名单）。
fn writer_lock_files(library: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let Ok(entries) = fs::read_dir(library) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.ends_with(".lock") && (name.contains("writer") || name.contains("mixtape")) {
            out.push(entry.path());
        }
    }
    out.sort();
    out
}

/// 锁文件是不是正被某个进程拿着句柄：`Some(true)` = 是（独占打开失败，共享
/// 冲突 32，与 D24 的 acquire 同一手法）；`Some(false)` = 现在没人拿（我们拿到
/// 过独占句柄、马上放下，不写不改）；`None` = 读不到（不存在 / 权限等）→ 不猜。
fn lock_file_held(path: &Path) -> Option<bool> {
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(path)
        {
            Ok(file) => {
                drop(file);
                Some(false)
            }
            Err(e) if e.raw_os_error() == Some(32) => Some(true),
            Err(_) => None,
        }
    }
}

/// 锁文件 mtime 的中文日期（「9 月 28 日」；跨年时带年份）；只用于白话说明。
fn lock_day(path: &Path) -> String {
    let Ok(modified) = fs::metadata(path).and_then(|m| m.modified()) else {
        return "之前".to_owned();
    };
    let Ok(d) = modified.duration_since(UNIX_EPOCH) else {
        return "之前".to_owned();
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    friendly_date(d.as_secs(), now)
}

/// 中国时区（UTC+8）的「9 月 28 日」；跨年时给「2025 年 9 月 28 日」。
fn friendly_date(unix: u64, now: u64) -> String {
    let (year, month, day) = civil_date(unix + 8 * 3600);
    let (now_year, _, _) = civil_date(now + 8 * 3600);
    if year == now_year {
        format!("{month} 月 {day} 日")
    } else {
        format!("{year} 年 {month} 月 {day} 日")
    }
}

/// Howard Hinnant 的 civil_from_days：Unix 秒 → (年, 月, 日)。不引第三方依赖。
fn civil_date(unix: u64) -> (i64, u32, u32) {
    let days = (unix / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    if m <= 2 {
        y += 1;
    }
    (y, m, d)
}

/// 只读判定一个写库锁文件；文件已经不在了就返回 None。
fn inspect_writer_lock(path: &Path) -> Option<LockCheck> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let day = lock_day(path);
    if lock_file_held(path) == Some(true) {
        return Some(LockCheck {
            name: name.clone(),
            kind: "live_holder",
            blocks: true,
            stale: false,
            sentence: format!("「{name}」正被一个还在运行的程序拿在手里；等它结束再写库。"),
            day,
        });
    }
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => {
            return Some(LockCheck {
                name: name.clone(),
                kind: "unreadable",
                blocks: true,
                stale: false,
                sentence: format!(
                    "「{name}」读不出来（可能没权限），没法确认它还能不能安全接管；先按最坏情况处理。"
                ),
                day,
            });
        }
    };
    if !own_writer_lock_name(&name) {
        return Some(LockCheck {
            name: name.clone(),
            kind: "unknown_name",
            blocks: true,
            stale: false,
            sentence: format!(
                "曲库里有一个本程序不认识的写库锁「{name}」（{day}留下的）；写库会被它挡住，先弄清它是谁留下的。"
            ),
            day,
        });
    }
    let verdict = huaidj_rekordbox_scope::writer_lock::classify(
        &raw,
        &huaidj_rekordbox_scope::writer_lock::host_name(),
    );
    use huaidj_rekordbox_scope::writer_lock::Verdict;
    Some(match verdict {
        Verdict::OwnerAlive { pid, .. } => LockCheck {
            name: name.clone(),
            kind: "owner_alive",
            blocks: true,
            stale: false,
            sentence: format!("检测到正在运行的写库程序（进程 {pid}，就在本机，启动时间完全一致）；等它结束后再写库。"),
            day,
        },
        Verdict::ForeignHost { pid, host } => LockCheck {
            name: name.clone(),
            kind: "foreign_host",
            blocks: true,
            stale: false,
            sentence: format!("「{name}」是另一台电脑（主机 {host}，进程 {pid}）留下的写库记录；本机没法确认它是不是还在写，先按挡住处理。"),
            day,
        },
        Verdict::Unverifiable { pid, .. } => LockCheck {
            name: name.clone(),
            kind: "owner_unverifiable",
            blocks: true,
            stale: false,
            sentence: format!("没法确认写库记录的主人（进程 {pid}）是否还在运行；按最坏情况处理，先弄明白再写。"),
            day,
        },
        Verdict::StaleOwner { pid, .. } => LockCheck {
            name: name.clone(),
            kind: "stale_owner",
            blocks: false,
            stale: true,
            sentence: format!("「{name}」是{day}留下的旧锁，主人（进程 {pid}）已经不在了；写库时会被安全接管，不需要你做任何事。"),
            day,
        },
        Verdict::Corrupt { .. } => LockCheck {
            name: name.clone(),
            kind: "corrupt_or_legacy",
            blocks: false,
            stale: true,
            sentence: format!("「{name}」是{day}留下的旧锁（内容是旧格式，不能自证身份），现在没有任何程序拿着它；写库时会被安全接管，不需要你做任何事。"),
            day,
        },
    })
}

/// 写入前唯一的一次确认：只针对「rekordbox 的后台小助手（rekordboxAgent.exe）
/// 在待命」这一种情况。用户点「继续」后由工具自己停掉它（[`stop_rekordbox_agent`]），
/// 不需要任何「去任务管理器找进程 / 完全退出 rekordbox 后重新读取」的教程口吻
/// （用户 2026-10-14 产品裁决）。
pub(super) const WRITE_CONFIRMATION_MESSAGE: &str =
    "要写进曲库，需要先让 rekordbox 完全停下（包括它的后台小助手）。点「继续」我会自动帮你关掉它，之后你随时可以重新打开 rekordbox。";

/// 红/黄/绿 + 一句话怎么办。全程只读：不结束任何进程、不动曲库、不删任何锁
/// 文件、不写文件（唯一会结束进程的动作是用户点确认后的 [`stop_rekordbox_agent`]，
/// 与本判定无关）。
///
/// 判定口径与 D24（写库锁自证身份 + 陈旧锁安全接管）一致：
/// * 红灯：rekordbox 主程序在跑，或存在**真活写者**的写库锁（锁句柄被别的进
///   程拿着 / 锁记录的主人还在且启动时间一致 / 锁来自另一台电脑无法确认）；
/// * 黄灯：rekordbox 的后台服务在跑、找不到曲库位置、或进程状态没法确认；
/// * 绿灯：以上都没有。陈旧锁（主人已不在 / 空文件 / 旧格式）不是「被占用」：
///   写库时会被安全接管，绿/黄灯旁边附一句白话。锁文件和 -wal/-shm 侧车文件
///   **存在本身**都不改变灯色（判定看的是实际持有，不是文件在不在）。
pub(super) fn write_gate(_c: &Controller) -> Value {
    let state = match huaidj_rekordbox_scope::closed::classify() {
        Ok(state) => state.as_str().to_owned(),
        Err(_) => "unknown".to_owned(),
    };
    let database = huaidj_prepare_cli::guided::configured_library_location();
    write_gate_from(&state, database)
}

fn write_gate_from(state: &str, database: Result<PathBuf>) -> Value {
    let mut checks = vec![];
    // 人话层不点名后台小助手：它随系统待命是正常状态，准确事实只进 diagnostics。
    let process_text = match state {
        "closed" => "rekordbox 没有在运行",
        "agent_only" => "没有阻塞：写库前会再确认一次",
        "main_app_running" => "rekordbox 正开着",
        _ => "没能确认 rekordbox 是否在运行",
    };
    checks.push(json!({"label":"rekordbox","value":process_text,"state":state}));
    let mut locks: Vec<LockCheck> = vec![];
    let mut sidecars = vec![];
    let mut file_open = None;
    match &database {
        Ok(path) => {
            checks.push(json!({"label":"曲库位置","value":"已找到","state":"found"}));
            if let Some(library) = path.parent() {
                for lock in writer_lock_files(library) {
                    if let Some(check) = inspect_writer_lock(&lock) {
                        checks.push(json!({"label":"写库锁","value":check.sentence,"state":check.kind}));
                        locks.push(check);
                    }
                }
            }
            if locks.is_empty() {
                checks.push(json!({"label":"写库锁","value":"没有发现写库锁文件","state":"none"}));
            }
            // 曲库文件是否正被打开：只报告，不判定灯色（读句柄和侧车文件一样，
            // 都不等于有写者）。这条事实只进 diagnostics（技术详情），不上人话层。
            file_open = exclusively_occupied(path);
            sidecars = sidecar_rows(path);
            for row in &sidecars {
                checks.push(json!({"label":"曲库状态","value":row["label"],"state":"sidecar"}));
            }
        }
        Err(_) => checks.push(json!({
            "label":"曲库位置","value":"还没找到曲库位置","state":"unknown"
        })),
    }
    let blocking = locks.iter().find(|l| l.blocks).cloned();
    let stale: Vec<LockCheck> = locks.iter().filter(|l| l.stale).cloned().collect();
    let level = if state == "main_app_running" {
        "red"
    } else if blocking.is_some() {
        "red"
    } else if state == "unknown_rekordbox_named_process" {
        "red"
    } else if matches!(state, "unknown" | "agent_only") {
        "yellow"
    } else if database.is_err() {
        "yellow"
    } else {
        "green"
    };
    let (headline, mut howto, next) = if state == "main_app_running" {
        (
            "现在不适合写库：rekordbox 正开着，曲库可能还在用。".to_owned(),
            "先关掉 rekordbox 我再写；关掉后点重新检测。".to_owned(),
            json!({"label":"重新检测","kind":"gate"}),
        )
    } else if let Some(lock) = &blocking {
        let (h, w) = match lock.kind {
            "live_holder" | "owner_alive" => (
                "现在不适合写库：另一个写库程序还在用你的曲库。".to_owned(),
                "它可能是另一个工具箱窗口，或上次没退干净的写入；等它结束（或确认那件事已经做完）再点重新检测。程序不会替你结束进程，也不会删锁文件。".to_owned(),
            ),
            "foreign_host" => (
                "现在不适合写库：写库锁属于另一台电脑。".to_owned(),
                "请在原来那台电脑上把写库做完，或人工确认后再接管那把锁；这里不会替你删它。".to_owned(),
            ),
            _ => (
                "现在不适合写库：写库锁的状态没法确认。".to_owned(),
                "先按最坏情况处理：过一会再点重新检测，或人工确认那把锁的来历。".to_owned(),
            ),
        };
        (h, w, json!({"label":"重新检测","kind":"gate"}))
    } else if state == "unknown" {
        (
            "现在还不能判断：没能确认 rekordbox 是否在运行。".to_owned(),
            "点重新检测再试一次；如果一直这样，重启电脑后再打开工具箱。".to_owned(),
            json!({"label":"重新检测","kind":"gate"}),
        )
    } else if state == "agent_only" {
        // 后台小助手在待命不是问题：读取一个字都不提；写入只差用户点一次「继续」，
        // 之后由工具自己把它停掉。
        (
            "写库前需要你确认一次：rekordbox 的后台小助手还在待命。".to_owned(),
            "要写进曲库时我会先问你一次；你点「继续」，我就自动帮你把后台小助手关掉（只关它，不动别的东西），之后你随时可以重新打开 rekordbox。".to_owned(),
            json!({"label":"重新检测","kind":"gate"}),
        )
    } else if state == "unknown_rekordbox_named_process" {
        (
            "现在不适合写库：还有个 rekordbox 相关的小程序在运行。".to_owned(),
            "先把 rekordbox 完全关掉（或重启电脑）再点重新检测；程序不会自己去结束它。".to_owned(),
            json!({"label":"重新检测","kind":"gate"}),
        )
    } else if database.is_err() {
        (
            "现在还不能判断：还没找到你的曲库位置。".to_owned(),
            "点重新检测读取曲库；如果你改过曲库位置，请先在 rekordbox 里打开一次再回来检测。".to_owned(),
            json!({"label":"重新检测曲库","kind":"discover"}),
        )
    } else {
        (
            "现在可以安全写库：没有发现 rekordbox 在运行，写库锁也没有被占用。".to_owned(),
            "保持现在的状态就好；程序在真正写入之前还会再检查一次。".to_owned(),
            json!({"label":"重新检测","kind":"gate"}),
        )
    };
    if !stale.is_empty() {
        let days = stale
            .iter()
            .map(|l| l.day.clone())
            .collect::<Vec<_>>()
            .join("、");
        howto.push_str(&format!(
            " 另外发现 {} 个旧锁（{}留下的），写库时会被安全接管，不需要你做任何事。",
            stale.len(),
            days
        ));
    }
    // 技术详情（diagnostics）：不上人话层的事实放这里。后台小助手在待命是正常状态；
    // 读取一个字都不提，写入时由用户在唯一一次确认后让工具自己停掉它。
    let mut diagnostics: Vec<Value> = vec![];
    if state == "agent_only" {
        diagnostics.push(json!({
            "code":"rekordbox_agent",
            "text":"检测到 AlphaTheta 官方的后台助手 rekordboxAgent.exe（Electron 常驻进程，不是主程序）；它随系统待命，只读读取不受影响，写入时由工具在你确认后自动停掉它。"
        }));
    }
    if let Ok(path) = &database {
        diagnostics.push(json!({
            "code":"database_handle",
            "path":path,
            "state": match file_open { Some(true) => "opened", Some(false) => "free", None => "unknown" },
            "text": match file_open {
                Some(true) => "曲库文件现在被某个程序打开着（只读打开也算；这不是占用判定）",
                Some(false) => "曲库文件现在没有被别的程序拿在手里",
                None => "没法确认曲库文件是否被打开着"
            }
        }));
    }
    let write_confirmation = if state == "agent_only" && blocking.is_none() {
        json!({
            "required":true,
            "message":WRITE_CONFIRMATION_MESSAGE,
            "confirm_label":"继续",
            "cancel_label":"先不写",
            "action":"stop_rekordbox_agent"
        })
    } else {
        json!({"required":false})
    };
    json!({
        "schema":"mixtape.dj-write-gate.v1",
        "level":level,
        "headline":headline,
        "howto":howto,
        "next":next,
        "checks":checks,
        "locks":locks.iter().map(|l|json!({"name":l.name,"kind":l.kind,"blocks":l.blocks,"stale":l.stale,"day":l.day,"sentence":l.sentence})).collect::<Vec<_>>(),
        "live_writer":blocking.as_ref().map(|l|json!({"name":l.name,"kind":l.kind})).unwrap_or(Value::Null),
        "stale_lock_count":stale.len(),
        "diagnostics":diagnostics,
        "write_confirmation":write_confirmation,
        "checked_at":SystemTime::now().duration_since(UNIX_EPOCH).map(|d|d.as_secs()).unwrap_or(0),
        "write_access":false,
        "process_ended_by_tool":false,
        "import_available":false,
        "note":"这只是提前告诉你环境状态，用来决定现在适不适合写库。入库 rekordbox 功能还没做好，所以现在点开始也不会改你的曲库。"
    })
}

// ---------------------------------------------------------------------------
// 入口：设置快照 + 扫描载入。
// ---------------------------------------------------------------------------

pub(super) fn settings_snapshot(c: &Controller) -> Value {
    let settings = settings(c);
    json!({
        "folders":folder_rows(c),
        "auto_load_today":settings.auto_load_today,
        "windows":Window::windows(),
        "default_window":"today",
        "common_folders":common_folders().into_iter().map(|(path,label)|json!({"path":path,"label":label})).collect::<Vec<_>>(),
        "source_discovery":source_discovery_card(),
        "note":"只看这些位置的最近文件；不会自动扫描你的整个电脑。"
    })
}
pub(super) fn scan_view(c: &Controller, window: Window) -> Result<Value> {
    let processed = processed(c);
    scan(c, window, &processed)
}
/// 把这次窗口里的音乐加入清单。路径来自程序自己刚扫描出来的结果，
/// 前端只能选择时间范围，不能指定任意路径。
/// 把扫描结果里通过校验的音乐加入清单。路径来自程序自己扫描出来的结果，
/// 不是前端指定的任意路径；与「添加音乐」共用同一套校验与重试范围处理。
pub(super) fn adopt(c: &mut Controller, items: &[Value]) -> (usize, usize) {
    let mut added = 0usize;
    let mut skipped_processed = 0usize;
    for row in items {
        let Some(path) = row["path"].as_str().map(PathBuf::from) else {
            continue;
        };
        if row["already_processed"] == json!(true) {
            skipped_processed += 1;
        }
        if c.files.contains(&path) {
            continue;
        }
        if !candidate(&path)
            || huaidj_conversion_outcome::validate_local_path(&path).is_err()
            || huaidj_identity_cover::source_index::no_links(&path).is_err()
            || !path.is_file()
        {
            continue;
        }
        c.files.push(path);
        added += 1;
    }
    if added > 0
        && c.last.as_ref().is_some_and(|r| {
            r["adapter_task"] == "convert" && r["conversion_retryable"] == true
        })
    {
        // 与「添加音乐」一致：新的选择开始独立的一批，旧的重试范围留在处理记录里。
        c.last = None;
        c.reopened_task = None;
    }
    (added, skipped_processed)
}
pub(super) fn load(c: &mut Controller, window: Window) -> Result<Value> {
    let report = scan_view(c, window)?;
    let items = report["items"].as_array().cloned().unwrap_or_default();
    let (added, skipped_processed) = adopt(c, &items);
    let mut report = report;
    report["loaded"] = json!(added);
    report["already_in_list"] = json!(skipped_processed);
    report["load_text"] = json!(if added == 0 {
        format!("{}没有新的音乐需要加入；清单保持不变。", window.label())
    } else {
        format!(
            "已把 {}的 {added} 首音乐加入清单（其中 {} 首以前处理过，会标出来）。原文件都没有改动。",
            window.label(),
            skipped_processed
        )
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(hour: u32, minute: u32, second: u32, weekday: u32) -> LocalClock {
        // 2026-10-14 是周三；用一个固定的本地时间做纯函数校验。
        LocalClock::from_parts(1_792_000_000, hour, minute, second, weekday)
    }

    #[test]
    fn windows_start_at_the_expected_local_boundary() {
        let wednesday = 3;
        let now = clock(10, 30, 0, wednesday);
        let midnight = 1_792_000_000 - (10 * 3600 + 30 * 60);
        assert_eq!(window_start(Window::Today, now), midnight);
        assert_eq!(window_start(Window::Last3Days, now), midnight - 2 * 86_400);
        assert_eq!(window_start(Window::ThisWeek, now), midnight - 2 * 86_400);
        assert_eq!(
            window_start(Window::Custom { days: 7 }, now),
            midnight - 6 * 86_400
        );
        // 周日：本周从周一算起，往回 6 天。
        let sunday = clock(9, 0, 0, 0);
        assert_eq!(
            window_start(Window::ThisWeek, sunday),
            sunday.midnight() - 6 * 86_400
        );
        // 周一当天：本周就是今天。
        let monday = clock(9, 0, 0, 1);
        assert_eq!(window_start(Window::ThisWeek, monday), monday.midnight());
    }

    #[test]
    fn window_selection_is_bounded_and_never_accepts_unknown_names() {
        assert_eq!(Window::parse("today", None).unwrap().id(), "today");
        assert_eq!(Window::parse("last3", None).unwrap().label(), "近 3 天");
        assert_eq!(Window::parse("week", None).unwrap().id(), "week");
        assert_eq!(
            Window::parse("custom", Some(14)).unwrap().label(),
            "最近 14 天"
        );
        assert_eq!(
            Window::parse("custom", Some(500)).unwrap_err(),
            "时间范围请在 1 到 365 天之间选择"
        );
        assert!(Window::parse("C:\\Windows", None).is_err());
        assert!(Window::parse("../etc", Some(3)).is_err());
    }

    #[test]
    fn friendly_time_never_shows_a_raw_timestamp() {
        let now = clock(10, 30, 0, 3);
        assert_eq!(friendly_time(now.unix - 60, now), "今天 10:29");
        assert_eq!(friendly_time(now.unix - 86_400, now), "昨天 10:30");
        assert_eq!(friendly_time(now.unix - 3 * 86_400, now), "3 天前 10:30");
    }

    #[test]
    fn encrypted_and_audio_extensions_follow_the_local_picker() {
        for name in ["a.ncm", "b.QMC0", "c.mflac2", "d.mgg1", "e.kgm", "f.kgg"] {
            assert!(is_encrypted(Path::new(name)), "{name}");
        }
        for name in ["a.wav", "b.FLAC", "c.mp3", "d.ape"] {
            assert!(is_audio_file(Path::new(name)), "{name}");
            assert!(!is_encrypted(Path::new(name)), "{name}");
        }
        assert!(!is_audio_file(Path::new("cover.jpg")));
        assert_eq!(kind_label(Path::new("x.ncm")), "加密歌曲（要先解包）");
        assert_eq!(kind_label(Path::new("x.wav")), "音乐文件");
    }

    #[test]
    fn folder_round_trip_stays_inside_the_tools_own_data_directory() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-intake-folders-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        #[cfg(windows)]
        assert!(root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
        fs::create_dir_all(&root).unwrap();
        let music = root.join("下载");
        fs::create_dir(&music).unwrap();
        let mut c = Controller::new(Tool::Toolbox, root.join("not-executed.exe"), root.join("work")).unwrap();
        assert_eq!(settings(&c).folders.len(), 0);
        add_folder(&mut c, music.clone()).unwrap();
        assert_eq!(settings(&c).folders, vec![music.clone()]);
        // 自己的运行数据目录不能被当成音乐来源。
        let own_state = c.state.clone();
        assert!(add_folder(&mut c, own_state).is_err());
        set_auto_load(&mut c, true).unwrap();
        assert!(settings(&c).auto_load_today);
        remove_folder(&mut c, 0).unwrap();
        assert!(settings(&c).folders.is_empty());
        assert!(remove_folder(&mut c, 0).is_err());
        assert!(config_path(&c).is_file());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_lists_only_recent_music_and_keeps_the_basis() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-intake-scan-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        #[cfg(windows)]
        assert!(root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
        fs::create_dir_all(&root).unwrap();
        let source = root.join("下载");
        fs::create_dir(&source).unwrap();
        let nested = source.join("专辑");
        fs::create_dir(&nested).unwrap();
        fs::write(source.join("今天.wav"), b"type fixture only, not measured audio").unwrap();
        fs::write(nested.join("今天.ncm"), b"type fixture only, not measured audio").unwrap();
        fs::write(source.join("照片.jpg"), b"not music").unwrap();
        let c = Controller::new(Tool::Toolbox, root.join("not-executed.exe"), root.join("work")).unwrap();
        let mut walk = Walk::new();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        // 刚写完的文件落在稳定期内，这一轮先不列出来（避免把还在下载的文件算进去）。
        // 用一个锚在「现在」的本地时钟，标签只看相对天数。
        let test_clock = LocalClock::from_parts(now, 12, 0, 0, 3);
        let settling = Scope {
            skip_state: &c.state,
            skip_output: &c.output,
            since: now - 3600,
            now,
            clock: test_clock,
        };
        collect(&source, &settling, &mut walk);
        assert!(walk.items.is_empty(), "正在写入的文件不会立刻出现在清单里");
        let scope = Scope { now: now + SETTLE_SECONDS, ..settling };
        collect(&source, &scope, &mut walk);
        let mut rows = walk.items;
        rows.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["name"], "今天.ncm");
        assert_eq!(rows[0]["kind"], "加密歌曲（要先解包）");
        assert_eq!(rows[1]["name"], "今天.wav");
        assert!(rows[0]["modified_text"].as_str().unwrap().starts_with("今天"));
        // 时间窗之外的文件不会出现。
        let mut old = Walk::new();
        collect(
            &source,
            &Scope {
                since: now + 60,
                ..scope
            },
            &mut old,
        );
        assert!(old.items.is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn dropping_a_folder_expands_music_and_reports_what_was_skipped() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-intake-drop-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        #[cfg(windows)]
        assert!(root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
        fs::create_dir_all(&root).unwrap();
        let folder = root.join("拖入的文件夹");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("a.wav"), b"type fixture").unwrap();
        fs::write(folder.join("b.ncm"), b"type fixture").unwrap();
        fs::write(folder.join("readme.txt"), b"type fixture").unwrap();
        let single = root.join("c.mp3");
        fs::write(&single, b"type fixture").unwrap();
        let result = expand_drop(&[folder.clone(), single.clone(), root.join("不存在.exe")]);
        let files = result["files"].as_array().unwrap();
        assert_eq!(files.len(), 3);
        assert!(files.iter().any(|f| f.as_str().unwrap().ends_with("c.mp3")));
        assert_eq!(result["folders"], json!([folder.to_string_lossy()]));
        let skipped = result["skipped"].as_array().unwrap();
        assert!(skipped
            .iter()
            .any(|row| row["reason"] == json!("不是音乐文件")));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_full_plan_names_every_job_and_never_promises_a_library_write() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-intake-plan-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        #[cfg(windows)]
        assert!(root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
        fs::create_dir_all(&root).unwrap();
        let new_wav = root.join("新.wav");
        let new_mp3 = root.join("新.mp3");
        let packed = root.join("加密.ncm");
        let copy = root.join("重复.mp3");
        for path in [&new_wav, &new_mp3, &packed, &copy] {
            fs::write(path, b"type fixture only, not measured audio").unwrap();
        }
        let mut c = Controller::new(Tool::Toolbox, root.join("not-executed.exe"), root.join("work")).unwrap();
        c.files = vec![new_wav.clone(), new_mp3.clone(), packed.clone(), copy.clone()];
        let plan = plan(&c).unwrap();
        assert_eq!(plan["counts"]["total"], 4);
        assert_eq!(plan["counts"]["encrypted"], 1);
        assert_eq!(plan["counts"]["skip"], 0);
        assert!(plan["summary"].as_str().unwrap().contains("解密 1"));
        let items = plan["items"].as_array().unwrap();
        let import = items.iter().find(|row| row["id"] == "import").unwrap();
        assert_eq!(import["state"], "planned");
        assert_eq!(import["badge"], "还没做好");
        assert!(import["boundary"].as_str().unwrap().contains("不能写入"));
        let covers = items.iter().find(|row| row["id"] == "covers").unwrap();
        assert_eq!(covers["state"], "unknown");
        assert!(covers["note"].as_str().unwrap().contains("留白"));
        // 试写样本覆盖两条真实路径，并说明为什么挑它。
        let samples = plan["samples"].as_array().unwrap();
        assert!(!samples.is_empty() && samples.len() <= 3);
        assert!(samples.iter().all(|row| row["why"].as_str().unwrap().chars().count() > 8));
        assert!(samples.iter().any(|row| row["why"].as_str().unwrap().contains("新 WAV")));
        assert!(samples.iter().any(|row| row["why"].as_str().unwrap().contains("新 MP3")));
        let samples_note = plan["samples_note"].as_str().unwrap();
        assert!(samples_note.contains("没有已经处理过"), "{samples_note}");
        assert!(samples_note.contains("库内已有复用"), "{samples_note}");
        assert_eq!(plan["write_gate"]["write_access"], false);
        assert_eq!(plan["write_gate"]["import_available"], false);
        // 开始之前不执行：清单只描述计划。
        assert!(plan["confirm"].as_str().unwrap().contains("点开始之前"));
        for banned in ["PCM", "RMS", "dBFS", "LUFS", "SHA", "JSON", "sha256", "exit"] {
            assert!(
                !plan.to_string().contains(banned),
                "developer term in the plan: {banned}"
            );
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_empty_queue_still_answers_truthfully_instead_of_inventing_numbers() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-intake-empty-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        #[cfg(windows)]
        assert!(root
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("F:\\"));
        fs::create_dir_all(&root).unwrap();
        let c = Controller::new(
            Tool::Toolbox,
            root.join("not-executed.exe"),
            root.join("work"),
        )
        .unwrap();
        let plan = plan(&c).unwrap();
        assert_eq!(plan["counts"]["total"], 0);
        assert!(plan["summary"].as_str().unwrap().contains("还是空的"));
        assert!(plan["samples"].as_array().unwrap().is_empty());
        let covers = plan["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "covers")
            .unwrap();
        assert_eq!(covers["state"], "unknown");
        assert!(covers["count"].is_null());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn adopting_scanned_music_releases_the_retry_scope_and_ignores_the_rest() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-intake-load-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        #[cfg(windows)]
        assert!(root
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("F:\\"));
        fs::create_dir_all(&root).unwrap();
        let inbox = root.join("下载");
        fs::create_dir(&inbox).unwrap();
        let fresh = inbox.join("今天.wav");
        fs::write(&fresh, b"type fixture only, not measured audio").unwrap();
        let mut c = Controller::new(
            Tool::Toolbox,
            root.join("not-executed.exe"),
            root.join("work"),
        )
        .unwrap();
        add_folder(&mut c, inbox.clone()).unwrap();
        c.last = Some(json!({"adapter_task": "convert", "conversion_retryable": true}));
        let missing = inbox.join("其实不存在.wav");
        let not_music = inbox.join("说明.txt");
        fs::write(&not_music, b"not music").unwrap();
        let items = vec![
            json!({"path": missing, "already_processed": false}),
            json!({"path": not_music, "already_processed": false}),
            json!({"path": fresh, "already_processed": true}),
        ];
        let (added, skipped) = adopt(&mut c, &items);
        assert_eq!(added, 1);
        assert_eq!(skipped, 1);
        assert_eq!(c.files, vec![fresh.clone()]);
        // 新的选择开始独立的一批：旧的重试范围留到处理记录里。
        assert!(c.last.is_none());
        // 重复加入不会出现第二份。
        assert_eq!(adopt(&mut c, &items), (0, 1));
        assert_eq!(c.files.len(), 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_window_scan_always_reports_where_it_looked() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-intake-window-scan-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        #[cfg(windows)]
        assert!(root
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("F:\\"));
        fs::create_dir_all(&root).unwrap();
        let inbox = root.join("我的下载");
        fs::create_dir(&inbox).unwrap();
        let mut c = Controller::new(
            Tool::Toolbox,
            root.join("not-executed.exe"),
            root.join("work"),
        )
        .unwrap();
        add_folder(&mut c, inbox.clone()).unwrap();
        let report = scan_view(&mut c, Window::Custom { days: 3 }).unwrap();
        assert_eq!(report["window"], "custom");
        assert_eq!(report["window_label"], "最近 3 天");
        assert_eq!(report["audio_read"], false);
        assert_eq!(report["file_write"], false);
        assert_eq!(report["database_write"], false);
        assert_eq!(report["automatic_scan"], false);
        let directories = report["directories"].as_array().unwrap();
        let added = directories
            .iter()
            .find(|row| row["path"] == json!(inbox))
            .expect("扫描结果必须写清看过哪个文件夹");
        assert_eq!(added["state"], "已读取");
        assert_eq!(added["label"], "你添加的文件夹：我的下载");
        assert_eq!(report["source_discovery"]["state"], "ready");
        assert!(report["source_discovery"]["boundary"]
            .as_str()
            .unwrap()
            .contains("不扫全盘"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn identical_name_and_size_are_reported_as_a_look_alike_pair_only() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-intake-dupe-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        #[cfg(windows)]
        assert!(root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
        fs::create_dir_all(&root).unwrap();
        let first = root.join("同一首.mp3");
        let second = root.join("副本/同一首.mp3");
        fs::create_dir_all(root.join("副本")).unwrap();
        fs::write(&first, b"same bytes fixture").unwrap();
        fs::write(&second, b"same bytes fixture").unwrap();
        let mut c = Controller::new(Tool::Toolbox, root.join("not-executed.exe"), root.join("work")).unwrap();
        c.files = vec![first, second];
        let plan = plan(&c).unwrap();
        assert_eq!(plan["counts"]["duplicates"], 1);
        assert_eq!(plan["duplicates"][0]["basis"], "两个文件的名称和大小一样，看起来是同一首；程序不会自己删，交给你确认。");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn write_gate_is_read_only_and_always_explains_the_next_step() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-intake-gate-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        #[cfg(windows)]
        assert!(root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
        fs::create_dir_all(&root).unwrap();
        let c = Controller::new(Tool::Toolbox, root.join("not-executed.exe"), root.join("work")).unwrap();
        let gate = write_gate(&c);
        assert!(matches!(gate["level"].as_str(), Some("green" | "yellow" | "red")));
        assert!(gate["howto"].as_str().unwrap().chars().count() > 8);
        assert!(gate["next"]["label"].as_str().unwrap().chars().count() > 1);
        assert_eq!(gate["write_access"], false);
        assert_eq!(gate["process_ended_by_tool"], false);
        assert!(gate["checks"].as_array().unwrap().len() >= 2);
        for banned in ["PCM", "RMS", "dBFS", "LUFS", "SHA", "JSON"] {
            assert!(!gate.to_string().contains(banned), "{banned}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_held_exclusively_is_reported_as_occupied() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-intake-lock-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        #[cfg(windows)]
        assert!(root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("master.db");
        fs::write(&file, b"fixture").unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&file)
                .unwrap();
            assert_eq!(exclusively_occupied(&file), Some(true));
            drop(held);
            assert_eq!(exclusively_occupied(&file), Some(false));
        }
        assert_eq!(exclusively_occupied(&root.join("missing.db")), None);
        fs::remove_dir_all(&root).unwrap();
    }

    // ---------- 写库红绿灯：陈旧锁不是「被占用」（Q29，与 D24 锁语义对齐） ----------

    fn gate_library(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "huaidj-write-gate-{name}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let db = root.join("master.db");
        fs::write(&db, b"controlled fixture, never opened").unwrap();
        (root, db)
    }

    #[test]
    fn stale_locks_and_sidecars_do_not_turn_the_write_light_red() {
        let (root, db) = gate_library("stale");
        // 真机同款的两把陈旧锁：单字节旧格式 + 空文件；外加 -wal/-shm 侧车。
        fs::write(root.join("master.db.mixtape-writer.lock"), b"0").unwrap();
        fs::write(root.join("mixtape-artwork-writer.lock"), b"").unwrap();
        fs::write(root.join("master.db-wal"), b"unmerged").unwrap();
        fs::write(root.join("master.db-shm"), b"shared-memory").unwrap();
        let gate = write_gate_from("closed", Ok(db));
        assert_eq!(gate["level"], "green", "{gate}");
        assert_eq!(gate["stale_lock_count"], 2);
        assert!(gate["live_writer"].is_null());
        let locks = gate["locks"].as_array().unwrap();
        assert_eq!(locks.len(), 2);
        for lock in locks {
            assert_eq!(lock["blocks"], false, "{lock}");
            assert_eq!(lock["stale"], true, "{lock}");
            let sentence = lock["sentence"].as_str().unwrap();
            assert!(sentence.contains("旧锁"), "{sentence}");
            assert!(sentence.contains("安全接管"), "{sentence}");
            assert!(sentence.contains("不需要你做任何事"), "{sentence}");
            assert!(sentence.contains('月') && sentence.contains('日'), "{sentence}");
        }
        let howto = gate["howto"].as_str().unwrap();
        assert!(howto.contains("2 个旧锁"), "{howto}");
        assert!(howto.contains("安全接管"), "{howto}");
        // 侧车和曲库文件句柄只作为信息出现，不再决定灯色。
        let checks = gate["checks"].as_array().unwrap();
        assert!(checks.iter().any(|check| check["state"] == "sidecar"));
        assert!(gate["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["code"] == "database_handle"));
        assert!(checks
            .iter()
            .any(|check| check["state"] == "corrupt_or_legacy"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn agent_only_needs_one_plain_confirmation_before_writing() {
        let (root, db) = gate_library("agent-only");
        fs::write(root.join("master.db.mixtape-writer.lock"), b"0").unwrap();
        let gate = write_gate_from("agent_only", Ok(db));
        // 不是红灯；写库只差用户点一次「继续」，之后由工具自己停掉小助手。
        assert_eq!(gate["level"], "yellow", "{gate}");
        assert_eq!(gate["write_confirmation"]["required"], true);
        assert_eq!(gate["write_confirmation"]["action"], "stop_rekordbox_agent");
        assert_eq!(gate["write_confirmation"]["message"], WRITE_CONFIRMATION_MESSAGE);
        assert!(gate["write_confirmation"]["message"]
            .as_str()
            .unwrap()
            .contains("自动帮你关掉它"));
        // 准确事实只在技术详情里；人话层没有教程口吻。
        let diagnostics = gate["diagnostics"].to_string();
        assert!(diagnostics.contains("AlphaTheta 官方的后台助手"), "{diagnostics}");
        assert!(diagnostics.contains("不是主程序"), "{diagnostics}");
        let human = format!("{}{}{}", gate["headline"], gate["howto"], gate["checks"]);
        for banned in [
            "任务管理器",
            "完全退出",
            "重新读取",
            "被别的程序占着",
            "后台服务",
            "rekordboxAgent",
            "pid",
            "PID",
        ] {
            assert!(!human.contains(banned), "{banned}: {human}");
        }
        // 写入前恰好一次确认：确认项只有 write_confirmation 一处，别的地方不重复要确认。
        let confirmation_rows = gate["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["state"] == "confirmation")
            .count();
        assert_eq!(confirmation_rows, 0, "{gate}");
        assert_eq!(gate["write_confirmation"]["cancel_label"], "先不写");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sidecars_alone_are_not_an_occupation() {
        let (root, db) = gate_library("sidecar");
        fs::write(root.join("master.db-wal"), b"unmerged").unwrap();
        fs::write(root.join("master.db-shm"), b"shared-memory").unwrap();
        let gate = write_gate_from("closed", Ok(db));
        assert_eq!(gate["level"], "green", "{gate}");
        assert_eq!(gate["stale_lock_count"], 0);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn a_live_lock_owner_keeps_the_write_light_red() {
        use huaidj_rekordbox_scope::writer_lock;
        let (root, db) = gate_library("live-owner");
        let record = json!({
            "schema": writer_lock::LOCK_SCHEMA,
            "writer": "q29-test-writer",
            "pid": std::process::id(),
            "process_started_100ns": writer_lock::current_process_start().unwrap(),
            "host": writer_lock::host_name(),
            "created_unix_ms": 1_792_000_000_000u64
        });
        fs::write(root.join("master.db.mixtape-writer.lock"), record.to_string()).unwrap();
        let gate = write_gate_from("closed", Ok(db));
        assert_eq!(gate["level"], "red", "{gate}");
        assert_eq!(gate["locks"][0]["kind"], "owner_alive");
        assert_eq!(gate["locks"][0]["blocks"], true);
        assert_eq!(gate["live_writer"]["kind"], "owner_alive");
        assert!(gate["headline"].as_str().unwrap().contains("写库"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn a_lock_held_by_a_running_process_keeps_the_write_light_red() {
        use std::os::windows::fs::OpenOptionsExt;
        let (root, db) = gate_library("live-holder");
        let lock = root.join("mixtape-artwork-writer.lock");
        // 内容是旧的也没关系：句柄在别的进程手里就是真活写者。
        fs::write(&lock, b"").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&lock)
            .unwrap();
        let gate = write_gate_from("closed", Ok(db.clone()));
        assert_eq!(gate["level"], "red", "{gate}");
        assert_eq!(gate["locks"][0]["kind"], "live_holder");
        drop(held);
        let gate = write_gate_from("closed", Ok(db));
        assert_eq!(gate["level"], "green", "放开句柄后应当回到绿灯：{gate}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_foreign_host_lock_refuses_with_plain_words() {
        use huaidj_rekordbox_scope::writer_lock;
        let (root, db) = gate_library("foreign");
        let record = json!({
            "schema": writer_lock::LOCK_SCHEMA,
            "writer": "old-machine-writer",
            "pid": 4242u32,
            "process_started_100ns": 1u64,
            "host": "another-dj-pc",
            "created_unix_ms": 1_792_000_000_000u64
        });
        fs::write(root.join("master.db.mixtape-writer.lock"), record.to_string()).unwrap();
        let gate = write_gate_from("closed", Ok(db));
        assert_eq!(gate["level"], "red", "{gate}");
        assert_eq!(gate["locks"][0]["kind"], "foreign_host");
        assert!(gate["locks"][0]["sentence"]
            .as_str()
            .unwrap()
            .contains("另一台电脑"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_plain_dates_and_drive_words_are_computed_not_guessed() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(1_000_000_000), (2001, 9, 9));
        // 同一年：不带年份；跨年：带年份。
        // 同一年（2001）：不带年份；跨年：带年份。
        assert_eq!(friendly_date(1_000_000_000, 1_002_592_000), "9 月 9 日");
        assert_eq!(friendly_date(1_000_000_000, 1_600_000_000), "2001 年 9 月 9 日");
        assert_eq!(drive_hint("Z:/DJLibrary").as_deref(), Some("Z: 盘"));
        assert_eq!(drive_hint("//nas/share"), None);
        assert_eq!(entries_text(Some(3), false).as_deref(), Some("里面 3 项"));
        assert_eq!(entries_text(Some(400), true).as_deref(), Some("里面至少有 400 项"));
        assert_eq!(entries_text(None, false), None);
    }

    // ---------- 自动找出下载文件夹：只读发现 + 不预选 + 白话失败（Q29） ----------

    fn fake_discovery_env(user: &Path) -> huaidj_source_discovery::env::FakeEnv {
        use huaidj_source_discovery::env::{FakeEnv, Hive};
        use huaidj_source_discovery::platforms;
        let user = user.to_string_lossy().replace('\\', "/");
        FakeEnv::windows_like()
            .var("USERPROFILE", &user)
            .var("APPDATA", &format!("{user}/AppData/Roaming"))
            .var("LOCALAPPDATA", &format!("{user}/AppData/Local"))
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
            .dir(&format!("{user}/Downloads"), 3)
            .dir(&format!("{user}/Music"), 2)
            .dir(&format!("{user}/AppData/Roaming"), 4)
            .dir(&format!("{user}/AppData/Local"), 4)
    }

    #[test]
    fn discovery_lists_multiple_sources_preselects_none_and_explains_misses() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-discovery-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(root.join("Downloads")).unwrap();
        fs::create_dir_all(root.join("Music")).unwrap();
        let env = fake_discovery_env(&root);
        let report = huaidj_source_discovery::scan(
            &env,
            &huaidj_source_discovery::ScanOptions {
                probe: false,
                now_unix: 1_760_000_000,
                ..Default::default()
            },
        );
        let view = discovery_view(&report, &[]);
        assert_eq!(view["schema"], "mixtape.dj-folder-discovery.v1");
        assert_eq!(view["preselection"], "none");
        assert!(!view.to_string().contains("\"selected\""));
        let found = view["found"].as_array().unwrap();
        assert!(found.len() >= 2, "应同时列出多个来源：{view}");
        for row in found {
            assert!(row["path"].as_str().is_some_and(|p| !p.is_empty()));
            assert!(row["basis_label"].as_str().unwrap().chars().count() >= 2);
            assert!(row["hint_label"].as_str().unwrap().chars().count() >= 2);
            assert!(row["verified"].is_boolean());
            assert!(row["platform_label"].as_str().unwrap().chars().count() >= 2);
        }
        let addable = found
            .iter()
            .filter(|row| row["addable"] == json!(true))
            .collect::<Vec<_>>();
        assert!(addable.len() >= 2, "下载目录与曲库位置都可加入：{view}");
        assert!(addable
            .iter()
            .all(|row| row["entries_text"].as_str().unwrap().contains("里面")));
        assert!(found
            .iter()
            .any(|row| row["platform"] == json!("windows_shell")));
        // 没装的客户端用白话说明（D14 的 not_configured），不是当成错误。
        let missing = view["missing"].as_array().unwrap();
        let sentences = missing
            .iter()
            .map(|row| row["sentence"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(
            sentences.iter().any(|s| s.contains("没找到酷狗音乐")),
            "{sentences:?}"
        );
        assert!(
            sentences.iter().any(|s| s.contains("没找到QQ 音乐")),
            "{sentences:?}"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn discovered_folders_are_added_only_when_chosen_and_go_through_the_existing_path() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-discovery-add-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        let user = root.join("user");
        let downloads = user.join("Downloads");
        fs::create_dir_all(&downloads).unwrap();
        fs::create_dir_all(user.join("Music")).unwrap();
        let env = fake_discovery_env(&user);
        let report = huaidj_source_discovery::scan(
            &env,
            &huaidj_source_discovery::ScanOptions {
                probe: false,
                now_unix: 1_760_000_000,
                ..Default::default()
            },
        );
        let mut c = Controller::new(
            Tool::Toolbox,
            root.join("not-executed.exe"),
            root.join("work"),
        )
        .unwrap();
        c.source_discovery = Some(discovery_view(&report, &settings(&c).folders));
        // 不勾选什么都不加（程序不预选）。
        assert!(add_discovered(&mut c, &[]).is_err());
        assert_eq!(settings(&c).folders.len(), 0);
        // 勾选一条：走现有 add_folder 路径。
        let id = c.source_discovery.as_ref().unwrap()["found"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == json!("download_dir"))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        add_discovered(&mut c, &[id.clone()]).unwrap();
        let folders = settings(&c).folders;
        assert_eq!(folders.len(), 1);
        assert!(same(&folders[0], &downloads));
        let message = c.source_discovery.as_ref().unwrap()["added"]["message"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(message.contains("已加入 1 个文件夹"), "{message}");
        // 再勾一遍不重复加，并且结果里标上「已经加入」。
        add_discovered(&mut c, &[id.clone()]).unwrap();
        assert_eq!(settings(&c).folders.len(), 1);
        let row = c.source_discovery.as_ref().unwrap()["found"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == json!(id.as_str()))
            .unwrap();
        assert_eq!(row["already_added"], true);
        assert_eq!(row["addable"], false);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn saved_records_supply_the_already_done_evidence() {
        let root = std::env::temp_dir().join(format!(
            "huaidj-intake-processed-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        #[cfg(windows)]
        assert!(root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
        fs::create_dir_all(&root).unwrap();
        let source = root.join("老歌.wav");
        fs::write(&source, b"type fixture").unwrap();
        let state = root.join("work");
        let c = Controller::new(Tool::Toolbox, root.join("not-executed.exe"), state.clone()).unwrap();
        // 没有记录时什么都不声称。
        assert!(processed(&c).is_empty());
        // 一份没有签名的记录不会被当成依据。
        let dir = state.join("最近处理").join("task-forged");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("record.json"),
            serde_json::to_vec(&json!({"schema":"mixtape.dj-recent-task.v1","report":{"adapter_task":"convert","outputs":[{"source":{"path":source},"output":{"path":"x"}}]},"files":[source]})).unwrap(),
        )
        .unwrap();
        assert!(processed(&c).is_empty());
        fs::remove_dir_all(&root).unwrap();
    }
}
