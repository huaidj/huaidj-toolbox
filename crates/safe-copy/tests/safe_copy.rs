#![cfg(windows)]
use huaidj_djset_plan_preview::safe::{self, Stop};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
#[test]
fn truncated_abandoned_receipt_does_not_block_a_later_owned_copy() {
    let r = demo();
    let p = prepared(&r);
    assert!(safe::apply(&r, hash(&p), Stop::AfterStage(0)).is_err());
    fs::write(r.join("control/events/staged-0000-0000.json"), b"{").unwrap();
    assert!(safe::apply(&r, hash(&p), Stop::None).is_ok());
    assert_eq!(safe::status(&r, hash(&p)).unwrap()["verified_copies"], 3);
}
#[test]
fn ancestor_file_target_conflict_is_rejected_before_review_in_either_order() {
    for reverse in [false, true] {
        let r = demo();
        let mut v = plan(&r);
        v["actions"][0]["target"] = json!(r.join("output/x"));
        v["actions"][1]["target"] = json!(r.join("output/x/child.wav"));
        if reverse {
            v["actions"].as_array_mut().unwrap().reverse();
        }
        save(&r, &v);
        assert!(safe::prepare(&r, &r.join("file-organize-plan.json")).is_err());
        assert!(!r.join("control/review.json").exists());
        assert!(!r.join("output/x").exists());
    }
}
#[test]
fn reparse_source_and_output_ancestor_are_rejected() {
    // Directory junctions exercise the same REPARSE_POINT rejection without
    // requiring the denied symbolic-link privilege. All endpoints are new samples.
    fn junction(target: &Path, link: &Path) {
        let output = std::process::Command::new(r"C:\Windows\System32\cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link.to_str().unwrap().replace('/', "\\"))
            .arg(target.to_str().unwrap().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        use std::os::windows::fs::MetadataExt;
        assert_ne!(
            fs::symlink_metadata(link).unwrap().file_attributes() & 0x400,
            0
        );
    }
    let r = demo();
    let mut v = plan(&r);
    junction(&r.join("input"), &r.join("input/link"));
    v["actions"][0]["source"] = json!(r.join("input/link/Second.wav"));
    save(&r, &v);
    assert!(safe::prepare(&r, &r.join("file-organize-plan.json")).is_err());
    let r = demo();
    let p = prepared(&r);
    fs::create_dir(r.join("output/alternate")).unwrap();
    junction(&r.join("output/alternate"), target(&p, 0).parent().unwrap());
    assert!(safe::apply(&r, hash(&p), Stop::None).is_err());
    assert!(fs::read_dir(r.join("output/alternate"))
        .unwrap()
        .next()
        .is_none());
}
#[test]
fn unicode_names_bind_distinct_real_files_and_case_aliases_bind_the_same_file() {
    let r = demo();
    let mut v = plan(&r);
    for (i, name) in ["İ.wav", "i.wav", "ß.wav"].iter().enumerate() {
        let s = r.join("input").join(name);
        fs::write(&s, format!("distinct unicode sample {i}").as_bytes()).unwrap();
        v["actions"][i]["source"] = json!(s);
    }
    save(&r, &v);
    let p = prepared(&r);
    assert_ne!(p["actions"][0]["identity"], p["actions"][1]["identity"]);
    safe::apply(&r, hash(&p), Stop::None).unwrap();
    for i in 0..3 {
        assert_eq!(
            fs::read(target(&p, i)).unwrap(),
            fs::read(source(&p, i)).unwrap()
        );
    }
    let r = demo();
    let mut v = plan(&r);
    v["actions"][2]["source"] = json!(r.join("input/second.WAV"));
    save(&r, &v);
    let p = prepared(&r);
    assert_eq!(p["actions"][1]["identity"], p["actions"][2]["identity"]);
}
#[test]
fn cli_resumes_after_publish_and_exclusive_lock_blocks_another_process() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::Command;
    let r = demo();
    let p = prepared(&r);
    assert!(safe::apply(&r, hash(&p), Stop::AfterPublish(0)).is_err());
    let exe = env!("CARGO_BIN_EXE_DjSetSafeCopy");
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(r.join("control/lock"))
        .unwrap();
    let denied = Command::new(exe)
        .arg("apply")
        .arg(&r)
        .arg(hash(&p))
        .output()
        .unwrap();
    assert_eq!(denied.status.code(), Some(2));
    assert!(!target(&p, 1).exists());
    drop(lock);
    let resumed = Command::new(exe)
        .arg("apply")
        .arg(&r)
        .arg(hash(&p))
        .output()
        .unwrap();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    let result: Value = serde_json::from_slice(&resumed.stdout).unwrap();
    assert_eq!(result["verified_existing_owned"], 1);
    assert_eq!(result["copied_this_run"], 2);
    let again = Command::new(exe)
        .arg("apply")
        .arg(&r)
        .arg(hash(&p))
        .output()
        .unwrap();
    assert!(again.status.success());
    let result: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(result["copied_this_run"], 0);
}
fn demo() -> PathBuf {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("test-samples");
    fs::create_dir_all(&base).unwrap();
    let root = base.join(format!(
        "sample-{}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    safe::init(&root, true).unwrap();
    root
}
fn plan(root: &Path) -> Value {
    serde_json::from_slice(&fs::read(root.join("file-organize-plan.json")).unwrap()).unwrap()
}
fn save(root: &Path, v: &Value) {
    fs::write(
        root.join("file-organize-plan.json"),
        serde_json::to_vec(v).unwrap(),
    )
    .unwrap();
}
fn prepared(root: &Path) -> Value {
    safe::prepare(root, &root.join("file-organize-plan.json")).unwrap()
}
fn hash(v: &Value) -> &str {
    v["review_sha256"].as_str().unwrap()
}
fn target(v: &Value, i: usize) -> PathBuf {
    PathBuf::from(v["actions"][i]["target"].as_str().unwrap())
}
fn source(v: &Value, i: usize) -> PathBuf {
    PathBuf::from(v["actions"][i]["source"].as_str().unwrap())
}
#[test]
fn copies_synthetic_wav_preserves_order_duplicates_sources_and_is_idempotent() {
    let r = demo();
    let p = prepared(&r);
    let original = fs::read(source(&p, 0)).unwrap();
    assert_eq!(p["actions"][0]["input_index"], 1);
    assert_eq!(p["actions"][1]["input_index"], 2);
    assert_eq!(p["actions"][2]["input_index"], 1);
    let result = safe::apply(&r, hash(&p), Stop::None).unwrap();
    assert_eq!(result["copied_this_run"], 3);
    for i in 0..3 {
        assert_eq!(
            fs::read(target(&p, i)).unwrap(),
            fs::read(source(&p, i)).unwrap()
        );
    }
    assert_eq!(fs::read(source(&p, 0)).unwrap(), original);
    assert_eq!(&original[..4], b"RIFF");
    let again = safe::apply(&r, hash(&p), Stop::None).unwrap();
    assert_eq!(again["copied_this_run"], 0);
    assert_eq!(again["verified_existing_owned"], 3);
    assert_eq!(safe::status(&r, hash(&p)).unwrap()["verified_copies"], 3);
}
#[test]
fn recovery_during_copy_after_stage_and_after_publish() {
    for stop in [
        Stop::DuringCopy(0),
        Stop::AfterStage(0),
        Stop::AfterPublish(0),
    ] {
        let r = demo();
        let p = prepared(&r);
        assert!(safe::apply(&r, hash(&p), stop).is_err());
        let result = safe::apply(&r, hash(&p), Stop::None).unwrap();
        assert_eq!(result["status"], "complete");
        for i in 0..3 {
            assert_eq!(
                fs::read(target(&p, i)).unwrap(),
                fs::read(source(&p, i)).unwrap()
            );
        }
    }
}
#[test]
fn existing_same_bytes_are_never_adopted_or_overwritten() {
    let r = demo();
    let p = prepared(&r);
    let t = target(&p, 2);
    fs::create_dir_all(t.parent().unwrap()).unwrap();
    fs::copy(source(&p, 2), &t).unwrap();
    let before = fs::read(&t).unwrap();
    assert!(safe::apply(&r, hash(&p), Stop::None).is_err());
    assert_eq!(fs::read(&t).unwrap(), before);
    assert!(!target(&p, 0).exists());
}
#[test]
fn prepare_rejects_existing_target_and_missing_source_without_review() {
    for missing in [false, true] {
        let r = demo();
        let v = plan(&r);
        if missing {
            fs::remove_file(v["actions"][2]["source"].as_str().unwrap()).unwrap();
        } else {
            let t = Path::new(v["actions"][2]["target"].as_str().unwrap());
            fs::create_dir_all(t.parent().unwrap()).unwrap();
            fs::write(t, b"existing").unwrap();
        }
        assert!(safe::prepare(&r, &r.join("file-organize-plan.json")).is_err());
        assert!(!r.join("control/review.json").exists());
    }
}
#[test]
fn review_hash_and_changed_bytes_are_rejected_before_any_output() {
    let r = demo();
    let p = prepared(&r);
    assert!(safe::apply(&r, &"0".repeat(64), Stop::None).is_err());
    fs::write(source(&p, 1), b"changed").unwrap();
    assert!(safe::apply(&r, hash(&p), Stop::None).is_err());
    assert!(!target(&p, 0).exists());
}
#[test]
fn same_bytes_replaced_source_is_rejected_by_identity() {
    let r = demo();
    let p = prepared(&r);
    let s = source(&p, 1);
    let b = fs::read(&s).unwrap();
    fs::rename(&s, r.join("input/retained-original.wav")).unwrap();
    fs::write(&s, b).unwrap();
    assert!(safe::apply(&r, hash(&p), Stop::None).is_err());
    assert!(!target(&p, 0).exists());
}
#[test]
fn path_escape_ads_devices_and_case_conflicts_are_rejected() {
    for suffix in [
        "..\\escape.wav",
        "NUL.wav",
        "COM1.wav",
        "COM¹.wav",
        "x.wav:stream",
        "ends.",
        "ends ",
    ] {
        let r = demo();
        let mut v = plan(&r);
        v["actions"][2]["target"] = json!(format!("{}\\{}", r.join("output").display(), suffix));
        save(&r, &v);
        assert!(
            safe::prepare(&r, &r.join("file-organize-plan.json")).is_err(),
            "accepted {suffix}"
        );
    }
    let r = demo();
    let mut v = plan(&r);
    v["actions"][2]["target"] = json!(v["actions"][0]["target"].as_str().unwrap().to_uppercase());
    save(&r, &v);
    assert!(safe::prepare(&r, &r.join("file-organize-plan.json")).is_err());
}
#[test]
fn output_tamper_and_replacement_are_not_recovered() {
    for replace in [false, true] {
        let r = demo();
        let p = prepared(&r);
        safe::apply(&r, hash(&p), Stop::None).unwrap();
        let t = target(&p, 0);
        if replace {
            let bytes = fs::read(&t).unwrap();
            fs::rename(&t, r.join("output/retained-copy.wav")).unwrap();
            fs::write(&t, bytes).unwrap();
        } else {
            fs::write(&t, b"tampered").unwrap();
        }
        assert!(safe::apply(&r, hash(&p), Stop::None).is_err());
    }
}
#[test]
fn source_hardlinks_and_marker_forgery_are_rejected() {
    let r = demo();
    let v = plan(&r);
    fs::hard_link(
        v["actions"][0]["source"].as_str().unwrap(),
        r.join("input/alias.wav"),
    )
    .unwrap();
    assert!(safe::prepare(&r, &r.join("file-organize-plan.json")).is_err());
    let r = demo();
    fs::write(r.join("SAMPLE_SANDBOX.txt"), b"wrong").unwrap();
    assert!(safe::prepare(&r, &r.join("file-organize-plan.json")).is_err());
}
#[test]
fn init_and_prepare_are_create_new() {
    let r = demo();
    assert!(safe::init(&r, true).is_err());
    let p = prepared(&r);
    let bytes = fs::read(r.join("control/review.json")).unwrap();
    assert!(safe::prepare(&r, &r.join("file-organize-plan.json")).is_err());
    assert_eq!(fs::read(r.join("control/review.json")).unwrap(), bytes);
    assert!(safe::apply(&r, hash(&p), Stop::None).is_ok());
}

#[test]
fn cooperative_marker_cancellation_during_copy_retains_only_owned_forward_resume() {
    use std::cell::Cell;
    let r = demo();
    let p = prepared(&r);
    let count = Cell::new(0);
    let cancelled = safe::apply_cancellable(&r, hash(&p), Stop::None, || {
        count.set(count.get() + 1);
        Ok(count.get() == 3)
    });
    assert_eq!(cancelled.unwrap_err(), "cancelled_by_marker");
    assert_eq!(safe::status(&r, hash(&p)).unwrap()["verified_copies"], 0);
    assert!(fs::read_dir(r.join("control/staging"))
        .unwrap()
        .next()
        .is_some());
    assert!(safe::apply(&r, hash(&p), Stop::None).is_ok());
    assert_eq!(safe::status(&r, hash(&p)).unwrap()["verified_copies"], 3);
}
#[test]
fn cooperative_cancel_after_one_publish_keeps_verified_owned_action_and_resumes() {
    let r = demo();
    let p = prepared(&r);
    let first = target(&p, 0);
    assert_eq!(
        safe::apply_cancellable(&r, hash(&p), Stop::None, || Ok(first.exists())).unwrap_err(),
        "cancelled_by_marker"
    );
    assert_eq!(safe::status(&r, hash(&p)).unwrap()["verified_copies"], 1);
    let resumed = safe::apply(&r, hash(&p), Stop::None).unwrap();
    assert_eq!(resumed["copied_this_run"], 2);
    assert_eq!(resumed["verified_existing_owned"], 1);
}
