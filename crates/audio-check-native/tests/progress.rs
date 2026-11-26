use huaidj_audio_check_native::{
    Runtime, hash_bytes, make_list_request, owned_process_alive, run_job_with_progress,
};
use huaidj_job_core::{ErrorCode, ItemStatus, JobStatus};
use std::{
    cell::Cell,
    time::{SystemTime, UNIX_EPOCH},
};

#[path = "support/scan_tools.rs"]
mod scan_tools;

#[test]
fn real_pcm_progress_boundary_cancels_and_retains_completed_decode() {
    let Some(tools) = scan_tools::or_skip(
        "progress::real_pcm_progress_boundary_cancels_and_retains_completed_decode",
    ) else {
        return;
    };
    let root = std::env::current_dir()
        .unwrap()
        .join("evidence")
        .join(format!(
            "progress-api-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    std::fs::create_dir(&root).unwrap();
    // A long owned silent stream ensures the first actual PCM chunk is not EOF.
    let wav = root.join("owned-long.wav");
    let data = 64_u32 * 1024 * 1024;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&44100_u32.to_le_bytes());
    bytes.extend_from_slice(&88200_u32.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    std::fs::write(&wav, bytes).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&wav)
        .unwrap()
        .set_len(u64::from(data) + 44)
        .unwrap();
    let exe = std::path::PathBuf::from(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"));
    let b = std::fs::read(&exe).unwrap();
    let m = root.join("package.json");
    std::fs::write(&m,serde_json::to_vec(&serde_json::json!({"schema":"urn:mixtape:audio-check:package:1","version":env!("CARGO_PKG_VERSION"),"exe_sha256":hash_bytes(&b),"exe_size_bytes":b.len()})).unwrap()).unwrap();
    let runtime = Runtime::load(&exe, &m, &tools).unwrap();
    let out = root.join("run");
    let request = make_list_request(
        &serde_json::to_vec(&vec![&wav]).unwrap(),
        &out,
        &runtime,
        900,
    )
    .unwrap();
    let cancel = Cell::new(false);
    let pid = Cell::new(0);
    let mut stages = Vec::new();
    let result = run_job_with_progress(
        &request,
        &runtime,
        || cancel.get(),
        |event| {
            stages.push(event.stage);
            if event.stage == "pcm_streaming" {
                assert_eq!(event.schema, "urn:mixtape:audio-check:progress:1");
                let child = event.owned_process_id.unwrap();
                assert!(owned_process_alive(child).unwrap());
                pid.set(child);
                cancel.set(true);
            }
        },
    )
    .unwrap();
    assert!(pid.get() != 0);
    assert!(!owned_process_alive(pid.get()).unwrap());
    assert_eq!(result.status, JobStatus::Cancelled);
    assert_eq!(result.items[0].status, ItemStatus::Cancelled);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::Cancelled
    );
    assert!(
        stages
            .iter()
            .position(|s| *s == "decode_completed")
            .unwrap()
            < stages.iter().position(|s| *s == "pcm_streaming").unwrap()
    );
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["items"][0]["decode_integrity"], "completed");
    assert_eq!(report["items"][0]["pcm_integrity"], "cancelled");
    assert!(report["items"][0]["pcm_facts"].is_null());
    assert_eq!(std::fs::metadata(&wav).unwrap().len(), u64::from(data) + 44);
}
