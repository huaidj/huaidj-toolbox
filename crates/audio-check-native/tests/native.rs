use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[path = "support/scan_tools.rs"]
mod scan_tools;

fn fixture() -> (PathBuf, PathBuf) {
    let p = std::env::current_dir()
        .unwrap()
        .join("evidence")
        .join(format!(
            "native-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    std::fs::create_dir(&p).unwrap();
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"));
    let b = std::fs::read(&exe).unwrap();
    let manifest = serde_json::json!({"schema":"urn:mixtape:audio-check:package:1","version":env!("CARGO_PKG_VERSION"),"exe_sha256":format!("{:x}",Sha256::digest(&b)),"exe_size_bytes":b.len()});
    let m = p.join("package.json");
    std::fs::write(&m, serde_json::to_vec(&manifest).unwrap()).unwrap();
    (p, m)
}
fn invoke(args: &[String], m: &std::path::Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"))
        .args(args)
        .arg("--manifest")
        .arg(m)
        .output()
        .unwrap()
}
#[test]
fn same_audio_entry_reports_actual_float_overload_and_flac_pcm() {
    let Some(tools) = scan_tools::or_skip(
        "native::same_audio_entry_reports_actual_float_overload_and_flac_pcm",
    ) else {
        return;
    };
    let tools = tools.to_string_lossy().into_owned();
    let (p, m) = fixture();
    let source = p.join("owned-overload.wav");
    let values = [1.25_f64, -0.5, 0.000001, 0.0];
    let data: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&3_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&44100_u32.to_le_bytes());
    wav.extend_from_slice(&(44100_u32 * 8).to_le_bytes());
    wav.extend_from_slice(&8_u16.to_le_bytes());
    wav.extend_from_slice(&64_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    std::fs::write(&source, &wav).unwrap();
    let control = std::env::current_dir()
        .unwrap()
        .join("evidence/characterization/fixtures/tone.flac");
    let list = p.join("pcm-files.json");
    std::fs::write(
        &list,
        serde_json::to_vec(&vec![source.clone(), control]).unwrap(),
    )
    .unwrap();
    let out = p.join("pcm-run");
    let r = invoke(
        &[
            "--scan-list".into(),
            list.to_string_lossy().into_owned(),
            out.to_string_lossy().into_owned(),
            "--tools-dir".into(),
            tools.clone(),
        ],
        &m,
    );
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("report.json")).unwrap()).unwrap();
    assert_eq!(
        r.status.code(),
        Some(0),
        "actual tiny float source must decode: {report}"
    );
    assert_eq!(
        report["items"][0]["pcm_integrity"], "completed",
        "PCM facts missing from same entry: {report}"
    );
    let stats = &report["items"][0]["pcm_facts"];
    assert_eq!(stats["samples"], 4);
    assert_eq!(stats["clipped_samples"], 1);
    assert_eq!(stats["sample_peak_linear"], 1.25);
    assert_eq!(report["items"][1]["pcm_facts"]["samples"], 132300);
    assert_eq!(report["items"][1]["flac_frame_crc"], "passed");
    assert_eq!(report["items"][0]["source_authenticity"], "unknown");
    assert!(
        std::fs::read_to_string(out.join("report.html"))
            .unwrap()
            .contains("PCM 样本峰值")
    );
    assert_eq!(std::fs::read(source).unwrap(), wav);
}
#[test]
fn same_audio_entry_rejects_cut_and_renamed_cut_mp3_with_separate_facts() {
    let Some(tools) = scan_tools::or_skip(
        "native::same_audio_entry_rejects_cut_and_renamed_cut_mp3_with_separate_facts",
    ) else {
        return;
    };
    let tools = tools.to_string_lossy().into_owned();
    let (p, m) = fixture();
    let root = std::env::current_dir().unwrap();
    let clean = root.join("evidence/characterization/fixtures/tone.mp3");
    let cut = root.join("evidence/extra-characterization/cut-mp3.mp3");
    let renamed = p.join("renamed-cut.wav");
    std::fs::copy(&cut, &renamed).unwrap();
    let before = std::fs::read(&cut).unwrap();
    let list = p.join("mp3-files.json");
    std::fs::write(
        &list,
        serde_json::to_vec(&vec![clean, cut.clone(), renamed]).unwrap(),
    )
    .unwrap();
    let out = p.join("mp3-run");
    let r = invoke(
        &[
            "--scan-list".into(),
            list.to_string_lossy().into_owned(),
            out.to_string_lossy().into_owned(),
            "--tools-dir".into(),
            tools.clone(),
        ],
        &m,
    );
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("report.json")).unwrap()).unwrap();
    assert_eq!(
        r.status.code(),
        Some(4),
        "the same AudioCheck entry must reject frame-truncated MP3: {report}"
    );
    assert_eq!(report["items"][0]["status"], "success");
    assert_eq!(report["items"][0]["mp3_frames"]["frame_count"], 117);
    assert_eq!(report["items"][0]["mp3_frame_integrity"], "completed");
    for idx in [1, 2] {
        assert_eq!(report["items"][idx]["status"], "failed");
        assert_eq!(report["items"][idx]["error"]["code"], "integrity_failure");
        assert_eq!(report["items"][idx]["decode_integrity"], "completed");
        assert_eq!(report["items"][idx]["mp3_frame_integrity"], "failed");
        assert_eq!(report["items"][idx]["mp3_frames"]["frame_count"], 116);
        assert_eq!(
            report["items"][idx]["mp3_frames"]["issues"][0]["available_bytes"],
            // The reproducible current fixture removes 7 bytes from a 626-byte
            // last frame: 619 remain. Preserve exact partial-frame assertions.
            619
        );
        assert_eq!(report["items"][idx]["source_authenticity"], "unknown");
    }
    let html = std::fs::read_to_string(out.join("report.html")).unwrap();
    assert!(html.contains("MP3 帧边界") && html.contains("116"));
    assert_eq!(std::fs::read(cut).unwrap(), before);
}
#[test]
fn native_install_check_verifies_exact_tools_without_business() {
    let Some(tools) = scan_tools::or_skip(
        "native::native_install_check_verifies_exact_tools_without_business",
    ) else {
        return;
    };
    let (p, m) = fixture();
    let r = invoke(
        &[
            "--check-install".into(),
            "--tools-dir".into(),
            tools.to_string_lossy().into_owned(),
        ],
        &m,
    );
    assert_eq!(
        r.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&r.stderr)
    );
    let j: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(j["business_job_executed"], false);
    assert_eq!(j["tools_verified"], true);
    assert!(!p.join("report.json").exists());
}
#[test]
fn actual_crc_bad_flac_is_rejected_as_an_item_integrity_failure() {
    let Some(tools) = scan_tools::or_skip(
        "native::actual_crc_bad_flac_is_rejected_as_an_item_integrity_failure",
    ) else {
        return;
    };
    let tools = tools.to_string_lossy().into_owned();
    let (p, m) = fixture();
    let source = std::env::current_dir()
        .unwrap()
        .join("evidence/independent-crc.flac");
    let before = std::fs::read(&source).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(&before)),
        // Reproducible pinned-FFmpeg synthetic fixture: last FLAC CRC byte XOR 1.
        // Original historical fixture is absent from this clean checkout; its
        // failed lookup is retained in this stage's test evidence.
        "da15cf6ba1b646080a18b92adfb650f6b8c425d37c51044077f9195140cca044"
    );
    let list = p.join("crc-files.json");
    std::fs::write(&list, serde_json::to_vec(&vec![&source]).unwrap()).unwrap();
    let out = p.join("crc-run");
    let r = invoke(
        &[
            "--scan-list".into(),
            list.to_string_lossy().into_owned(),
            out.to_string_lossy().into_owned(),
            "--tools-dir".into(),
            tools.clone(),
        ],
        &m,
    );
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("report.json")).unwrap()).unwrap();
    assert_eq!(
        r.status.code(),
        Some(3),
        "CRC-corrupt FLAC must not complete successfully: {report}"
    );
    assert_eq!(report["items"][0]["status"], "failed");
    assert_eq!(report["items"][0]["decode_integrity"], "failed");
    assert_eq!(report["items"][0]["flac_frame_crc"], "failed");
    assert_eq!(report["items"][0]["error"]["code"], "integrity_failure");
    assert_eq!(std::fs::read(source).unwrap(), before);
}
#[test]
fn actual_explicit_list_has_current_reports_and_honest_unknown() {
    let Some(tools) = scan_tools::or_skip(
        "native::actual_explicit_list_has_current_reports_and_honest_unknown",
    ) else {
        return;
    };
    let tools = tools.to_string_lossy().into_owned();
    let (p, m) = fixture();
    let source = std::env::current_dir()
        .unwrap()
        .join("evidence/characterization/fixtures/tone.wav");
    let list = p.join("files.json");
    std::fs::write(&list, serde_json::to_vec(&vec![source]).unwrap()).unwrap();
    let out = p.join("run");
    let r = invoke(
        &[
            "--scan-list".into(),
            list.to_string_lossy().into_owned(),
            out.to_string_lossy().into_owned(),
            "--tools-dir".into(),
            tools.clone(),
        ],
        &m,
    );
    assert_eq!(
        r.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&r.stderr)
    );
    let j: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("report.json")).unwrap()).unwrap();
    assert_eq!(j["items"][0]["source_authenticity"], "unknown");
    assert_eq!(j["items"][0]["decode_integrity"], "completed");
    assert!(out.join("report.html").is_file());
    let result: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("job_result.json")).unwrap()).unwrap();
    assert_eq!(result["status"], "completed");
    assert_eq!(result["artifacts"].as_array().unwrap().len(), 2);
}
#[test]
fn existing_output_and_unpinned_tools_are_rejected() {
    let Some(tools) = scan_tools::or_skip(
        "native::existing_output_and_unpinned_tools_are_rejected",
    ) else {
        return;
    };
    let tools = tools.to_string_lossy().into_owned();
    let (p, m) = fixture();
    let list = p.join("files.json");
    std::fs::write(
        &list,
        serde_json::to_vec(&vec![p.join("absent.wav")]).unwrap(),
    )
    .unwrap();
    let fake = p.join("fake-tools");
    std::fs::create_dir(&fake).unwrap();
    std::fs::write(fake.join("ffmpeg.exe"), b"wrong").unwrap();
    std::fs::write(fake.join("ffprobe.exe"), b"wrong").unwrap();
    let out = p.join("run");
    let r = invoke(
        &[
            "--scan-list".into(),
            list.to_string_lossy().into_owned(),
            out.to_string_lossy().into_owned(),
            "--tools-dir".into(),
            fake.to_string_lossy().into_owned(),
        ],
        &m,
    );
    assert_ne!(r.status.code(), Some(0));
    assert!(!out.exists());
    std::fs::create_dir(&out).unwrap();
    let r = invoke(
        &[
            "--scan-list".into(),
            list.to_string_lossy().into_owned(),
            out.to_string_lossy().into_owned(),
            "--tools-dir".into(),
            tools.clone(),
        ],
        &m,
    );
    assert_ne!(r.status.code(), Some(0));
    assert!(!out.join("report.json").exists());
}
