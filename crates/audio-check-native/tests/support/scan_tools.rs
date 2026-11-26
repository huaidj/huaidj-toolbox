//! Locator for the external pinned `ffmpeg.exe` / `ffprobe.exe` pair used by the
//! real-media integration tests in this crate.
//!
//! Resolution order:
//!   1. `HUAIDJ_SCAN_TOOLS_DIR` environment variable.
//!   2. Repository-local public locations: `<repo>/tools/scanner`, then `<repo>/tools/scan`.
//!
//! When neither yields a directory that contains both executables, `or_skip`
//! prints a loud, actionable notice on stderr and returns `None`; the calling
//! test returns early. That is a deliberate skip: not a silent pass, and not a
//! failure, so a clean checkout stays green without the private pinned tools.
//! Set `HUAIDJ_SCAN_TOOLS_REQUIRED=1` to turn a missing tools directory into a
//! hard test failure (for CI that must never skip).
//!
//! Why a runtime skip instead of `#[ignore]`: `#[ignore]` is a compile-time
//! attribute, so the same test target cannot run for real when the environment
//! variable is present, and it cannot explain what is missing. The runtime
//! check keeps one command for both modes and always prints the reason.

use std::path::{Path, PathBuf};

/// Environment variable that points at the pinned scan-tools directory.
pub const ENV_VAR: &str = "HUAIDJ_SCAN_TOOLS_DIR";
/// Set to `1` to fail instead of skipping when the tools are missing.
pub const ENV_REQUIRED: &str = "HUAIDJ_SCAN_TOOLS_REQUIRED";

pub fn has_tools(dir: &Path) -> bool {
    dir.join("ffmpeg.exe").is_file() && dir.join("ffprobe.exe").is_file()
}

/// The first candidate directory that actually holds the pinned pair, if any.
pub fn locate() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os(ENV_VAR) {
        candidates.push(PathBuf::from(dir));
    }
    if let Some(root) = Path::new(env!("CARGO_MANIFEST_DIR")).parent().and_then(Path::parent) {
        candidates.push(root.join("tools").join("scanner"));
        candidates.push(root.join("tools").join("scan"));
    }
    candidates.into_iter().find(|dir| has_tools(dir))
}

/// Tools directory for the calling test, or a loud skip (`None`).
///
/// Usage: `let Some(tools) = scan_tools::or_skip("file::test_name") else { return; };`
pub fn or_skip(case: &str) -> Option<PathBuf> {
    if let Some(dir) = locate() {
        return Some(dir);
    }
    let reason = match std::env::var_os(ENV_VAR) {
        Some(dir) => format!(
            "{ENV_VAR} is set to \"{}\" but it does not contain ffmpeg.exe and ffprobe.exe.",
            Path::new(&dir).display()
        ),
        None => format!("{ENV_VAR} is not set."),
    };
    if std::env::var_os(ENV_REQUIRED).as_deref() == Some(std::ffi::OsStr::new("1")) {
        panic!(
            "missing pinned scan tools for {case}: {reason} \
             Unset {ENV_REQUIRED} to allow a skip instead."
        );
    }
    eprintln!(
        "SKIPPED {case}: pinned ffmpeg/ffprobe scan tools not found: {reason}\n  \
         Set {ENV_VAR} to a directory that contains ffmpeg.exe and ffprobe.exe, e.g.\n    \
         cmd.exe:    set \"{ENV_VAR}=D:\\media-tools\\scan\"\n    \
         PowerShell: $env:{ENV_VAR} = 'D:\\media-tools\\scan'\n  \
         or place the pair in the repository at tools/scanner or tools/scan.\n  \
         With the tools absent this test skips by design; set {ENV_REQUIRED}=1 to fail instead.\n  \
         Select the checkout's pinned pair from a local package's tools/scan directory."
    );
    None
}
