#![cfg(windows)]
//! B4-02 regression on real files.
//!
//! ffprobe's `format.duration` for MP3 is a bitrate estimate unless the first frame
//! carries a Xing/Info/VBRI frame count. Comparing a completed decode against that
//! estimate reported a healthy header-less VBR file as `truncated` (the fixture below
//! reproduces the real numbers: 122.688 s declared against 60.029 s decoded). The
//! fixed engine references a completed frame scan, so the header-less file completes
//! while a real frame-boundary cut of a Xing file is still reported as truncated.
use huaidj_audio_check_native::{Runtime, hash_bytes, make_list_request, run_job};
use huaidj_job_core::{ErrorCode, ItemStatus, JobStatus};
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "support/scan_tools.rs"]
mod scan_tools;

const V1L3: [u32; 16] = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
];
const V2L3: [u32; 16] = [
    0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
];

fn tools() -> Option<PathBuf> {
    scan_tools::or_skip("mp3_duration_reference")
}

fn ffmpeg(tools: &Path, args: &[&std::ffi::OsStr]) {
    let out = Command::new(tools.join("ffmpeg.exe"))
        .args(args)
        .output()
        .expect("ffmpeg launch");
    assert!(
        out.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// MPEG1/2 Layer III frame length, or `None` when no header starts here.
fn frame_length(b: &[u8], at: usize) -> Option<usize> {
    if at + 4 > b.len() || b[at] != 0xFF || b[at + 1] & 0xE0 != 0xE0 {
        return None;
    }
    let version = (b[at + 1] >> 3) & 3;
    let layer = (b[at + 1] >> 1) & 3;
    if version == 1 || layer != 1 {
        return None;
    }
    let bitrate = if version == 3 {
        V1L3[((b[at + 2] >> 4) & 0xF) as usize]
    } else {
        V2L3[((b[at + 2] >> 4) & 0xF) as usize]
    };
    let rates = match version {
        3 => [44100u32, 48000, 32000],
        2 => [22050, 24000, 16000],
        _ => [11025, 12000, 8000],
    };
    let rate = rates[((b[at + 2] >> 2) & 3) as usize];
    let padding = u32::from((b[at + 2] >> 1) & 1);
    if bitrate == 0 || rate == 0 {
        return None;
    }
    let samples = if version == 3 { 1152 } else { 576 };
    Some(((samples / 8) * bitrate * 1000 / rate + padding) as usize)
}

fn frame_offsets(b: &[u8]) -> Vec<usize> {
    let mut at = 0;
    if b.len() > 10 && &b[..3] == b"ID3" {
        let size = ((b[6] & 0x7F) as usize) << 21
            | ((b[7] & 0x7F) as usize) << 14
            | ((b[8] & 0x7F) as usize) << 7
            | (b[9] & 0x7F) as usize;
        at = 10 + size;
    }
    let mut offsets = Vec::new();
    while at + 4 <= b.len() {
        match frame_length(b, at) {
            Some(n) if at + n <= b.len() => {
                offsets.push(at);
                at += n;
            }
            _ => break,
        }
    }
    offsets
}

#[test]
fn header_less_vbr_mp3_completes_and_a_real_frame_boundary_cut_stays_truncated() {
    let Some(tools) = tools() else {
        return;
    };
    let root = std::env::temp_dir().join(format!(
        "b4-02-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let wav = root.join("src.wav");
    ffmpeg(
        &tools,
        &[
            "-hide_banner".as_ref(),
            "-v".as_ref(),
            "error".as_ref(),
            "-y".as_ref(),
            "-f".as_ref(),
            "lavfi".as_ref(),
            "-i".as_ref(),
            "sine=frequency=440:sample_rate=44100:duration=2".as_ref(),
            "-f".as_ref(),
            "lavfi".as_ref(),
            "-i".as_ref(),
            "anoisesrc=sample_rate=44100:duration=58:amplitude=0.9:c=pink".as_ref(),
            "-filter_complex".as_ref(),
            "[0:a]volume=0.0[s];[1:a]volume=0.9[n];[s][n]concat=n=2:v=0:a=1[out]".as_ref(),
            "-map".as_ref(),
            "[out]".as_ref(),
            "-ac".as_ref(),
            "2".as_ref(),
            "-c:a".as_ref(),
            "pcm_s16le".as_ref(),
            wav.as_os_str(),
        ],
    );
    // Quiet 2 s head at 32 kbps + loud VBR body: the bitrate estimate uses the first
    // frame's bitrate and lands at roughly twice the decoded duration.
    let no_header = root.join("vbr-noxing.mp3");
    let with_header = root.join("vbr-xing.mp3");
    for (target, xing) in [(&no_header, "0"), (&with_header, "1")] {
        ffmpeg(
            &tools,
            &[
                "-hide_banner".as_ref(),
                "-v".as_ref(),
                "error".as_ref(),
                "-y".as_ref(),
                "-i".as_ref(),
                wav.as_os_str(),
                "-c:a".as_ref(),
                "libmp3lame".as_ref(),
                "-q:a".as_ref(),
                "5".as_ref(),
                "-write_xing".as_ref(),
                xing.as_ref(),
                target.as_os_str(),
            ],
        );
    }
    // Real truncation at a frame boundary: keep the first 40% of the frames, so
    // every remaining frame is intact and only the declared timeline is longer.
    let full = std::fs::read(&with_header).unwrap();
    let offsets = frame_offsets(&full);
    assert!(offsets.len() > 100, "fixture has {} frames", offsets.len());
    let cut = offsets[offsets.len() * 4 / 10];
    let cut_file = root.join("vbr-xing-cut.mp3");
    std::fs::write(&cut_file, &full[..cut]).unwrap();
    assert_eq!(&std::fs::read(&cut_file).unwrap()[..], &full[..cut]);

    let exe = PathBuf::from(env!("CARGO_BIN_EXE_HuaiDJAudioCheck"));
    let blob = std::fs::read(&exe).unwrap();
    let manifest = root.join("manifest.json");
    std::fs::write(
        &manifest,
        serde_json::to_vec(&serde_json::json!({
            "schema": "urn:mixtape:audio-check:package:1",
            "version": env!("CARGO_PKG_VERSION"),
            "exe_sha256": hash_bytes(&blob),
            "exe_size_bytes": blob.len(),
        }))
        .unwrap(),
    )
    .unwrap();
    let runtime = Runtime::load(&exe, &manifest, &tools).unwrap();
    let out = root.join("scan");
    let files = serde_json::to_vec(&vec![
        no_header.clone(),
        with_header.clone(),
        cut_file.clone(),
    ])
    .unwrap();
    let request =
        serde_json::from_slice::<huaidj_job_core::JobRequestV1>(&make_list_request(
            &files, &out, &runtime, 900,
        )
        .unwrap())
        .unwrap();
    let result = run_job(&serde_json::to_vec(&request).unwrap(), &runtime, || false).unwrap();
    assert_eq!(result.status, JobStatus::Partial, "{result:?}");
    assert_eq!(
        result.items[0].status,
        ItemStatus::Success,
        "a healthy header-less VBR MP3 must not be reported as truncated: {:?}",
        result.items[0].error
    );
    assert_eq!(result.items[1].status, ItemStatus::Success);
    assert_eq!(
        result.items[2].error.as_ref().map(|e| e.code),
        Some(ErrorCode::IntegrityFailure),
        "a real frame-boundary cut must stay visible"
    );
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("report.json")).unwrap()).unwrap();
    let healthy = &report["items"][0];
    assert_eq!(healthy["decode_integrity"], "completed");
    assert_eq!(healthy["mp3_frame_integrity"], "completed");
    assert_eq!(
        healthy["decode_duration_reference"]["basis"],
        "mp3_complete_frame_clock"
    );
    assert_eq!(
        healthy["decode_duration_reference"]["probe_duration_role"],
        "bitrate_estimate_reference_only"
    );
    assert_eq!(
        healthy["decode_duration_reference"]["truncation_check"],
        "complete_frame_clock_vs_decode"
    );
    assert_eq!(healthy["decode_duration_reference"]["verdict"], "completed");
    let probe = healthy["decode_duration_reference"]["probe_duration_seconds"]
        .as_f64()
        .unwrap();
    let decoded = healthy["decoded_seconds"].as_f64().unwrap();
    let clock = healthy["mp3_frames"]["estimated_duration_seconds"]
        .as_f64()
        .unwrap();
    assert!(
        probe > decoded * 1.5,
        "the fixture must keep reproducing the estimate gap: probe {probe} vs decoded {decoded}"
    );
    assert!(
        clock > decoded * 0.99 && clock < decoded * 1.02,
        "the frame clock must agree with the decode: clock {clock} vs decoded {decoded}"
    );
    assert_eq!(healthy["mp3_frames"]["vbr_header_kind"], serde_json::Value::Null);
    let cut_item = &report["items"][2];
    assert_eq!(cut_item["decode_integrity"], "truncated");
    assert_eq!(cut_item["mp3_frame_integrity"], "completed");
    assert_eq!(
        cut_item["decode_duration_reference"]["basis"],
        "mp3_xing_info_vbri_frame_count_timeline"
    );
    assert_eq!(cut_item["decode_duration_reference"]["verdict"], "truncated");
    assert!(
        cut_item["decoded_seconds"].as_f64().unwrap() < decoded * 0.6,
        "the cut fixture must decode shorter than the whole file"
    );
    let _ = std::fs::remove_dir_all(&root);
}
