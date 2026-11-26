//! 探测环境抽象：真机实现（只读）与测试用假实现。
//!
//! 所有 IO 都从这一层走，是为了让「区分失败原因」可以被**离线单测穷举**
//! （磁盘离线 / 无权限 / 目录为空 / 配置过期 / 版本不支持），而不是只能靠真机碰运气。

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

/// 注册表根键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Hive {
    CurrentUser,
    LocalMachine,
}

impl Hive {
    pub fn code(self) -> &'static str {
        match self {
            Hive::CurrentUser => "HKCU",
            Hive::LocalMachine => "HKLM",
        }
    }
}

/// 注册表视图（32/64 位重定向）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegView {
    Default,
    Wow64_32,
    Wow64_64,
}

impl RegView {
    pub fn code(self) -> &'static str {
        match self {
            RegView::Default => "default",
            RegView::Wow64_32 => "wow64_32",
            RegView::Wow64_64 => "wow64_64",
        }
    }
}

/// 注册表读到的原始字符串值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegRaw {
    pub value: String,
    /// `REG_EXPAND_SZ`：值里可能含 `%VAR%`，展开在纯逻辑层做（可单测）。
    pub expand: bool,
}

/// 探测失败原因（由 IO 层给出，分类在 `probe` 层做）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeError {
    NotFound,
    NotADirectory,
    AccessDenied,
    TooLarge,
    Other(String),
}

