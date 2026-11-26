// SPDX-License-Identifier: GPL-3.0-or-later
//! Use the Windows SDK already required by the public build; no new runtime dependency.
//!
//! Two build inputs are prepared here:
//! 1. the delivered 坏DJ icon package (`assets/huaidj-icons-v1`) is turned into
//!    the unified entry's icon payload — every one of the 70 icons in the three
//!    delivered colorways at the three delivered check tiers (16/20/24 px), as
//!    `data:` URIs, plus a machine-readable manifest the unit tests re-verify
//!    against the asset files (no hand-copied hashes);
//! 2. the Windows icon resources for the four front ends (unchanged for the
//!    three single tools; the unified entry now carries the delivered
//!    multi-size `toolbox.ico` from the same package).
use base64::Engine;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

/// The 70 delivered icon ids, in manifest order (`interface/manifest.json`).
const ICON_IDS: &[&str] = &[
    "calendar", "moon", "atlas", "info", "pin", "city", "club", "headphones", "users", "article",
    "layers", "external", "share", "heart", "toolbox", "convert", "image", "waveform", "library",
    "tag", "star", "note", "genre", "playlist", "duplicate", "purchase", "start-convert", "scan",
    "import", "export", "folder", "refresh", "search", "filter", "settings", "play", "pause",
    "stop", "close", "check", "warning", "error", "unknown", "undo", "backup", "restore", "link",
    "unlink", "chevron-left", "chevron-right", "chevron-up", "chevron-down", "menu", "download",
    "lock", "scan-cover", "scan-quality", "folder-discover", "cover-repair", "distance", "room",
    "set", "clock", "ticket", "map", "list", "locate", "sort", "select-all", "save",
];
/// Delivered colorways and check tiers (`interface/README.md`).
const COLORWAYS: [&str; 3] = ["normal-dark", "normal-light", "selected"];
const TIERS: [u32; 3] = [16, 20, 24];
const PACKAGE_RELATIVE: &str = "../../assets/huaidj-icons-v1";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RC");
    generate_icon_payload();
    generate_build_fingerprint();
    windows_icon_resources();
}

