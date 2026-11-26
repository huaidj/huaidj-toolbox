//! 「自动只读发现」的数据模型（最新计划 §08 C1）。
//!
//! 设计要点：
//! * **安装目录 / 缓存目录 / 真实下载目录 / 曲库位置分开建模**（[`SlotKind`]），不合并成「一个路径」；
//! * 每个候选来源都带**依据**（[`Basis`]：注册表值 / 平台配置 / rekordbox 配置 / 已知文件夹 / 有限探测 / 手动选择）
//!   与**提示来源可信度**（[`HintSource`]），供界面把多个库与来源**同时**列出；
//! * 找不到时区分**配置过期、磁盘离线、无权限、目录为空、版本不支持**五类（计划原文），
//!   外加第六类 **该平台本机没有任何配置**（[`State::NotConfigured`]）—— 计划只列了「找不到」的五种，
//!   真机上「客户端从未安装/从未运行」必然出现，必须与「配置过期」区分，否则会把缺配置误报成过期；
//! * [`SourceSlot::selected`] 恒为 `false`：发现阶段**不默认全选**，本次范围由用户勾选；
//! * 发现成功只输出 [`STATUS_FOUND`]（「已找到来源／音质未检查」）；[`Quality`] 固定 `unchecked`，
//!   任何质量结论都必须等完整解码与分析之后由其它模块给出。

use serde::Serialize;
use std::collections::BTreeMap;

/// 报告 schema 标识（机器契约）。
pub const SCHEMA: &str = "mixtape.source-discovery.v1";

/// 发现到至少一个来源时的状态行（计划原文要求的措辞）。
pub const STATUS_FOUND: &str = "已找到来源／音质未检查";

/// 一个来源都没找到时的状态行（不含任何质量结论）。
pub const STATUS_NONE: &str = "未找到可用来源（各候选的失败原因见 sources）";

/// 质量闸门说明：发现阶段不读音频，不给结论。
pub const QUALITY_NOTE: &str =
    "音质未检查：发现阶段只读注册表与配置、只看目录结构，不读取音频内容，不给出任何质量结论。";

/// 已支持平台（计划 C1：按已支持平台读取注册表、平台配置和 rekordbox 配置）。
///
/// 序列化名与 [`Platform::code`] 必须逐字一致（真机证据曾暴露过漂移：JSON 里出现
/// `qq_music` 而来源 ID 前缀是 `qqmusic`），因此每个变体显式 `rename`，
/// 并由 `json_names_match_code()` 测试守住。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Platform {
    #[serde(rename = "netease_cloudmusic")]
    Netease,
    #[serde(rename = "kugou")]
    KuGou,
    #[serde(rename = "qqmusic")]
    QqMusic,
    #[serde(rename = "rekordbox")]
    Rekordbox,
    #[serde(rename = "windows_shell")]
    WindowsShell,
}

impl Platform {
    pub const ALL: [Platform; 5] = [
        Platform::Netease,
        Platform::KuGou,
        Platform::QqMusic,
        Platform::Rekordbox,
        Platform::WindowsShell,
    ];

    /// 稳定机器标识（JSON / CLI 用）。
    pub fn code(self) -> &'static str {
        match self {
            Platform::Netease => "netease_cloudmusic",
            Platform::KuGou => "kugou",
            Platform::QqMusic => "qqmusic",
            Platform::Rekordbox => "rekordbox",
            Platform::WindowsShell => "windows_shell",
        }
    }

    /// 中文显示名（面向普通 DJ，不用术语）。
    pub fn label_zh(self) -> &'static str {
        match self {
            Platform::Netease => "网易云音乐",
            Platform::KuGou => "酷狗音乐",
            Platform::QqMusic => "QQ 音乐",
            Platform::Rekordbox => "rekordbox",
            Platform::WindowsShell => "Windows 文件夹",
        }
    }
}

