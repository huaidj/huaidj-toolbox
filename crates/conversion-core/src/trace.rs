use serde::{Deserialize, Serialize};
use std::{cell::RefCell, ffi::OsString, path::Path};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Process {
    pub executable: String,
    pub argv: Vec<String>,
    pub exit_code: Option<i32>,
    pub terminated: bool,
    pub reaped: bool,
    pub stdout_sha256: Option<String>,
    pub stderr_sha256: Option<String>,
}
thread_local! {static LOG:RefCell<Vec<Process>>=const{RefCell::new(Vec::new())};}
pub fn clear() {
    LOG.with(|l| l.borrow_mut().clear());
}
pub fn take() -> Vec<Process> {
    LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
}
pub fn record(
    exe: &Path,
    args: &[OsString],
    exit: Option<i32>,
    terminated: bool,
    out: Option<&[u8]>,
    err: Option<&[u8]>,
) {
    use sha2::{Digest, Sha256};
    LOG.with(|l| {
        l.borrow_mut().push(Process {
            executable: exe.to_string_lossy().into(),
            argv: args.iter().map(|a| a.to_string_lossy().into()).collect(),
            exit_code: exit,
            terminated,
            reaped: true,
            stdout_sha256: out.map(|v| format!("{:x}", Sha256::digest(v))),
            stderr_sha256: err.map(|v| format!("{:x}", Sha256::digest(v))),
        })
    });
}
pub fn captured_stdout(bytes: &[u8]) {
    use sha2::{Digest, Sha256};
    LOG.with(|l| {
        if let Some(p) = l.borrow_mut().last_mut() {
            p.stdout_sha256 = Some(format!("{:x}", Sha256::digest(bytes)));
        }
    });
}
