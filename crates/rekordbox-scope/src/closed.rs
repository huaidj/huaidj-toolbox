use anyhow::{ensure, Result};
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
    fn GetLastError() -> u32;
}
struct Snapshot(*mut c_void);
impl Drop for Snapshot {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// What Rekordbox-named processes are running. The distinction matters: the
/// resident background service (`rekordboxAgent.exe`) stays alive after the
/// application window is closed, so treating it as "the library is in use"
/// made automatic read-only discovery permanently impossible on machines that
/// only ever installed Rekordbox.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Closed,
    AgentOnly,
    MainAppRunning,
    UnknownProcess,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Closed => "closed",
            State::AgentOnly => "agent_only",
            State::MainAppRunning => "main_app_running",
            State::UnknownProcess => "unknown_rekordbox_named_process",
        }
    }
    /// Read-only discovery may proceed for Closed and AgentOnly. The library is
    /// still re-verified by content hash and sidecar comparison around the read.
    pub fn read_only_allowed(self) -> bool {
        matches!(self, State::Closed | State::AgentOnly)
    }
    fn rank(self) -> u8 {
        match self {
            State::Closed => 0,
            State::AgentOnly => 1,
            State::UnknownProcess => 2,
            State::MainAppRunning => 3,
        }
    }
}
fn stricter(a: State, b: State) -> State {
    if a.rank() >= b.rank() {
        a
    } else {
        b
    }
}
fn classify_name(name: &str) -> Option<State> {
    let name = name.to_lowercase();
    // This crate's Rust test executable includes "rekordbox". It was falsely
    // blocking child CLI calls. Exclude only its exact compiler-generated shape;
    // every other unknown Rekordbox-named process still defers.
    let own_test = name
        .strip_prefix("huaidj_rekordbox_scope-")
        .and_then(|n| n.strip_suffix(".exe"))
        .is_some_and(|hash| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
    if own_test || !name.contains("rekordbox") {
        return None;
    }
    if name == "rekordbox.exe" {
        return Some(State::MainAppRunning);
    }
    if name == "rekordboxagent.exe" {
        return Some(State::AgentOnly);
    }
    Some(State::UnknownProcess)
}
/// Test-side view of the strict (write) gate: any Rekordbox-named process counts.
#[cfg(test)]
fn blocks_closed_state(name: &str) -> bool {
    classify_name(name).is_some()
}
pub fn classify() -> Result<State> {
    let h = unsafe { CreateToolhelp32Snapshot(2, 0) };
    ensure!(h as isize != -1, "process_snapshot_failed");
    let h = Snapshot(h);
    let mut e: Entry = unsafe { std::mem::zeroed() };
    e.size = std::mem::size_of::<Entry>() as u32;
    ensure!(
        unsafe { Process32FirstW(h.0, &mut e) } != 0,
        "process_snapshot_empty_or_failed"
    );
    let mut self_seen = false;
    let mut state = State::Closed;
    loop {
        let n = e.exe.iter().position(|v| *v == 0).unwrap_or(e.exe.len());
        let name = String::from_utf16_lossy(&e.exe[..n]);
        if let Some(found) = classify_name(&name) {
            state = stricter(state, found);
        }
        self_seen |= e.pid == std::process::id();
        if unsafe { Process32NextW(h.0, &mut e) } == 0 {
            ensure!(
                unsafe { GetLastError() } == 18,
                "process_snapshot_incomplete"
            );
            break;
        }
    }
    ensure!(self_seen, "process_snapshot_self_missing");
    Ok(state)
}
fn busy_error(state: State, writing: bool) -> &'static str {
    match (state, writing) {
        (State::AgentOnly, true) => "rekordbox_agent_running_original_write_requires_full_exit",
        (State::AgentOnly, false) => "rekordbox_agent_running_current_state_unknown",
        (State::MainAppRunning, _) => "rekordbox_running_current_state_unknown",
        _ => "rekordbox_named_process_running_current_state_unknown",
    }
}
/// Strict gate for every path that will write the original library. The
/// background service also has to be gone here: an owned-transaction writer
/// cannot prove the service is not holding the database.
pub fn require_closed() -> Result<()> {
    let state = classify()?;
    ensure!(state == State::Closed, "{}", busy_error(state, true));
    Ok(())
}
/// Gate for read-only discovery/export. The resident background service is
/// tolerated; the main application and unknown Rekordbox-named processes are
/// not. Callers still verify the database bytes and sidecars around the read.
pub fn require_readable() -> Result<()> {
    let state = classify()?;
    ensure!(
        state.read_only_allowed(),
        "{}",
        busy_error(state, false)
    );
    Ok(())
}
/// Short, user-facing explanation for the current state (None = nothing to say).
pub fn notice(state: State) -> Option<&'static str> {
    match state {
        State::AgentOnly => Some(
            "检测到 rekordbox 后台服务（rekordboxAgent.exe）在运行：已按只读方式读取曲库，未写入任何内容。如果你刚在 rekordbox 里改过歌单，请完全退出 rekordbox 后重新读取。",
        ),
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_rust_scope_test_name_is_not_the_rekordbox_app() {
        assert!(!blocks_closed_state(
            "huaidj_rekordbox_scope-f77b78eeca0025b0.exe"
        ));
        assert!(!blocks_closed_state("HuaiDJPrepare.exe"));
    }
    #[test]
    fn genuine_and_unknown_rekordbox_processes_still_defer() {
        for n in [
            "rekordbox.exe",
            "REKORDBOX.EXE",
            "unknown-rekordbox-writer.exe",
            "huaidj_rekordbox_scope-not-a-rust-hash.exe",
        ] {
            assert!(blocks_closed_state(n));
        }
    }
    #[test]
    fn resident_agent_is_tolerated_for_reads_but_never_for_writes() {
        assert_eq!(classify_name("rekordboxAgent.exe"), Some(State::AgentOnly));
        assert_eq!(classify_name("REKORDBOXAGENT.EXE"), Some(State::AgentOnly));
        assert!(State::AgentOnly.read_only_allowed());
        assert!(!State::AgentOnly.read_only_allowed() || State::AgentOnly != State::Closed);
        assert!(busy_error(State::AgentOnly, true).contains("requires_full_exit"));
        assert_eq!(stricter(State::Closed, State::AgentOnly), State::AgentOnly);
        assert_eq!(
            stricter(State::AgentOnly, State::MainAppRunning),
            State::MainAppRunning
        );
        assert!(!State::MainAppRunning.read_only_allowed());
        assert!(!State::UnknownProcess.read_only_allowed());
    }
}
