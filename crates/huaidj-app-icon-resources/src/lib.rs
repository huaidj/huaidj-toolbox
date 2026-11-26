// SPDX-License-Identifier: GPL-3.0-or-later
//! Build-script helpers shared by every product crate.
//!
//! Two jobs, both proven by the unified entry (D23/E4) and now applied to the
//! whole product EXE set:
//!
//! 1. [`embed_icon`] compiles a one-entry icon resource script with the Windows
//!    SDK `rc.exe` and links it into exactly one binary target. The ICO itself
//!    is the delivered file from `assets/huaidj-app-icons-v1/ico/` (see its
//!    `manifest.json` for the per-EXE semantic mapping) — never re-encoded.
//!    Groups 100 (EXE/shortcut) and 200 (dark native title bar) carry the same
//!    ICO: the plate is dark `#080A08`, so it stays legible on every background
//!    and the two groups cannot drift apart.
//! 2. [`inject_git_short`] publishes the current commit as `HUAIDJ_GIT_SHORT`
//!    for `--version` output, with `rerun-if-changed` on `.git/HEAD` so a new
//!    commit refreshes it without touching any source file.
//!
//! Usage from a crate's `build.rs` (build-dependency, repo root is two levels
//! up from this crate's manifest directory):
//!
//! ```ignore
//! fn main() {
//!     huaidj_app_icon_resources::embed_icon(
//!         "HuaiDJStyle",
//!         "assets/huaidj-app-icons-v1/ico/HuaiDJStyle.ico",
//!     );
//!     huaidj_app_icon_resources::inject_git_short();
//! }
//! ```
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Repository root, resolved from this crate's own compile-time manifest path
/// (`<repo>/crates/huaidj-app-icon-resources` while the consumer's build script
/// runs with its own `CARGO_MANIFEST_DIR`, so this must not use that one).
fn repo_root() -> PathBuf {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = here.parent().and_then(Path::parent).map(Path::to_path_buf);
    let root = root.unwrap_or_else(|| panic!("helper crate must live at <repo>/crates/<name>: {}", here.display()));
    assert!(
        root.join("Cargo.toml").is_file(),
        "repository root not found above {}",
        here.display()
    );
    root
}

/// Link `relative_icon` (repository-relative path) into the `bin` binary target
/// as resource groups 100 and 200. No-op on non-Windows targets.
pub fn embed_icon(bin: &str, relative_icon: &str) {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon = repo_root().join(relative_icon);
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed=build.rs");
    assert!(
        icon.is_file(),
        "app icon asset missing: {} (expected from assets/huaidj-app-icons-v1)",
        icon.display()
    );
    let text = icon
        .to_str()
        .unwrap_or_else(|| panic!("icon path must be Unicode: {}", icon.display()))
        .replace('\\', "/");
    assert!(
        !text.contains(['"', '\n', '\r']),
        "icon path cannot contain quotes or newlines: {text}"
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set for build scripts"));
    let script = out.join(format!("{bin}.rc"));
    let resource = out.join(format!("{bin}.res"));
    fs::write(
        &script,
        format!("#pragma code_page(65001)\n100 ICON \"{text}\"\n200 ICON \"{text}\"\n"),
    )
    .unwrap_or_else(|error| panic!("cannot write {}: {error}", script.display()));
    let mut command = Command::new(env::var_os("RC").unwrap_or_else(|| "rc.exe".into()));
    command.arg("/nologo").arg("/fo").arg(&resource).arg(&script);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let status = command.status().unwrap_or_else(|error| {
        panic!("Windows SDK rc.exe is required (found via RC or PATH), got: {error}")
    });
    assert!(status.success(), "Windows icon resource compilation failed for {bin}");
    println!("cargo:rustc-link-arg-bin={bin}={}", resource.display());
}

/// Publish `HUAIDJ_GIT_SHORT` (short commit of the checkout the build runs in)
/// and re-run when the commit changes. `nogit` in a clean export without a
/// usable git dir — the same fallback the unified entry already uses.
pub fn inject_git_short() {
    let manifest = env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set");
    let manifest = PathBuf::from(manifest);
    let short = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&manifest)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "nogit".to_string());
    println!("cargo:rustc-env=HUAIDJ_GIT_SHORT={short}");
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--git-dir"])
        .current_dir(&manifest)
        .output()
    {
        if out.status.success() {
            let git_dir = manifest.join(String::from_utf8_lossy(&out.stdout).trim());
            let head = git_dir.join("HEAD");
            println!("cargo:rerun-if-changed={}", head.display());
            if let Ok(text) = fs::read_to_string(&head) {
                if let Some(reference) = text.strip_prefix("ref:") {
                    println!("cargo:rerun-if-changed={}", git_dir.join(reference.trim()).display());
                }
            }
        }
    }
}