/// 来源用途分类：安装 / 缓存 / 下载 / 曲库 / 配置 / 曲库数据库分开。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotKind {
    /// 真实下载目录（音乐文件落盘处）。
    DownloadDir,
    /// 曲库位置（音乐目录 / 曲库根）。
    LibraryDir,
    /// 安装目录（程序本体，非下载目录）。
    InstallDir,
    /// 缓存目录（不得当成下载目录）。
    CacheDir,
    /// 配置目录（设置文件所在，可能为空或不存在）。
    ConfigDir,
    /// 曲库数据库文件（只做存在性检查，绝不打开）。
    LibraryDatabase,
}

impl SlotKind {
    pub const ALL: [SlotKind; 6] = [
        SlotKind::DownloadDir,
        SlotKind::LibraryDir,
        SlotKind::InstallDir,
        SlotKind::CacheDir,
        SlotKind::ConfigDir,
        SlotKind::LibraryDatabase,
    ];

    pub fn code(self) -> &'static str {
        match self {
            SlotKind::DownloadDir => "download_dir",
            SlotKind::LibraryDir => "library_dir",
            SlotKind::InstallDir => "install_dir",
            SlotKind::CacheDir => "cache_dir",
            SlotKind::ConfigDir => "config_dir",
            SlotKind::LibraryDatabase => "library_database",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            SlotKind::DownloadDir => "下载目录",
            SlotKind::LibraryDir => "曲库位置",
            SlotKind::InstallDir => "安装目录",
            SlotKind::CacheDir => "缓存目录",
            SlotKind::ConfigDir => "配置目录",
            SlotKind::LibraryDatabase => "曲库数据库",
        }
    }
}

/// 该条来源是「怎么知道的」。界面必须按依据分别展示，不能笼统说「自动找到」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// 注册表值（只读查询）。
    RegistryValue,
    /// 平台自己的配置文件。
    PlatformConfig,
    /// rekordbox 配置（`rekordbox3.settings`）。
    RekordboxConfig,
    /// Windows 已知文件夹（系统登记的下载/音乐位置）。
    KnownFolder,
    /// 有限探测：仅在明确范围内（固定盘根目录 + 固定名称表，深度 1）看一眼。
    BoundedProbe,
    /// 用户手动选择。
    ManualSelection,
}

impl Basis {
    pub fn code(self) -> &'static str {
        match self {
            Basis::RegistryValue => "registry_value",
            Basis::PlatformConfig => "platform_config",
            Basis::RekordboxConfig => "rekordbox_config",
            Basis::KnownFolder => "known_folder",
            Basis::BoundedProbe => "bounded_probe",
            Basis::ManualSelection => "manual_selection",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Basis::RegistryValue => "注册表",
            Basis::PlatformConfig => "平台配置",
            Basis::RekordboxConfig => "rekordbox 配置",
            Basis::KnownFolder => "系统文件夹登记",
            Basis::BoundedProbe => "有限探测",
            Basis::ManualSelection => "手动选择",
        }
    }
}

/// 提示本身的可信度：哪些键名/文件名是本机真机核实过的，哪些只是沿用历史实现。
///
/// 计划 §一·B 规定「旧 Python/Go 实现仅供参考，只用来查注册表键名/配置文件名等历史事实」，
/// 因此历史键名可以出现在候选里，但**必须**标成 [`HintSource::LegacyImplementation`]，
/// 界面与报告要能看出「这条来自旧实现、本机未核实」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HintSource {
    /// 本机真机核实过（见 `findings/D14-source-discovery.md` 的真机证据）。
    VerifiedOnHost,
    /// 沿用历史实现的键名/文件名，本机未核实。
    #[serde(rename = "legacy_unverified")]
    LegacyImplementation,
    /// 行业命名惯例（例如客户端默认下载目录名）。
    NamingConvention,
    /// 外部公开资料（如 pyrekordbox 源码/官方 FAQ），本机未核实。
    /// `evidence` 必须写明具体出处；与 [`HintSource::LegacyImplementation`]
    /// 的区别是：这条不是「旧实现残留」，而是**外部仍在维护的实现**给出的事实。
    #[serde(rename = "external_unverified")]
    ExternalUnverified,
    /// 用户自己指定（手动选择）。
    UserProvided,
}

