//! Windows 注册表的**只读**访问层。
//!
//! 硬约束（计划 §08 C1：不改注册表、不提权）：
//! * 只用打开 / 查询 / 枚举 / 关闭四类读接口；
//! * 采样权限只申请 `KEY_READ`，从不申请写权限；
//! * 找不到时映射成 [`ProbeError`]，由上层区分「配置过期 / 磁盘离线 / 权限不够」；
//! * 值类型不是字符串时返回 `Other`，上层归类为「版本不支持」。
//!
//! 本文件里没有、也不允许出现任何创建/写入/删除注册表的调用；
//! `tests/read_only_sentinels.rs` 会逐字扫描源码来守住这条线。

use crate::env::{DriveKind, DriveRoot, Hive, ProbeError, RegRaw, RegView};

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA,
        ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
    };
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
        HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_SZ,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn root(hive: Hive) -> HKEY {
        match hive {
            Hive::CurrentUser => HKEY_CURRENT_USER,
            Hive::LocalMachine => HKEY_LOCAL_MACHINE,
        }
    }

    fn view_flag(view: RegView) -> u32 {
        match view {
            RegView::Default => 0,
            RegView::Wow64_32 => KEY_WOW64_32KEY,
            RegView::Wow64_64 => KEY_WOW64_64KEY,
        }
    }

    fn map(rc: u32) -> ProbeError {
        match rc {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => ProbeError::NotFound,
            ERROR_ACCESS_DENIED => ProbeError::AccessDenied,
            ERROR_INSUFFICIENT_BUFFER | ERROR_MORE_DATA => ProbeError::TooLarge,
            ERROR_NO_MORE_ITEMS => ProbeError::NotFound,
            other => ProbeError::Other(format!("win32_error_{other}")),
        }
    }

    /// 打开一个键（只读）。调用方保证配对关闭。
    fn open(hive: Hive, key_path: &str, view: RegView) -> Result<HKEY, ProbeError> {
        let key_w = to_wide(key_path);
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                root(hive),
                key_w.as_ptr(),
                0,
                KEY_READ | view_flag(view),
                &mut hkey,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(map(rc));
        }
        Ok(hkey)
    }

    pub fn read_string(
        hive: Hive,
        key_path: &str,
        value_name: &str,
        view: RegView,
    ) -> Result<RegRaw, ProbeError> {
        let hkey = open(hive, key_path, view)?;
        let name_w = to_wide(value_name);
        let mut ty: u32 = 0;
        let mut len: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut ty,
                std::ptr::null_mut(),
                &mut len,
            )
        };
        if rc != ERROR_SUCCESS {
            unsafe { RegCloseKey(hkey) };
            return Err(map(rc));
        }
        if ty != REG_SZ && ty != REG_EXPAND_SZ {
            unsafe { RegCloseKey(hkey) };
            return Err(ProbeError::Other(format!("reg_type_{ty}")));
        }
        let mut buf: Vec<u8> = vec![0; (len as usize).max(2)];
        let mut got = len;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut got,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if rc != ERROR_SUCCESS {
            return Err(map(rc));
        }
        let units: Vec<u16> = buf[..got as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|u| *u != 0)
            .collect();
        Ok(RegRaw {
            value: String::from_utf16_lossy(&units),
            expand: ty == REG_EXPAND_SZ,
        })
    }

    pub fn subkeys(
        hive: Hive,
        key_path: &str,
        view: RegView,
        max: usize,
    ) -> Result<Vec<String>, ProbeError> {
        let hkey = open(hive, key_path, view)?;
        let mut out = Vec::new();
        let mut index: u32 = 0;
        let mut buf = vec![0u16; 512];
        loop {
            if out.len() >= max {
                break;
            }
            let mut cch: u32 = buf.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    hkey,
                    index,
                    buf.as_mut_ptr(),
                    &mut cch,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc != ERROR_SUCCESS {
                unsafe { RegCloseKey(hkey) };
                return Err(map(rc));
            }
            out.push(String::from_utf16_lossy(&buf[..cch as usize]));
            index += 1;
        }
        unsafe { RegCloseKey(hkey) };
        Ok(out)
    }

    pub fn drive_root(letter: char) -> DriveRoot {
        let upper = letter.to_ascii_uppercase();
        if !upper.is_ascii_uppercase() {
            return DriveRoot::Absent;
        }
        let root = to_wide(&format!("{upper}:\\"));
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        match kind {
            1 => DriveRoot::Absent, // DRIVE_NO_ROOT_DIR
            2 => DriveRoot::Present(DriveKind::Removable),
            3 => DriveRoot::Present(DriveKind::Fixed),
            4 => DriveRoot::Present(DriveKind::Remote),
            5 => DriveRoot::Present(DriveKind::CdRom),
            6 => DriveRoot::Present(DriveKind::RamDisk),
            0 => DriveRoot::Present(DriveKind::Unknown),
            _ => DriveRoot::Present(DriveKind::Unknown),
        }
    }

    pub fn is_windows() -> bool {
        true
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn read_string(
        _hive: Hive,
        _key_path: &str,
        _value_name: &str,
        _view: RegView,
    ) -> Result<RegRaw, ProbeError> {
        Err(ProbeError::Other("registry_unavailable".into()))
    }

    pub fn subkeys(
        _hive: Hive,
        _key_path: &str,
        _view: RegView,
        _max: usize,
    ) -> Result<Vec<String>, ProbeError> {
        Err(ProbeError::Other("registry_unavailable".into()))
    }

    pub fn drive_root(_letter: char) -> DriveRoot {
        DriveRoot::Absent
    }

    pub fn is_windows() -> bool {
        false
    }
}

pub use imp::{drive_root, is_windows, read_string, subkeys};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_reads_are_reported_as_errors_off_windows() {
        // 在非 Windows 上实现必须诚实报「不可用」，而不是假装没找到。
        if !is_windows() {
            assert_eq!(
                read_string(Hive::CurrentUser, "Software", "x", RegView::Default),
                Err(ProbeError::Other("registry_unavailable".into()))
            );
        }
    }

    #[test]
    fn drive_root_letters_are_normalized() {
        // 小写/非法字符不 panic（真机语义由 Windows API 决定）。
        let _ = drive_root('d');
        let _ = drive_root('!');
    }
}
