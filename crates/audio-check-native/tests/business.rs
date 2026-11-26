use huaidj_audio_check_native::{Runtime, hash_bytes, make_list_request, run_job};
use huaidj_job_core::{ErrorCode, ItemStatus, JobRequestV1, JobStatus};
use std::{
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};

#[path = "support/scan_tools.rs"]
mod scan_tools;

fn root() -> PathBuf {
    let p = std::env::current_dir()
        .unwrap()
        .join("evidence")
        .join(format!(
            "business-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    std::fs::create_dir(&p).unwrap();
    p
}
fn rt(tools: &Path) -> &'static Runtime {
    static R: OnceLock<Runtime> = OnceLock::new();
    R.get_or_init(||{let p=root();let exe=PathBuf::from(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"));let b=std::fs::read(&exe).unwrap();let manifest=serde_json::json!({"schema":"urn:mixtape:audio-check:package:1","version":env!("CARGO_PKG_VERSION"),"exe_sha256":hash_bytes(&b),"exe_size_bytes":b.len()});let m=p.join("manifest.json");std::fs::write(&m,serde_json::to_vec(&manifest).unwrap()).unwrap();Runtime::load(&exe,&m,tools).unwrap()})
}
fn source(name: &str) -> PathBuf {
    std::env::current_dir()
        .unwrap()
        .join("evidence/characterization/fixtures")
        .join(name)
}
fn request(paths: Vec<PathBuf>, out: &Path, tools: &Path) -> JobRequestV1 {
    serde_json::from_slice(
        &make_list_request(&serde_json::to_vec(&paths).unwrap(), out, rt(tools), 900).unwrap(),
    )
    .unwrap()
}
fn raw(r: &JobRequestV1) -> Vec<u8> {
    serde_json::to_vec(r).unwrap()
}
#[test]
fn mixed_real_audio_is_partial_with_full_coverage_and_unknown_provenance() {
    let Some(tools) = scan_tools::or_skip(
        "business::mixed_real_audio_is_partial_with_full_coverage_and_unknown_provenance",
    ) else {
        return;
    };
    let p = root();
    let out = p.join("run");
    let r = request(
        vec![
            source("tone.flac"),
            source("truncated.wav"),
            source("renamed-mp3.wav"),
            source("mp3-in-wave.wav"),
            p.join("missing.wav"),
        ],
        &out,
        &tools,
    );
    let result = run_job(&raw(&r), rt(&tools), || false).unwrap();
    assert_eq!(result.status, JobStatus::Partial);
    assert_eq!(result.items.len(), 5);
    assert_eq!(result.items[0].status, ItemStatus::Success);
    assert_eq!(
        result.items[1].error.as_ref().unwrap().code,
        ErrorCode::IntegrityFailure
    );
    assert_eq!(result.items[2].status, ItemStatus::Success);
    assert_eq!(result.items[3].status, ItemStatus::Success);
    assert_eq!(result.items[4].status, ItemStatus::Failed);
    let j: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("report.json")).unwrap()).unwrap();
    assert_eq!(
        j["items"][2]["container_consistency"][0],
        "extension_mismatch"
    );
    assert_eq!(
        j["items"][3]["container_consistency"][0],
        "lossy_codec_in_lossless_container"
    );
    for i in j["items"].as_array().unwrap() {
        assert_eq!(i["source_authenticity"], "unknown");
    }
    for a in result.artifacts {
        let b = std::fs::read(out.join(a.relative_path)).unwrap();
        assert_eq!(a.sha256, hash_bytes(&b));
        assert_eq!(a.size_bytes, b.len() as u64);
        assert_eq!(a.source_input_ids.len(), 5);
    }
}
#[test]
fn failed_expected_hash_never_becomes_success() {
    let Some(tools) =
        scan_tools::or_skip("business::failed_expected_hash_never_becomes_success")
    else {
        return;
    };
    let p = root();
    let mut r = request(vec![source("tone.wav")], &p.join("run"), &tools);
    r.inputs[0].expected_sha256 = Some("0".repeat(64));
    let result = run_job(&raw(&r), rt(&tools), || false).unwrap();
    assert_eq!(result.status, JobStatus::Failed);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::IntegrityFailure
    );
    assert!(result.items[0].observed_sha256.is_some());
}
#[test]
fn cancel_during_hash_discards_partial_hash_and_covers_all_inputs() {
    let Some(tools) = scan_tools::or_skip(
        "business::cancel_during_hash_discards_partial_hash_and_covers_all_inputs",
    ) else {
        return;
    };
    let p = root();
    let r = request(
        vec![source("tone.wav"), source("tone.mp3")],
        &p.join("run"),
        &tools,
    );
    let mut calls = 0;
    let result = run_job(&raw(&r), rt(&tools), || {
        calls += 1;
        calls >= 4
    })
    .unwrap();
    assert_eq!(result.status, JobStatus::Cancelled);
    assert!(
        result
            .items
            .iter()
            .all(|i| i.status == ItemStatus::Cancelled)
    );
    assert!(result.items[0].observed_sha256.is_none());
    assert!(result.items[1].observed_size_bytes.is_none());
}
#[test]
fn marker_cancel_is_observed_during_hash() {
    let Some(tools) =
        scan_tools::or_skip("business::marker_cancel_is_observed_during_hash")
    else {
        return;
    };
    let p = root();
    let out = p.join("run");
    let r = request(vec![source("tone.wav"), source("tone.flac")], &out, &tools);
    let mut calls = 0;
    let result = run_job(&raw(&r), rt(&tools), || {
        calls += 1;
        if calls == 3 {
            std::fs::write(out.join("STOP"), b"stop").unwrap();
        }
        false
    })
    .unwrap();
    assert_eq!(result.status, JobStatus::Cancelled);
    assert_eq!(result.items[0].status, ItemStatus::Cancelled);
    assert!(result.items[0].observed_sha256.is_none());
}
#[test]
fn held_input_rejects_mutation_and_preserves_actual_bytes() {
    let Some(tools) = scan_tools::or_skip(
        "business::held_input_rejects_mutation_and_preserves_actual_bytes",
    ) else {
        return;
    };
    let p = root();
    let copy = p.join("copied.wav");
    std::fs::copy(source("tone.wav"), &copy).unwrap();
    let before = std::fs::read(&copy).unwrap();
    let mut r = request(vec![copy.clone()], &p.join("run"), &tools);
    r.inputs[0].expected_sha256 = Some(hash_bytes(&before));
    r.inputs[0].expected_size_bytes = Some(before.len() as u64);
    let mut calls = 0;
    let mut rejected = false;
    let result = run_job(&raw(&r), rt(&tools), || {
        calls += 1;
        if calls == 3 {
            rejected = std::fs::OpenOptions::new()
                .write(true)
                .share_mode(7)
                .open(&copy)
                .is_err();
        }
        false
    })
    .unwrap();
    assert!(rejected);
    assert_eq!(result.status, JobStatus::Completed);
    assert_eq!(before, std::fs::read(&copy).unwrap());
}
#[test]
fn stale_identity_unknown_options_nested_sources_and_invalid_timeout_are_preflight() {
    let Some(tools) = scan_tools::or_skip(
        "business::stale_identity_unknown_options_nested_sources_and_invalid_timeout_are_preflight",
    ) else {
        return;
    };
    for kind in 0..5 {
        let p = root();
        let out = p.join("run");
        let mut r = request(vec![source("tone.wav")], &out, &tools);
        match kind {
            0 => r.build.sha256 = "0".repeat(64),
            1 => {
                r.options.insert("unknown".into(), true.into());
            }
            2 => {
                r.options.insert("timeout_seconds".into(), 0.into());
            }
            3 => r.inputs[0].path = out.join("future.wav").to_string_lossy().into_owned(),
            _ => r.cancel_signal = Some(out.join("elsewhere").to_string_lossy().into_owned()),
        };
        assert!(run_job(&raw(&r), rt(&tools), || false).is_err());
        assert!(!out.exists());
    }
}
#[test]
fn html_escapes_ampersand_unicode_and_single_quote() {
    let Some(tools) =
        scan_tools::or_skip("business::html_escapes_ampersand_unicode_and_single_quote")
    else {
        return;
    };
    let p = root();
    let copy = p.join("音频&'test.wav");
    std::fs::copy(source("tone.wav"), &copy).unwrap();
    let out = p.join("run");
    let r = request(vec![copy], &out, &tools);
    assert_eq!(
        run_job(&raw(&r), rt(&tools), || false).unwrap().status,
        JobStatus::Completed
    );
    let html = std::fs::read_to_string(out.join("report.html")).unwrap();
    assert!(html.contains("音频&amp;&#39;test.wav"));
    assert!(html.contains("未知"));
}
#[test]
fn output_and_input_directory_lifetimes_reject_replacement() {
    let Some(tools) = scan_tools::or_skip(
        "business::output_and_input_directory_lifetimes_reject_replacement",
    ) else {
        return;
    };
    let p = root();
    let inputs = p.join("inputs");
    std::fs::create_dir(&inputs).unwrap();
    let copy = inputs.join("tone.wav");
    std::fs::copy(source("tone.wav"), &copy).unwrap();
    let out = p.join("run");
    let r = request(vec![copy], &out, &tools);
    let mut calls = 0;
    let mut output_blocked = false;
    let mut parent_blocked = false;
    let mut input_blocked = false;
    let result = run_job(&raw(&r), rt(&tools), || {
        calls += 1;
        if calls == 3 {
            let moved = p.join("moved-run");
            output_blocked = std::fs::rename(&out, &moved).is_err();
            if !output_blocked {
                std::fs::create_dir(&out).unwrap();
            }
            let moved = inputs.with_file_name("moved-inputs");
            input_blocked = std::fs::rename(&inputs, &moved).is_err();
            if !input_blocked {
                std::fs::create_dir(&inputs).unwrap();
                std::fs::copy(moved.join("tone.wav"), inputs.join("tone.wav")).unwrap();
            }
            parent_blocked = std::fs::rename(
                &p,
                p.with_file_name(format!(
                    "moved-parent-{}",
                    p.file_name().unwrap().to_string_lossy()
                )),
            )
            .is_err();
        }
        false
    });
    assert!(output_blocked, "created output directory was replaceable");
    assert!(parent_blocked, "output ancestor was replaceable");
    assert!(input_blocked, "selected input ancestor was replaceable");
    assert_eq!(result.unwrap().status, JobStatus::Completed);
}