impl HintSource {
    pub fn code(self) -> &'static str {
        match self {
            HintSource::VerifiedOnHost => "verified_on_host",
            HintSource::LegacyImplementation => "legacy_unverified",
            HintSource::NamingConvention => "naming_convention",
            HintSource::ExternalUnverified => "external_unverified",
            HintSource::UserProvided => "user_provided",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            HintSource::VerifiedOnHost => "本机已核实",
            HintSource::LegacyImplementation => "旧实现键名（本机未核实）",
            HintSource::NamingConvention => "命名惯例",
            HintSource::ExternalUnverified => "外部资料（本机未核实）",
            HintSource::UserProvided => "用户指定",
        }
    }
}

/// 找不到时的原因分类（计划原文五类 + 真机必需的第六类）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// 找到且可用。
    Found,
    /// 配置过期：配置里写的路径已不存在（盘还在）。
    ConfigStale,
    /// 磁盘离线：配置指向的盘/网络位置当前不可用。
    DiskOffline,
    /// 无权限：路径存在但读不了（不尝试提权）。
    PermissionDenied,
    /// 目录为空：路径可用但一个条目都没有。
    DirectoryEmpty,
    /// 版本不支持：配置存在，但不是本模块认识的文件/目录布局。
    UnsupportedVersion,
    /// 本机没有任何该平台的配置（客户端未安装 / 从未运行）。
    NotConfigured,
}

impl State {
    pub const ALL_FAILURES: [State; 6] = [
        State::ConfigStale,
        State::DiskOffline,
        State::PermissionDenied,
        State::DirectoryEmpty,
        State::UnsupportedVersion,
        State::NotConfigured,
    ];

    pub fn code(self) -> &'static str {
        match self {
            State::Found => "found",
            State::ConfigStale => "config_stale",
            State::DiskOffline => "disk_offline",
            State::PermissionDenied => "permission_denied",
            State::DirectoryEmpty => "directory_empty",
            State::UnsupportedVersion => "unsupported_version",
            State::NotConfigured => "not_configured",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            State::Found => "已找到",
            State::ConfigStale => "配置过期",
            State::DiskOffline => "磁盘离线",
            State::PermissionDenied => "无权限",
            State::DirectoryEmpty => "目录为空",
            State::UnsupportedVersion => "版本不支持",
            State::NotConfigured => "没有配置",
        }
    }

    pub fn is_found(self) -> bool {
        self == State::Found
    }

    /// 失败时给用户的两条下一步（计划：「提供重新检测或手动选择」）。
    pub fn next_actions(self) -> Vec<&'static str> {
        if self.is_found() {
            Vec::new()
        } else {
            vec!["重新检测", "手动选择"]
        }
    }
}

/// 一条候选来源（界面「多个库或来源同时显示」的一行）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceSlot {
    /// 稳定机器标识：`<platform>.<kind>.<basis>`，用户勾选本次范围时用它。
    pub id: String,
    pub platform: Platform,
    pub kind: SlotKind,
    pub basis: Basis,
    /// 这条提示的可信度（本机核实 / 旧实现 / 命名惯例）。
    pub hint_source: HintSource,
    pub state: State,
    /// 解析出的路径；没有路径（例如「没有配置」）时为 null。
    pub path: Option<String>,
    /// 依据的具体出处：注册表键名+值名、配置文件绝对路径、探测范围。不含任何密钥。
    pub evidence: String,
    /// 中文原因 / 指引（失败时说明下一步）。
    pub detail: String,
    pub next_actions: Vec<&'static str>,
    /// 目录一级条目数（非递归；仅目录且可读时有值）。
    pub entries: Option<usize>,
    /// 条目数是否被上限截断（只影响计数，不影响判定）。
    pub entries_truncated: bool,
    /// 恒为 false：不默认全选，本次范围由用户勾选。
    pub selected: bool,
}

