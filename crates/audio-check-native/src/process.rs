use crate::error;
use huaidj_job_core::{ErrorCode, JobError};
use std::{
    ffi::c_void,
    io::Read,
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
type Handle = *mut c_void;
#[repr(C)]
#[derive(Default)]
struct BasicLimits {
    process_time: i64,
    job_time: i64,
    flags: u32,
    min_ws: usize,
    max_ws: usize,
    active: u32,
    affinity: usize,
    priority: u32,
    scheduling: u32,
}
#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_ops: u64,
    write_ops: u64,
    other_ops: u64,
    read_bytes: u64,
    write_bytes: u64,
    other_bytes: u64,
}
#[repr(C)]
#[derive(Default)]
struct ExtendedLimits {
    basic: BasicLimits,
    io: IoCounters,
    process_memory: usize,
    job_memory: usize,
    peak_process: usize,
    peak_job: usize,
}
#[repr(C)]
struct ThreadEntry {
    size: u32,
    usage: u32,
    thread: u32,
    owner: u32,
    base: i32,
    delta: i32,
    flags: u32,
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attr: Handle, name: *const u16) -> Handle;
    fn SetInformationJobObject(job: Handle, class: i32, info: *const c_void, size: u32) -> i32;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn TerminateJobObject(job: Handle, code: u32) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
    fn Thread32First(h: Handle, e: *mut ThreadEntry) -> i32;
    fn Thread32Next(h: Handle, e: *mut ThreadEntry) -> i32;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> Handle;
    fn ResumeThread(h: Handle) -> u32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
}
struct OwnedHandle(Handle);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
struct Guard {
    child: Child,
    job: OwnedHandle,
}
impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            TerminateJobObject(self.job.0, 0xdead);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
#[derive(Debug, Clone, Copy)]
pub struct ProcessPolicy {
    pub timeout: Duration,
    pub output_limit: usize,
}
#[derive(Debug)]
pub struct ProcessOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}
fn job() -> Result<OwnedHandle, JobError> {
    // SAFETY: anonymous object, native repr(C) layout, API retains no Rust pointers.
    let h = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
    if h.is_null() {
        return Err(error(ErrorCode::Io, "cannot create process ownership job"));
    }
    let job = OwnedHandle(h);
    let mut limits = ExtendedLimits::default();
    limits.basic.flags = 0x2000;
    if unsafe {
        SetInformationJobObject(
            h,
            9,
            (&limits as *const ExtendedLimits).cast(),
            std::mem::size_of::<ExtendedLimits>() as u32,
        )
    } == 0
    {
        return Err(error(
            ErrorCode::Io,
            "cannot set kill-on-close process ownership",
        ));
    }
    Ok(job)
}
fn resume_owned(pid: u32) -> Result<(), JobError> {
    // Snapshot is metadata only; select a thread belonging to OUR suspended child.
    let h = unsafe { CreateToolhelp32Snapshot(4, 0) };
    if h as isize == -1 {
        return Err(error(
            ErrorCode::Io,
            "cannot identify owned suspended thread",
        ));
    }
    let snapshot = OwnedHandle(h);
    let mut e = ThreadEntry {
        size: std::mem::size_of::<ThreadEntry>() as u32,
        usage: 0,
        thread: 0,
        owner: 0,
        base: 0,
        delta: 0,
        flags: 0,
    };
    let mut ok = unsafe { Thread32First(snapshot.0, &mut e) };
    while ok != 0 {
        if e.owner == pid {
            let thread = unsafe { OpenThread(2, 0, e.thread) };
            if thread.is_null() {
                return Err(error(ErrorCode::Io, "cannot resume owned suspended thread"));
            }
            let thread = OwnedHandle(thread);
            if unsafe { ResumeThread(thread.0) } == u32::MAX {
                return Err(error(ErrorCode::Io, "owned thread resume failed"));
            }
            return Ok(());
        }
        e.size = std::mem::size_of::<ThreadEntry>() as u32;
        ok = unsafe { Thread32Next(snapshot.0, &mut e) };
    }
    Err(error(ErrorCode::Io, "owned suspended thread unavailable"))
}
/// Diagnostics for an explicitly owned fixture PID only; no process enumeration.
pub fn owned_process_alive(pid: u32) -> Result<bool, JobError> {
    let h = unsafe { OpenProcess(0x00100000, 0, pid) };
    if h.is_null() {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(87) {
            return Ok(false);
        }
        return Err(error(ErrorCode::Io, "cannot inspect owned fixture PID"));
    }
    let h = OwnedHandle(h);
    match unsafe { WaitForSingleObject(h.0, 0) } {
        0 => Ok(false),
        258 => Ok(true),
        _ => Err(error(ErrorCode::Io, "owned fixture wait failed")),
    }
}
enum PipeEvent {
    Data(bool, Vec<u8>),
    End(bool),
    Error,
}
fn reader<R: Read + Send + 'static>(
    mut r: R,
    out: bool,
    tx: mpsc::SyncSender<PipeEvent>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name(
            if out {
                "stdout-reader"
            } else {
                "stderr-reader"
            }
            .into(),
        )
        .spawn(move || {
            let mut b = [0; 8192];
            loop {
                match r.read(&mut b) {
                    Ok(0) => {
                        let _ = tx.send(PipeEvent::End(out));
                        break;
                    }
                    Ok(n) => {
                        if tx.send(PipeEvent::Data(out, b[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = tx.send(PipeEvent::Error);
                        break;
                    }
                }
            }
        })
}
pub fn run_process<F: FnMut() -> bool>(
    exe: &Path,
    args: &[String],
    policy: ProcessPolicy,
    cancelled: F,
) -> Result<ProcessOutput, JobError> {
    run_process_with_stdin(exe, args, policy, Stdio::null(), cancelled, None)
}
pub(crate) fn run_process_file<F: FnMut() -> bool>(
    exe: &Path,
    args: &[String],
    policy: ProcessPolicy,
    input: std::fs::File,
    cancelled: F,
) -> Result<ProcessOutput, JobError> {
    run_process_with_stdin(exe, args, policy, Stdio::from(input), cancelled, None)
}
type StdoutSink<'a> = dyn FnMut(u32, &[u8]) -> Result<(), JobError> + 'a;
/// Stream bounded stdout chunks from an owned child; caller holds the source File.
/// PID is our child only, allowing explicit ownership checks without WMI/enumeration.
pub fn run_process_file_stream<F: FnMut() -> bool, S: FnMut(u32, &[u8]) -> Result<(), JobError>>(
    exe: &Path,
    args: &[String],
    policy: ProcessPolicy,
    input: std::fs::File,
    mut sink: S,
    cancelled: F,
) -> Result<ProcessOutput, JobError> {
    run_process_with_stdin(
        exe,
        args,
        policy,
        Stdio::from(input),
        cancelled,
        Some(&mut sink),
    )
}
fn run_process_with_stdin<F: FnMut() -> bool>(
    exe: &Path,
    args: &[String],
    policy: ProcessPolicy,
    input: Stdio,
    mut cancelled: F,
    mut sink: Option<&mut StdoutSink<'_>>,
) -> Result<ProcessOutput, JobError> {
    if policy.timeout.is_zero() || policy.output_limit == 0 || policy.output_limit > 4 * 1024 * 1024
    {
        return Err(error(
            ErrorCode::InvalidRequest,
            "invalid subprocess policy",
        ));
    }
    if cancelled() {
        return Err(error(ErrorCode::Cancelled, "cancelled before child launch"));
    }
    let job = job()?;
    let child = Command::new(exe)
        .args(args)
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x08000004)
        .spawn()
        .map_err(|_| {
            error(
                ErrorCode::DependencyMissing,
                "cannot launch pinned media executable",
            )
        })?;
    let mut g = Guard { child, job };
    if unsafe { AssignProcessToJobObject(g.job.0, g.child.as_raw_handle()) } == 0 {
        return Err(error(
            ErrorCode::Io,
            "child ownership assignment failed; child never resumed",
        ));
    }
    let stdout = g
        .child
        .stdout
        .take()
        .ok_or_else(|| error(ErrorCode::Io, "child stdout unavailable"))?;
    let stderr = g
        .child
        .stderr
        .take()
        .ok_or_else(|| error(ErrorCode::Io, "child stderr unavailable"))?;
    let (tx, rx) = mpsc::sync_channel(16);
    let t1 = reader(stdout, true, tx.clone())
        .map_err(|_| error(ErrorCode::Io, "cannot start stdout reader"))?;
    let t2 = match reader(stderr, false, tx.clone()) {
        Ok(t) => t,
        Err(_) => {
            drop(tx);
            drop(rx);
            drop(g);
            let _ = t1.join();
            return Err(error(ErrorCode::Io, "cannot start stderr reader"));
        }
    };
    drop(tx);
    let start = Instant::now();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut ends = [false; 2];
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        resume_owned(g.child.id())?;
        loop {
            if cancelled() {
                return Err(error(
                    ErrorCode::Cancelled,
                    "cancelled during media execution",
                ));
            }
            if start.elapsed() >= policy.timeout {
                return Err(error(
                    ErrorCode::Timeout,
                    "media execution exceeded per-item deadline",
                ));
            }
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(PipeEvent::Data(is_out, b)) => {
                    if is_out && let Some(consumer) = sink.as_mut() {
                        consumer(g.child.id(), &b)?;
                        continue;
                    }
                    let dst = if is_out { &mut out } else { &mut err };
                    if dst.len() + b.len() > policy.output_limit {
                        return Err(error(
                            ErrorCode::LimitExceeded,
                            "media output exceeded bounded pipe limit",
                        ));
                    }
                    dst.extend_from_slice(&b);
                }
                Ok(PipeEvent::End(is_out)) => ends[usize::from(is_out)] = true,
                Ok(PipeEvent::Error) => {
                    return Err(error(ErrorCode::Io, "media pipe reader failed"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) if !ends.iter().all(|x| *x) => {
                    return Err(error(
                        ErrorCode::Io,
                        "media readers disconnected prematurely",
                    ));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(Duration::from_millis(1))
                }
            }
            if ends.iter().all(|x| *x)
                && let Some(status) = g
                    .child
                    .try_wait()
                    .map_err(|_| error(ErrorCode::Io, "owned child wait failed"))?
            {
                return Ok(ProcessOutput {
                    exit_code: status.code().unwrap_or(-1),
                    stdout: std::mem::take(&mut out),
                    stderr: std::mem::take(&mut err),
                });
            }
        }
    }));
    // On every exit close the bounded queue first, kill the owned process tree, reap
    // the child, then join readers. Descendants cannot keep pipe handles alive.
    drop(rx);
    drop(g);
    let joined1 = t1.join().is_ok();
    let joined2 = t2.join().is_ok();
    let joined = joined1 && joined2;
    let outcome = match outcome {
        Ok(r) => r,
        Err(panic) => std::panic::resume_unwind(panic),
    };
    if !joined && outcome.is_ok() {
        return Err(error(ErrorCode::Io, "media reader panicked"));
    }
    outcome
}