// ---------------------------------------------------------------- icon payload
fn package_root() -> PathBuf {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join(PACKAGE_RELATIVE);
    assert!(
        root.is_dir(),
        "delivered icon package is missing: {}（坏DJ 图标资产 v1 必须随仓库提供）",
        root.display()
    );
    root
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Write `$OUT_DIR/icons-data.js` (the `window.HUAIDJ_ICONS` payload) and
/// `$OUT_DIR/icons-manifest.json` (per-file facts used by tests and evidence).
fn generate_icon_payload() {
    let root = package_root();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let engine = base64::engine::general_purpose::STANDARD;
    let mut png: Map<String, Value> = Map::new();
    let mut rows: Vec<Value> = Vec::new();
    let mut embedded = 0usize;
    for colorway in COLORWAYS {
        let mut per_colorway: Map<String, Value> = Map::new();
        for tier in TIERS {
            let dir = root.join("interface").join("png").join(colorway).join(tier.to_string());
            println!("cargo:rerun-if-changed={}", dir.display());
            let listed = fs::read_dir(&dir)
                .unwrap_or_else(|e| panic!("icon tier directory is unreadable: {} ({e})", dir.display()))
                .count();
            assert_eq!(
                listed,
                ICON_IDS.len(),
                "delivered tier directory no longer holds exactly the 70 icons: {}",
                dir.display()
            );
            let mut per_tier: Map<String, Value> = Map::new();
            for id in ICON_IDS {
                let relative = format!("interface/png/{colorway}/{tier}/{id}.png");
                let path = root.join(&relative);
                println!("cargo:rerun-if-changed={}", path.display());
                let bytes = fs::read(&path).unwrap_or_else(|e| panic!("icon missing: {} ({e})", path.display()));
                assert!(!bytes.is_empty(), "icon is empty: {}", path.display());
                let sha256 = hex(&Sha256::digest(&bytes));
                per_tier.insert(
                    (*id).to_string(),
                    json!(format!("data:image/png;base64,{}", engine.encode(&bytes))),
                );
                rows.push(json!({
                    "id": id,
                    "colorway": colorway,
                    "tier": tier,
                    "file": relative,
                    "sha256": sha256,
                    "bytes": bytes.len(),
                }));
                embedded += 1;
            }
            per_colorway.insert(tier.to_string(), Value::Object(per_tier));
        }
        png.insert((*colorway).to_string(), Value::Object(per_colorway));
    }
    // 品牌位：交付包里给暗底用的 toolbox 标记与横版字标（字标用转曲版本，
    // 不依赖 Noto 字体；两枚都按原始 SVG 字节嵌成 data URI）。
    let mut brand = Map::new();
    let mut brand_rows: Vec<Value> = Vec::new();
    for (key, relative) in [
        ("mark", "brand/toolbox/toolbox_green.svg"),
        ("lockup", "brand/lockups/toolbox_lockup_green_outlined.svg"),
    ] {
        let path = root.join(relative);
        println!("cargo:rerun-if-changed={}", path.display());
        let bytes = fs::read(&path).unwrap_or_else(|e| panic!("brand asset missing: {} ({e})", path.display()));
        brand_rows.push(json!({
            "kind": key,
            "file": relative,
            "sha256": hex(&Sha256::digest(&bytes)),
            "bytes": bytes.len(),
        }));
        brand.insert(key.to_string(), json!(format!("data:image/svg+xml;base64,{}", engine.encode(&bytes))));
    }
    let payload = json!({
        "schema": "mixtape.dj-icons-payload.v1",
        "package": "assets/huaidj-icons-v1",
        "package_version": "1.0.0",
        "icons": ICON_IDS.len(),
        "colorways": COLORWAYS,
        "tiers": TIERS,
        "brand": Value::Object(brand),
        "png": png,
    });
    let script = format!(
        "window.HUAIDJ_ICONS={};\n",
        serde_json::to_string(&payload).expect("icon payload serializes")
    );
    fs::write(out.join("icons-data.js"), &script).unwrap();
    fs::write(
        out.join("icons-manifest.json"),
        serde_json::to_string_pretty(&json!({
            "schema": "mixtape.dj-icons-manifest.v1",
            "package": "assets/huaidj-icons-v1",
            "package_version": "1.0.0",
            "icons": ICON_IDS.len(),
            "files": rows,
            "brand": brand_rows,
        }))
        .unwrap(),
    )
    .unwrap();
    println!("cargo:rustc-env=HUAIDJ_ICONS_PAYLOAD_SHA256={}", hex(&Sha256::digest(script.as_bytes())));
    println!("cargo:rustc-env=HUAIDJ_ICONS_PAYLOAD_BYTES={}", script.len());
    println!("cargo:rustc-env=HUAIDJ_ICONS_EMBEDDED={embedded}");
}

// ------------------------------------------------------------ build fingerprint
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn utc_now_rfc3339() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    debug_assert_eq!(days_from_civil(year, m, d), days);
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Git short hash and build time are injected as compile-time environment
/// variables; `.git/HEAD` (and the branch it names) are tracked so a new commit
/// refreshes the fingerprint without touching any source file.
fn generate_build_fingerprint() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let git_short = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&manifest)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "nogit".to_string());
    println!("cargo:rustc-env=HUAIDJ_GIT_SHORT={git_short}");
    println!("cargo:rustc-env=HUAIDJ_BUILT_AT={}", utc_now_rfc3339());
    println!(
        "cargo:rustc-env=HUAIDJ_TARGET={}",
        env::var("TARGET").unwrap_or_else(|_| "unknown".into())
    );
    if let Ok(git_dir) = Command::new("git")
        .args(["rev-parse", "--git-dir"])
        .current_dir(&manifest)
        .output()
    {
        if git_dir.status.success() {
            let git_dir = manifest.join(String::from_utf8_lossy(&git_dir.stdout).trim());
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

// -------------------------------------------------------------- Windows icons
/// Every front end carries the delivered app-icon set from
/// `assets/huaidj-app-icons-v1` in resource groups 100 (EXE/shortcut) and 200
/// (dark native title bar) — same file for both groups: the plate is dark
/// `#080A08`, so it stays legible on every background and the two groups cannot
/// drift apart. The unified entry keeps the delivered brand `toolbox.ico`; the
/// three single tools moved from the B1 handoff icons to the official set so all
/// four EXEs (and the other product EXEs) read as one family. The shared helper
/// compiles the resource script with the Windows SDK `rc.exe` this build
/// already requires (no new runtime dependency).
fn windows_icon_resources() {
    for (bin, icon) in [
        ("HuaiDJAudioPrepare", "assets/huaidj-app-icons-v1/ico/HuaiDJAudioPrepare.ico"),
        ("HuaiDJLibraryOrganize", "assets/huaidj-app-icons-v1/ico/HuaiDJLibraryOrganize.ico"),
        ("HuaiDJLibraryHealth", "assets/huaidj-app-icons-v1/ico/HuaiDJLibraryHealth.ico"),
        ("HuaiDJToolbox", "assets/huaidj-icons-v1/brand/toolbox/toolbox.ico"),
    ] {
        huaidj_app_icon_resources::embed_icon(bin, icon);
    }
}