impl SourceSlot {
    /// 造一条「已找到」的槽位。
    #[allow(clippy::too_many_arguments)]
    pub fn found(
        platform: Platform,
        kind: SlotKind,
        basis: Basis,
        hint_source: HintSource,
        path: &str,
        evidence: String,
        detail: String,
        entries: Option<usize>,
        entries_truncated: bool,
    ) -> Self {
        SourceSlot {
            id: format!("{}.{}.{}", platform.code(), kind.code(), basis.code()),
            platform,
            kind,
            basis,
            hint_source,
            state: State::Found,
            path: Some(path.to_string()),
            evidence,
            detail,
            next_actions: Vec::new(),
            entries,
            entries_truncated,
            selected: false,
        }
    }

    /// 造一条失败槽位（原因必须来自 [`State::ALL_FAILURES`]）。
    pub fn failed(
        platform: Platform,
        kind: SlotKind,
        basis: Basis,
        hint_source: HintSource,
        state: State,
        path: Option<&str>,
        evidence: String,
        detail: String,
    ) -> Self {
        debug_assert!(!state.is_found(), "failed() 只能用于失败状态");
        SourceSlot {
            id: format!("{}.{}.{}", platform.code(), kind.code(), basis.code()),
            platform,
            kind,
            basis,
            hint_source,
            state,
            path: path.map(str::to_string),
            evidence,
            detail,
            next_actions: state.next_actions(),
            entries: None,
            entries_truncated: false,
            selected: false,
        }
    }
}

/// 有限探测的明确范围声明（写进报告，供界面原文展示）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanScope {
    /// 注册表：只读。
    pub registry_access: &'static str,
    /// 从不写注册表。
    pub registry_writes: bool,
    /// 从不提权。
    pub elevation: bool,
    /// 从不联网。
    pub network: bool,
    /// 从不全盘扫描。
    pub full_disk_scan: bool,
    /// 目录枚举最大深度（只数一级条目，不进子目录）。
    pub recursion_depth: u32,
    /// `config_only` = 只读注册表与配置；`bounded_probe` = 额外做了盘根有限探测。
    pub probe_mode: &'static str,
    /// 探测用的固定名称表（只在盘根、深度 1）。
    pub probe_names: Vec<&'static str>,
    /// 探测路径数上限（盘根数 × 名称数，一次 `stat` 一个）。
    pub max_probe_paths: usize,
    pub notes: Vec<&'static str>,
}

impl ScanScope {
    /// 计划 §08 C1 的硬约束原文口径。
    pub fn policy_notes() -> Vec<&'static str> {
        vec![
            "只在明确范围做有限枚举：注册表白名单键 + 已知配置文件名 + 盘根固定名称探测（深度 1）",
            "不默认全选：所有来源 selected=false，本次范围由用户勾选",
            "不改注册表、不提权、不联网、不写音乐库",
            "master.db 只做存在性检查，绝不打开",
        ]
    }
}

/// 质量闸门：发现阶段永远 unchecked。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Quality {
    pub state: &'static str,
    pub checked: bool,
    pub note: &'static str,
}

impl Default for Quality {
    fn default() -> Self {
        Quality {
            state: "unchecked",
            checked: false,
            note: QUALITY_NOTE,
        }
    }
}

/// 本次范围的选择状态（发现阶段不预选）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Selection {
    /// 恒为 `"none"`。
    pub default: &'static str,
    pub rule: &'static str,
    pub selected_ids: Vec<String>,
}

/// 计数（便于界面显示「共 N 个来源，M 个失败」）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub total: usize,
    pub found: usize,
    pub failed: usize,
    pub by_state: BTreeMap<String, usize>,
    pub by_platform_found: BTreeMap<String, usize>,
}

/// 主机事实（不含用户名等隐私；路径本身出现在 sources 里是必要的）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostFacts {
    pub os: &'static str,
    pub windows: bool,
    pub user_profile_present: bool,
    pub drive_letters_checked: usize,
}

