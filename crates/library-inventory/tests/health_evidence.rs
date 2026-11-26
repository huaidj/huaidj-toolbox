use huaidj_library_inventory::*;
use serde_json::{json, Value};
use std::path::PathBuf;

/// Locators for the historical real fixtures these tests replay. The documents
/// live outside the checkout and are read only; a clean machine has none of
/// them, so every test that needs them skips loudly instead of failing.
///   `MIXTAPE_TEST_M2_INVENTORY`  the historical m2.inventory.json
///   `MIXTAPE_TEST_HEALTH_INDEX`  the historical real.index.json
///   `MIXTAPE_TEST_M37_ROOT`      directory holding the m37 <case>.index.json files
/// Set `MIXTAPE_TEST_HEALTH_REQUIRED=1` to turn a missing fixture into a hard
/// failure instead of a skip (for stages that must never skip).
const ENV_M2: &str = "MIXTAPE_TEST_M2_INVENTORY";
const ENV_INDEX: &str = "MIXTAPE_TEST_HEALTH_INDEX";
const ENV_M37: &str = "MIXTAPE_TEST_M37_ROOT";
const ENV_REQUIRED: &str = "MIXTAPE_TEST_HEALTH_REQUIRED";

/// Existing file from `name`, or a loud skip (`None`); `case` names the test in
/// the notice and `example` shows one usable value.
fn env_file(name: &str, case: &str, example: &str) -> Option<PathBuf> {
    let value = std::env::var_os(name);
    if let Some(path) = value.as_deref().map(std::path::Path::new) {
        if path.is_file() {
            return Some(path.to_path_buf());
        }
    }
    let reason = match &value {
        Some(raw) => format!("{name} is set to \"{}\" but that is not an existing file.", PathBuf::from(raw).display()),
        None => format!("{name} is not set."),
    };
    if std::env::var_os(ENV_REQUIRED).as_deref() == Some(std::ffi::OsStr::new("1")) {
        panic!(
            "missing historical health-evidence fixture for {case}: {reason} \
             Unset {ENV_REQUIRED} to allow a skip instead."
        );
    }
    eprintln!(
        "SKIPPED {case}: historical health-evidence fixture not found: {reason}\n  \
         Set {ENV_M2} to the historical m2.inventory.json, {ENV_INDEX} to the historical\n  \
         real.index.json and {ENV_M37} to the directory holding the m37 *.index.json files, e.g.\n    \
         cmd.exe:    set \"{name}={example}\"\n  \
         These read-only historical documents stay outside the checkout; with them absent this\n  \
         test skips by design, and {ENV_REQUIRED}=1 makes it fail instead."
    );
    None
}

