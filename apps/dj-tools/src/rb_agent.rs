// SPDX-License-Identifier: GPL-3.0-or-later
//! 只结束 rekordbox 的**后台小助手**（`rekordboxAgent.exe`）。
//!
//! 用户 2026-10-14 产品裁决：需要写入曲库时，弹**一次**确认；用户点「继续」后
//! 由工具自己结束 rekordboxAgent，然后重新检测继续。绝不碰 rekordbox 主程序或
//! 任何其它进程，也不需要用户去任务管理器里找进程。
//!
//! 判定只按「进程名 + 安装路径」双重匹配，任一条不满足就不动它：
//! * 进程名与 `rekordboxAgent.exe` 完全一致（大小写不敏感）；
//! * 可执行文件**所在目录**里含 `rekordbox`（官网安装位置形如
//!   `C:\Program Files\Pioneer\rekordbox 6.6.1\rekordboxAgent-win32-x64\rekordboxAgent.exe`）。
//!
//! 没有小助手在跑时是空操作；结束失败也不重试（交给用户重启电脑或重开 rekordbox）。

/// 一条被处理过的进程记录（pid、进程名、可执行文件全路径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProcess {
    pub pid: u32,
    pub name: String,
    pub path: String,
}

/// 一次「结束后台小助手」的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StopOutcome {
    pub stopped: Vec<AgentProcess>,
    pub failed: Vec<AgentProcess>,
}

impl StopOutcome {
    /// 给用户的一句话（人话，不提进程管理器）。
    pub fn message(&self) -> String {
        if !self.stopped.is_empty() {
            return format!(
                "已把 rekordbox 的后台小助手关掉（{} 个）。点重新检测就可以继续。",
                self.stopped.len()
            );
        }
        if !self.failed.is_empty() {
            return "没能关掉 rekordbox 的后台小助手；重启电脑后再试一次最省事。".to_owned();
        }
        "没有找到需要处理的 rekordbox 后台小助手；可以直接继续。".to_owned()
    }
}

/// 这个「进程名 + 可执行文件路径」是不是 rekordbox 的后台小助手。
///
/// 名字必须一模一样；路径只看**目录部分**（防止把 `C:\随便\rekordboxAgent.exe`
/// 这种同名仿品当成它——目录里不含 rekordbox 就不算）。
pub fn is_rekordbox_agent(name: &str, path: &str) -> bool {
    if !name.eq_ignore_ascii_case("rekordboxAgent.exe") {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    match lower.rfind(['\\', '/']) {
        Some(sep) => lower[..sep].contains("rekordbox"),
        None => false,
    }
}

/// 结束所有**确认是** rekordbox 后台小助手的进程；只返回结果，不重试。
pub fn stop_rekordbox_agents() -> StopOutcome {
    let mut outcome = StopOutcome::default();
    for candidate in candidates() {
        if terminate(candidate.pid) {
            outcome.stopped.push(candidate);
        } else {
            outcome.failed.push(candidate);
        }
    }
    outcome
}

/// 当前正在运行的 rekordbox 后台小助手（只读枚举；名字或路径读不到就不列出来）。
#[allow(dead_code)] // 供写入流程/诊断以后按需展示；当前只有 stop 用它。
pub fn running_agents() -> Vec<AgentProcess> {
    candidates()
}

#[cfg(windows)]
fn candidates() -> Vec<AgentProcess> {
    imp::agents()
}

#[cfg(windows)]
fn terminate(pid: u32) -> bool {
    imp::terminate(pid)
}

#[cfg(not(windows))]
fn candidates() -> Vec<AgentProcess> {
    Vec::new()
}

#[cfg(not(windows))]
fn terminate(_pid: u32) -> bool {
    false
}

#[cfg(windows)]
mod imp {
    use super::{is_rekordbox_agent, AgentProcess};
    use std::ffi::c_void;

    #[repr(C)]
    struct Entry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        exe: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(h: *mut c_void, e: *mut Entry) -> i32;
        fn Process32NextW(h: *mut c_void, e: *mut Entry) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            h: *mut c_void,
            flags: u32,
            buffer: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn TerminateProcess(h: *mut c_void, code: u32) -> i32;
    }

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_TERMINATE: u32 = 0x0001;

    fn process_path(pid: u32) -> Option<String> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let mut buffer = [0u16; 1024];
        let mut size = buffer.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size) };
        unsafe { CloseHandle(handle) };
        if ok == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..size as usize]))
    }

    pub(super) fn agents() -> Vec<AgentProcess> {
        let mut out = vec![];
        let snapshot = unsafe { CreateToolhelp32Snapshot(2, 0) };
        if snapshot as isize == -1 {
            return out;
        }
        let mut entry: Entry = unsafe { std::mem::zeroed() };
        entry.size = std::mem::size_of::<Entry>() as u32;
        let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while ok {
            let end = entry.exe.iter().position(|v| *v == 0).unwrap_or(entry.exe.len());
            let name = String::from_utf16_lossy(&entry.exe[..end]);
            if name.eq_ignore_ascii_case("rekordboxAgent.exe") {
                // 路径读不到就不动它（宁可漏掉，也不误伤）。
                if let Some(path) = process_path(entry.pid) {
                    if is_rekordbox_agent(&name, &path) {
                        out.push(AgentProcess {
                            pid: entry.pid,
                            name,
                            path,
                        });
                    }
                }
            }
            ok = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        unsafe { CloseHandle(snapshot) };
        out
    }

    pub(super) fn terminate(pid: u32) -> bool {
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let ok = unsafe { TerminateProcess(handle, 0) } != 0;
        unsafe { CloseHandle(handle) };
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_official_agent_shape_is_recognized() {
        // 官网安装位置（主机的真实形状）。
        assert!(is_rekordbox_agent(
            "rekordboxAgent.exe",
            r"C:\Program Files\Pioneer\rekordbox 6.6.1\rekordboxAgent-win32-x64\rekordboxAgent.exe"
        ));
        assert!(is_rekordbox_agent(
            "REKORDBOXAGENT.EXE",
            "D:/Tools/rekordbox/rekordboxAgent.exe"
        ));
        // 主程序绝不匹配。
        assert!(!is_rekordbox_agent(
            "rekordbox.exe",
            r"C:\Program Files\Pioneer\rekordbox 6.6.1\rekordbox.exe"
        ));
        // 名字对但目录里没有 rekordbox：不放行（同名仿品）。
        assert!(!is_rekordbox_agent(
            "rekordboxAgent.exe",
            r"C:\Users\someone\Downloads\rekordboxAgent.exe"
        ));
        // 名字不对但路径像：不放行。
        assert!(!is_rekordbox_agent(
            "otherhelper.exe",
            r"C:\Program Files\Pioneer\rekordbox 6.6.1\rekordboxAgent-win32-x64\otherhelper.exe"
        ));
        assert!(!is_rekordbox_agent("rekordboxAgent.exe", ""));
    }

    #[test]
    fn the_plain_message_never_talks_about_process_management() {
        let mut outcome = StopOutcome::default();
        assert!(outcome.message().contains("没有找到"));
        outcome.stopped.push(AgentProcess {
            pid: 1,
            name: "rekordboxAgent.exe".into(),
            path: "x".into(),
        });
        assert!(outcome.message().contains("已把 rekordbox 的后台小助手关掉（1 个）"));
        for text in [outcome.message(), StopOutcome::default().message()] {
            for banned in ["任务管理器", "Terminate", "进程名", "PID", "pid"] {
                assert!(!text.contains(banned), "{banned}: {text}");
            }
        }
    }
}