/// 探测到的一份 rekordbox 安装（版本 + 安装目录 + 依据）。
///
/// 版本号是**从安装目录名/注册表值里读出来的原样字符串**，不做排序假设；
/// `confidence` 说明这套发现机制在本机是否核实过。6.x 的目录/注册表形态
/// 见 `findings/D14-source-discovery.md`（本机已核实）；7.x 的形态
/// （`%ProgramFiles%\rekordbox\rekordbox 7.x.y`）来自外部资料，本机未核实，
/// 因此标 [`HintSource::ExternalUnverified`]。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DetectedVersion {
    /// 版本字符串（如 `6.6.1`、`7.1.4`）。
    pub version: String,
    /// 主版本号（从版本串前导数字解析；解析不出时为 None）。
    pub major: Option<u32>,
    /// 安装目录（能定位到才有值）。
    pub install_dir: Option<String>,
    /// 具体出处：哪个注册表键/哪个目录/哪个配置文件。
    pub evidence: String,
    /// 该事实在本机是否核实过。
    pub confidence: HintSource,
}

impl DetectedVersion {
    /// 该版本写入路径是否已在本工具里验证过（目前只有 6.x；见
    /// `crates/rekordbox-scope/src/version.rs` 的写入门）。
    pub fn write_verified(&self) -> bool {
        self.major == Some(6)
    }

    /// 面向用户的一句话说明（不含任何质量结论）。
    pub fn note_zh(&self) -> String {
        match self.major {
            Some(6) => format!(
                "rekordbox {}（6.x 曲库格式已在本机真机曲库上只读验证并通过隔离排练；这是本工具当前可写入的版本家族）",
                self.version
            ),
            Some(7) => format!(
                "rekordbox {}（7.x 曲库格式与 6.x 同族：读取按同一格式适配，但本机没有 7 的曲库样本，未验证；写入未验证、默认拒绝）",
                self.version
            ),
            _ => format!("rekordbox {}（未在已验证版本家族内）", self.version),
        }
    }
}

/// 一次发现的完整报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiscoveryReport {
    pub schema: &'static str,
    pub module_version: String,
    pub generated_unix: u64,
    pub host: HostFacts,
    pub scan_scope: ScanScope,
    pub sources: Vec<SourceSlot>,
    /// 探测到的 rekordbox 安装版本（6.x/7.x 都可能出现；含依据与可信度）。
    pub rekordbox_versions: Vec<DetectedVersion>,
    pub counts: Counts,
    /// 发现成功的提示语（成功时恒为「已找到来源／音质未检查」）。
    pub status_line: &'static str,
    pub quality: Quality,
    pub selection: Selection,
}