impl ProbeError {
    pub fn code(&self) -> &'static str {
        match self {
            ProbeError::NotFound => "not_found",
            ProbeError::NotADirectory => "not_a_directory",
            ProbeError::AccessDenied => "access_denied",
            ProbeError::TooLarge => "too_large",
            ProbeError::Other(_) => "other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathMeta {
    pub is_dir: bool,
    pub is_file: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirListing {
    pub entries: usize,
    pub truncated: bool,
}

/// 盘根可用性（用于把「配置过期」和「磁盘离线」分开）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveRoot {
    Absent,
    Present(DriveKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Remote,
    CdRom,
    RamDisk,
    Unknown,
}

impl DriveKind {
    pub fn label_zh(self) -> &'static str {
        match self {
            DriveKind::Fixed => "本地磁盘",
            DriveKind::Removable => "可移动磁盘",
            DriveKind::Remote => "网络位置",
            DriveKind::CdRom => "光驱",
            DriveKind::RamDisk => "内存盘",
            DriveKind::Unknown => "未知类型",
        }
    }
}

/// 只读探测环境。
pub trait ProbeEnv {
    /// 环境变量（`%APPDATA%` 等）。
    fn var(&self, name: &str) -> Option<String>;
    /// 读一个注册表字符串值（只读）。
    fn reg_value(
        &self,
        hive: Hive,
        key_path: &str,
        value_name: &str,
        view: RegView,
    ) -> Result<RegRaw, ProbeError>;
    /// 枚举子键名（只读，带上限）。
    fn reg_subkeys(
        &self,
        hive: Hive,
        key_path: &str,
        view: RegView,
        max: usize,
    ) -> Result<Vec<String>, ProbeError>;
    /// 只看元数据，不打开文件内容。
    fn meta(&self, path: &str) -> Result<PathMeta, ProbeError>;
    /// 读文本文件（带上限；只用于平台配置与 rekordbox 设置）。
    fn read_text(&self, path: &str, max_bytes: usize) -> Result<String, ProbeError>;
    /// 数一级条目（非递归，带上限）。
    fn list_dir(&self, path: &str, max_entries: usize) -> Result<DirListing, ProbeError>;
    /// 列出一级条目**名字**（非递归，带上限；用于有限探测里的前缀识别）。
    fn list_names(&self, path: &str, max_entries: usize) -> Result<Vec<String>, ProbeError>;
    /// 盘根可用性。
    fn drive_root(&self, letter: char) -> DriveRoot;
}

/// 真机实现：`std::fs` + 只读注册表 API（见 [`crate::registry`]）。
pub struct RealEnv;

impl ProbeEnv for RealEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }

    fn reg_value(
        &self,
        hive: Hive,
        key_path: &str,
        value_name: &str,
        view: RegView,
    ) -> Result<RegRaw, ProbeError> {
        crate::registry::read_string(hive, key_path, value_name, view)
    }

    fn reg_subkeys(
        &self,
        hive: Hive,
        key_path: &str,
        view: RegView,
        max: usize,
    ) -> Result<Vec<String>, ProbeError> {
        crate::registry::subkeys(hive, key_path, view, max)
    }

    fn meta(&self, path: &str) -> Result<PathMeta, ProbeError> {
        let p = crate::probe::to_platform_path(path);
        match std::fs::metadata(&p) {
            Ok(md) => Ok(PathMeta {
                is_dir: md.is_dir(),
                is_file: md.is_file(),
            }),
            Err(e) => Err(classify_io(&e)),
        }
    }

    fn read_text(&self, path: &str, max_bytes: usize) -> Result<String, ProbeError> {
        use std::io::Read;
        let p = crate::probe::to_platform_path(path);
        let f = std::fs::File::open(&p).map_err(|e| classify_io(&e))?;
        let md = f.metadata().map_err(|e| classify_io(&e))?;
        if md.is_dir() {
            return Err(ProbeError::NotADirectory);
        }
        let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
        f.take(max_bytes as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|e| classify_io(&e))?;
        if buf.len() > max_bytes {
            return Err(ProbeError::TooLarge);
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    fn list_dir(&self, path: &str, max_entries: usize) -> Result<DirListing, ProbeError> {
        let p = crate::probe::to_platform_path(path);
        let rd = std::fs::read_dir(&p).map_err(|e| classify_io(&e))?;
        let mut n = 0usize;
        for entry in rd {
            let entry = entry.map_err(|e| classify_io(&e))?;
            let _ = entry;
            n += 1;
            if n > max_entries {
                return Ok(DirListing {
                    entries: max_entries,
                    truncated: true,
                });
            }
        }
        Ok(DirListing {
            entries: n,
            truncated: false,
        })
    }

    fn list_names(&self, path: &str, max_entries: usize) -> Result<Vec<String>, ProbeError> {
        let p = crate::probe::to_platform_path(path);
        let rd = std::fs::read_dir(&p).map_err(|e| classify_io(&e))?;
        let mut out = Vec::new();
        for entry in rd {
            let entry = entry.map_err(|e| classify_io(&e))?;
            if out.len() >= max_entries {
                break;
            }
            out.push(entry.file_name().to_string_lossy().into_owned());
        }
        Ok(out)
    }

    fn drive_root(&self, letter: char) -> DriveRoot {
        crate::registry::drive_root(letter)
    }
}

fn classify_io(e: &std::io::Error) -> ProbeError {
    match e.kind() {
        std::io::ErrorKind::NotFound => ProbeError::NotFound,
        std::io::ErrorKind::PermissionDenied => ProbeError::AccessDenied,
        std::io::ErrorKind::NotADirectory => ProbeError::NotADirectory,
        _ => {
            // Windows 会把「设备未就绪 / 路径不可用」等映射到其它 kind，保留原始 kind。
            ProbeError::Other(format!("{:?}", e.kind()))
        }
    }
}

// ---------------------------------------------------------------------------
// 测试用假环境：可编程地模拟盘离线 / 无权限 / 空目录 / 版本不支持。
// ---------------------------------------------------------------------------

/// 可编程假环境。`probed` 记录所有被问过的路径，用于断言探测范围有限。
#[derive(Default)]
pub struct FakeEnv {
    pub vars: BTreeMap<String, String>,
    pub values: BTreeMap<(String, String, String), Result<RegRaw, ProbeError>>,
    pub subkeys: BTreeMap<(String, String), Result<Vec<String>, ProbeError>>,
    pub paths: BTreeMap<String, Result<PathMeta, ProbeError>>,
    pub dirs: BTreeMap<String, Result<DirListing, ProbeError>>,
    pub names: BTreeMap<String, Result<Vec<String>, ProbeError>>,
    pub texts: BTreeMap<String, Result<String, ProbeError>>,
    pub drives: BTreeMap<char, DriveRoot>,
    pub probed: RefCell<Vec<String>>,
    pub reg_reads: Cell<usize>,
}

impl FakeEnv {
    pub fn new() -> Self {
        FakeEnv::default()
    }

    /// 典型 Windows 主机：C: 固定盘存在。
    pub fn windows_like() -> Self {
        let mut env = FakeEnv::new();
        env.drives.insert('C', DriveRoot::Present(DriveKind::Fixed));
        env.paths.insert(
            "C:/".into(),
            Ok(PathMeta {
                is_dir: true,
                is_file: false,
            }),
        );
        env
    }

    pub fn var(mut self, name: &str, value: &str) -> Self {
        self.vars.insert(name.to_string(), value.to_string());
        self
    }

    pub fn drive(mut self, letter: char, kind: DriveKind) -> Self {
        self.drives.insert(letter, DriveRoot::Present(kind));
        self.paths.insert(
            format!("{}:/", letter),
            Ok(PathMeta {
                is_dir: true,
                is_file: false,
            }),
        );
        self
    }

    pub fn reg(mut self, hive: Hive, key: &str, name: &str, value: &str, expand: bool) -> Self {
        self.values.insert(
            (hive.code().to_string(), key.to_string(), name.to_string()),
            Ok(RegRaw {
                value: value.to_string(),
                expand,
            }),
        );
        self
    }

    pub fn reg_err(mut self, hive: Hive, key: &str, name: &str, err: ProbeError) -> Self {
        self.values.insert(
            (hive.code().to_string(), key.to_string(), name.to_string()),
            Err(err),
        );
        self
    }

    pub fn reg_subkeys(mut self, hive: Hive, key: &str, keys: &[&str]) -> Self {
        self.subkeys.insert(
            (hive.code().to_string(), key.to_string()),
            Ok(keys.iter().map(|s| s.to_string()).collect()),
        );
        self
    }

    /// 目录存在且一级条目数为 `entries`（0 = 空目录）。
    pub fn dir(mut self, path: &str, entries: usize) -> Self {
        self.paths.insert(
            path.to_string(),
            Ok(PathMeta {
                is_dir: true,
                is_file: false,
            }),
        );
        self.dirs.insert(
            path.to_string(),
            Ok(DirListing {
                entries,
                truncated: false,
            }),
        );
        self
    }

    /// 给目录补一份「一级条目名字」列表（前缀识别用）。
    pub fn names(mut self, path: &str, list: &[&str]) -> Self {
        self.names.insert(
            path.to_string(),
            Ok(list.iter().map(|s| s.to_string()).collect()),
        );
        self
    }

    pub fn dir_err(mut self, path: &str, err: ProbeError) -> Self {
        self.dirs.insert(path.to_string(), Err(err));
        self.paths.insert(
            path.to_string(),
            Ok(PathMeta {
                is_dir: true,
                is_file: false,
            }),
        );
        self
    }

    pub fn file(mut self, path: &str) -> Self {
        self.paths.insert(
            path.to_string(),
            Ok(PathMeta {
                is_dir: false,
                is_file: true,
            }),
        );
        self
    }

    pub fn missing(mut self, path: &str) -> Self {
        self.paths
            .insert(path.to_string(), Err(ProbeError::NotFound));
        self
    }

    pub fn path_err(mut self, path: &str, err: ProbeError) -> Self {
        self.paths.insert(path.to_string(), Err(err));
        self
    }

    pub fn text(mut self, path: &str, body: &str) -> Self {
        self.paths.insert(
            path.to_string(),
            Ok(PathMeta {
                is_dir: false,
                is_file: true,
            }),
        );
        self.texts.insert(path.to_string(), Ok(body.to_string()));
        self
    }

    pub fn probed_paths(&self) -> Vec<String> {
        self.probed.borrow().clone()
    }
}

impl ProbeEnv for FakeEnv {
    fn var(&self, name: &str) -> Option<String> {
        self.vars.get(name).cloned()
    }

    fn reg_value(
        &self,
        hive: Hive,
        key_path: &str,
        value_name: &str,
        _view: RegView,
    ) -> Result<RegRaw, ProbeError> {
        self.reg_reads.set(self.reg_reads.get() + 1);
        self.probed
            .borrow_mut()
            .push(format!("reg:{}:{}:{}", hive.code(), key_path, value_name));
        self.values
            .get(&(
                hive.code().to_string(),
                key_path.to_string(),
                value_name.to_string(),
            ))
            .cloned()
            .unwrap_or(Err(ProbeError::NotFound))
    }

    fn reg_subkeys(
        &self,
        hive: Hive,
        key_path: &str,
        _view: RegView,
        _max: usize,
    ) -> Result<Vec<String>, ProbeError> {
        self.reg_reads.set(self.reg_reads.get() + 1);
        self.probed
            .borrow_mut()
            .push(format!("regkeys:{}:{}", hive.code(), key_path));
        self.subkeys
            .get(&(hive.code().to_string(), key_path.to_string()))
            .cloned()
            .unwrap_or(Err(ProbeError::NotFound))
    }

    fn meta(&self, path: &str) -> Result<PathMeta, ProbeError> {
        self.probed.borrow_mut().push(format!("meta:{path}"));
        self.paths
            .get(path)
            .cloned()
            .unwrap_or(Err(ProbeError::NotFound))
    }

    fn read_text(&self, path: &str, _max_bytes: usize) -> Result<String, ProbeError> {
        self.probed.borrow_mut().push(format!("read:{path}"));
        self.texts
            .get(path)
            .cloned()
            .unwrap_or(Err(ProbeError::NotFound))
    }

    fn list_dir(&self, path: &str, _max_entries: usize) -> Result<DirListing, ProbeError> {
        self.probed.borrow_mut().push(format!("dir:{path}"));
        self.dirs
            .get(path)
            .cloned()
            .unwrap_or(Err(ProbeError::NotFound))
    }

    fn list_names(&self, path: &str, _max_entries: usize) -> Result<Vec<String>, ProbeError> {
        self.probed.borrow_mut().push(format!("names:{path}"));
        self.names
            .get(path)
            .cloned()
            .unwrap_or(Err(ProbeError::NotFound))
    }

    fn drive_root(&self, letter: char) -> DriveRoot {
        self.probed.borrow_mut().push(format!("drive:{letter}"));
        self.drives
            .get(&letter.to_ascii_uppercase())
            .copied()
            .unwrap_or(DriveRoot::Absent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_env_reports_missing_by_default() {
        let env = FakeEnv::windows_like();
        assert_eq!(env.meta("C:/nope"), Err(ProbeError::NotFound));
        assert_eq!(env.drive_root('Z'), DriveRoot::Absent);
        assert_eq!(env.drive_root('c'), DriveRoot::Present(DriveKind::Fixed));
    }

    #[test]
    fn fake_env_can_model_denied_and_empty() {
        let env = FakeEnv::windows_like()
            .dir_err("C:/locked", ProbeError::AccessDenied)
            .dir("C:/empty", 0);
        assert_eq!(env.list_dir("C:/locked", 10), Err(ProbeError::AccessDenied));
        assert_eq!(env.list_dir("C:/empty", 10).unwrap().entries, 0);
    }
}