fn input() -> Option<(Vec<u8>, Value)> {
    let m2 = env_file(ENV_M2, "health_evidence (m2 inventory)", r"D:\evidence\m2.inventory.json")?;
    let index = env_file(ENV_INDEX, "health_evidence (real index)", r"D:\evidence\real.index.json")?;
    let b = std::fs::read(&m2).expect("read MIXTAPE_TEST_M2_INVENTORY");
    let q: Value =
        serde_json::from_slice(&std::fs::read(&index).expect("read MIXTAPE_TEST_HEALTH_INDEX"))
            .expect("parse MIXTAPE_TEST_HEALTH_INDEX");
    Some((b, q))
}
fn run(b: &[u8], q: &Value) -> Result<Value> {
    let x = serde_json::to_vec(q).unwrap();
    health_evidence::evaluate(b, &hash(b), &x, &hash(&x), |d| {
        std::fs::read(&d.path).map_err(|e| e.to_string())
    })
}
#[test]
fn true_three_historical_observations_keep_original_unknown() {
    let Some((b, q)) = input() else {
        return;
    };
    let p = run(&b, &q).unwrap();
    assert_eq!(p["inventory"], serde_json::from_slice::<Value>(&b).unwrap());
    assert_eq!(p["observations"].as_array().unwrap().len(), 3);
    assert_eq!(
        p["observations"][0]["classification"],
        "historical_original_exact"
    );
    assert_eq!(
        p["observations"][1]["classification"],
        "historical_derivative"
    );
    assert_eq!(
        p["inventory"]["objects"][0]["input"]["quality_observation"],
        json!({"observed":false,"value":null})
    );
    assert!(p["observations"][0]["observed_at"].is_null());
    assert_eq!(p["current_source_CAS"], "not_run");
    assert_eq!(p["can_write"], false);
}
#[test]
fn duplicate_schema_role_and_unbound_refs_reject() {
    let Some((b, q)) = input() else {
        return;
    };
    for (k, v) in [
        ("schema", json!("wrong")),
        ("execution_authorized", json!(true)),
    ] {
        let mut x = q.clone();
        x[k] = v;
        assert!(run(&b, &x).is_err());
    }
    let mut x = q.clone();
    x["observations"][0]["object_ref"] = json!("unknown");
    assert!(run(&b, &x).is_err());
    x = q.clone();
    x["observations"][1] = x["observations"][0].clone();
    assert!(run(&b, &x).is_err());
    x = q.clone();
    x["observations"][1]["role"] = json!("original_exact_bytes");
    assert!(run(&b, &x).is_err());
}
#[test]
fn bad_external_sha_reject() {
    let Some((b, mut q)) = input() else {
        return;
    };
    q["observations"][0]["documents"]["report"]["sha256"] = json!("0".repeat(64));
    assert!(run(&b, &q).is_err());
    let x = serde_json::to_vec(&q).unwrap();
    assert!(
        health_evidence::evaluate(&b, &"0".repeat(64), &x, &hash(&x), |d| std::fs::read(
            &d.path
        )
        .map_err(|e| e.to_string()))
        .is_err()
    );
}
#[test]
fn freshly_hashed_wrong_source_completed_or_schema_reject() {
    let Some((b, q)) = input() else {
        return;
    };
    for (kind, key, v) in [
        ("input_binding", "sources", json!([])),
        ("report", "status", json!("partial")),
        ("native_outcome", "source_sha256", json!("0".repeat(64))),
        ("job_request", "run_id", json!("different")),
        ("prepare_request", "schema", json!("wrong")),
    ] {
        let mut x = q.clone();
        let path = x["observations"][0]["documents"][kind]["path"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        doc[key] = v;
        let bytes = serde_json::to_vec(&doc).unwrap();
        x["observations"][0]["documents"][kind]["sha256"] = json!(hash(&bytes));
        let index = serde_json::to_vec(&x).unwrap();
        assert!(
            health_evidence::evaluate(
                &b,
                &hash(&b),
                &index,
                &hash(&index),
                |d| if d.path == path {
                    Ok(bytes.clone())
                } else {
                    std::fs::read(&d.path).map_err(|e| e.to_string())
                }
            )
            .is_err()
        );
    }
}

#[test]
fn safe_JSON_paths_reject_media_F_ads_dot_unc() {
    for path in [
        r"F:\evidence.json",
        r"C:\owned\media.wav",
        r"C:\owned\..\a.json",
        r"C:\owned\.\a.json",
        r"C:\owned\a.json:ads",
        r"C:\owned\NUL.json",
        r"\\host\share\a.json",
    ] {
        assert!(health_evidence::safe_json_path(std::path::Path::new(path)).is_err());
    }
}
#[test]
fn protected_promotion_and_index_authority_reject() {
    let Some((b, q)) = input() else {
        return;
    };
    let mut i: Value = serde_json::from_slice(&b).unwrap();
    i["objects"][0]["current_track_id"] = json!("186518501");
    assert!(run(&serde_json::to_vec(&i).unwrap(), &q).is_err());
    let mut i: Value = serde_json::from_slice(&b).unwrap();
    i["objects"][0]["input"]["library_protected"]["notes"] =
        json!({"observed":true,"value":"changed"});
    assert!(run(&serde_json::to_vec(&i).unwrap(), &q).is_err());
}
#[test]
fn JSON_hardlink_guard_is_real() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join(format!(
            "target/task-temp/json-link-health-{}",
            std::process::id()
        ));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("source.json");
    let a = dir.join("alias.json");
    std::fs::write(&p, b"{}").unwrap();
    std::fs::hard_link(&p, &a).unwrap();
    assert!(health_evidence::read_json(&p).is_err());
}

#[test]
fn independent_root_failures_now_reject() {
    let Some(root) = env_file(
        ENV_M37,
        "health_evidence (m37 independent root)",
        r"D:\evidence\m37",
    ) else {
        return;
    };
    let Some((b, _)) = input() else {
        return;
    };
    for name in ["unicode-relative-path", "zero-rate-channels-negative-peak"] {
        let p = root.join(format!("{name}.index.json"));
        let q: Value = serde_json::from_slice(
            &std::fs::read(&p).expect("read m37 index file"),
        )
        .expect("parse m37 index file");
        assert!(run(&b, &q).is_err(), "{name}");
    }
}
#[test]
fn arbitrary_unicode_paths_never_panic_and_valid_absolute_is_kept() {
    for p in [
        "🎵.json",
        "中.json",
        "é.json",
        "",
        "C",
        "C:",
        "C:🎵.json",
        "C:/🎵/../a.json",
        "\\\\?\\C:\\中.json",
    ] {
        assert!(
            health_evidence::safe_json_path(std::path::Path::new(p)).is_err(),
            "{p}"
        );
    }
    for p in [r"C:\owned\中文🎵.json", "C:/owned/中文🎵.json"] {
        assert!(
            health_evidence::safe_json_path(std::path::Path::new(p)).is_ok(),
            "{p}"
        );
    }
}