impl DiscoveryReport {
    pub fn to_json_pretty(&self) -> String {
        serde_json::to_string_pretty(self).expect("报告序列化不会失败（全部为普通字段）")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_taxonomy_covers_plan_five_plus_missing_config() {
        // 计划原文：配置过期、磁盘离线、无权限、目录为空、版本不支持
        let codes: Vec<&str> = State::ALL_FAILURES.iter().map(|s| s.code()).collect();
        for required in [
            "config_stale",
            "disk_offline",
            "permission_denied",
            "directory_empty",
            "unsupported_version",
        ] {
            assert!(
                codes.contains(&required),
                "缺少计划要求的失败原因 {required}"
            );
        }
        // 第六类：真机必然出现的「本机没有该平台配置」
        assert!(codes.contains(&"not_configured"));
        assert_eq!(State::ALL_FAILURES.len(), 6);
    }

    #[test]
    fn every_failure_state_offers_recheck_or_manual_select() {
        for s in State::ALL_FAILURES {
            let actions = s.next_actions();
            assert_eq!(actions, vec!["重新检测", "手动选择"], "{:?}", s);
        }
        assert!(State::Found.next_actions().is_empty());
    }

    #[test]
    fn slot_defaults_are_not_selected() {
        let slot = SourceSlot::found(
            Platform::Rekordbox,
            SlotKind::LibraryDir,
            Basis::RekordboxConfig,
            HintSource::VerifiedOnHost,
            "C:/Users/example/AppData/Roaming/Pioneer/rekordbox",
            "rekordbox3.settings masterDbDirectory".into(),
            String::new(),
            Some(3),
            false,
        );
        assert!(!slot.selected);
        assert_eq!(slot.id, "rekordbox.library_dir.rekordbox_config");
    }

    #[test]
    fn quality_gate_is_unchecked_by_construction() {
        let q = Quality::default();
        assert!(!q.checked);
        assert_eq!(q.state, "unchecked");
        assert!(q.note.contains("音质未检查"));
    }

    /// JSON 里的名字必须与 `code()` 逐字一致——真机证据暴露过漂移
    /// （`platform` 序列化成 `qq_music`，而来源 ID 前缀是 `qqmusic`），
    /// 界面拿 `id` 去勾选就会对不上。
    #[test]
    fn json_names_match_code() {
        fn name<T: Serialize>(v: &T) -> String {
            serde_json::to_value(v)
                .expect("枚举可序列化")
                .as_str()
                .expect("枚举序列化成字符串")
                .to_string()
        }
        for p in Platform::ALL {
            assert_eq!(name(&p), p.code(), "平台 JSON 名与 code() 漂移：{p:?}");
        }
        for k in SlotKind::ALL {
            assert_eq!(name(&k), k.code(), "用途 JSON 名与 code() 漂移：{k:?}");
        }
        for b in [
            Basis::RegistryValue,
            Basis::PlatformConfig,
            Basis::RekordboxConfig,
            Basis::KnownFolder,
            Basis::BoundedProbe,
            Basis::ManualSelection,
        ] {
            assert_eq!(name(&b), b.code(), "依据 JSON 名与 code() 漂移：{b:?}");
        }
        for s in State::ALL_FAILURES.into_iter().chain([State::Found]) {
            assert_eq!(name(&s), s.code(), "状态 JSON 名与 code() 漂移：{s:?}");
        }
        for h in [
            HintSource::VerifiedOnHost,
            HintSource::LegacyImplementation,
            HintSource::NamingConvention,
            HintSource::ExternalUnverified,
            HintSource::UserProvided,
        ] {
            assert_eq!(
                name(&h),
                h.code(),
                "提示可信度 JSON 名与 code() 漂移：{h:?}"
            );
        }
    }

    /// 版本说明必须诚实：6.x 说「已验证」，7.x 说「读取适配、写入未验证、拒绝」。
    #[test]
    fn detected_version_notes_match_the_verification_state() {
        let v7 = DetectedVersion {
            version: "7.1.4".into(),
            major: Some(7),
            install_dir: None,
            evidence: "test".into(),
            confidence: HintSource::ExternalUnverified,
        };
        assert!(!v7.write_verified());
        assert!(v7.note_zh().contains("未验证"));
        assert!(v7.note_zh().contains("写入未验证、默认拒绝"));
        let v6 = DetectedVersion {
            version: "6.6.1".into(),
            major: Some(6),
            install_dir: None,
            evidence: "test".into(),
            confidence: HintSource::VerifiedOnHost,
        };
        assert!(v6.write_verified());
        assert!(v6.note_zh().contains("可写入"));
    }

    /// 来源 ID 的前缀必须就是平台 code + 用途 code + 依据 code。
    #[test]
    fn slot_id_is_built_from_codes() {
        let slot = SourceSlot::failed(
            Platform::QqMusic,
            SlotKind::ConfigDir,
            Basis::PlatformConfig,
            HintSource::LegacyImplementation,
            State::NotConfigured,
            None,
            "evidence".into(),
            "detail".into(),
        );
        assert_eq!(slot.id, "qqmusic.config_dir.platform_config");
        assert_eq!(
            slot.id.split('.').next().unwrap(),
            Platform::QqMusic.code(),
            "ID 前缀必须与 JSON platform 字段一致"
        );
    }
}
