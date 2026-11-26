//! Background tool launch policy shared by CLI and desktop workflows.
use std::{ffi::OsStr, process::Command};
pub fn background(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // GUI parents must not allocate a new console for each CLI tool.
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
}
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn background_has_no_console_and_preserves_stdout_stderr_and_failure() {
        let output = background(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "subprocess::tests::console_probe_child",
                "--nocapture",
            ])
            .env("MIXTAPE_CONSOLE_PROBE_CHILD", "1")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(7));
        assert!(String::from_utf8_lossy(&output.stderr).contains("expected-stderr"));
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|l| l == "MIXTAPE_CONSOLE_HANDLE=0"),
            "background child must never allocate or inherit a console window: {:?}",
            output
        );
    }
    #[test]
    fn console_probe_child() {
        if std::env::var("MIXTAPE_CONSOLE_PROBE_CHILD").as_deref() != Ok("1") {
            return;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetConsoleWindow() -> *mut std::ffi::c_void;
        }
        println!("MIXTAPE_CONSOLE_HANDLE={}", unsafe { GetConsoleWindow() }
            as usize);
        eprintln!("expected-stderr");
        std::process::exit(7);
    }
}
