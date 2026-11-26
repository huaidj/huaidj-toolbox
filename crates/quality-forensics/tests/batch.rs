//! 批处理健壮性回归测试：
//! 1) `isolate()` 把 panic 转成 Err；
//! 2) 起振落在文件最开头的信号（历史 panic 触发条件）不再崩；
//! 3) 坏文件/畸形文件只记为该项 error，其余文件照常完成（单首坏文件不得拖垮整批）。

use huaidj_quality_forensics::analyze::AnalyzeOptions;
use huaidj_quality_forensics::pcm::Tools;
use huaidj_quality_forensics::{analyze_batch, analyze_samples, isolate};
use std::path::PathBuf;

#[test]
fn isolate_turns_panic_into_err() {
    let r = isolate(|| panic!("boom-in-isolate"));
    let msg = r.expect_err("panic must become Err");
    assert!(msg.contains("boom"), "message kept: {msg}");
    assert_eq!(isolate(|| 42).unwrap(), 42);
}

/// 回归：分析器曾经在"瞬态落在文件最前 12 ms"时因 `i-12` 下溢 panic。
#[test]
fn onset_within_first_milliseconds_does_not_panic() {
    let fs = 44_100usize;
    let n = fs / 2; // 0.5 s
    let mut x = vec![0.0f32; n];
    // 5 ms 处的强起振（旧实现的越界条件）
    for i in 0..(fs / 200) {
        let env = (-(i as f32) / 40.0).exp();
        x[fs / 200 + i] += 0.8 * env;
    }
    // 再来一个 40 ms 处的起振，保证"从安静起振"的瞬态计数 ≥ 1
    for i in 0..(fs / 200) {
        let env = (-(i as f32) / 40.0).exp();
        x[fs * 4 / 100 + i] += 0.8 * env;
    }
    let m = analyze_samples(&x, 1, 44_100, Some(16), false, 8, 100_000).expect("must not panic");
    assert!(m.windows_used >= 1);
}

fn write_wav_i16(path: &std::path::Path, frames: usize, channels: u16) {
    let mut data = Vec::with_capacity(frames * channels as usize * 2);
    for i in 0..frames {
        let v = ((i as f32 * 0.02).sin() * 12000.0) as i16;
        for _ in 0..channels {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    let byte_rate = 44_100u32 * channels as u32 * 2;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36u32 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&44_100u32.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(path, out).expect("write wav");
}

#[test]
fn batch_records_bad_files_and_continues() {
    let (Ok(ffmpeg), Ok(ffprobe)) = (
        std::env::var("HUAIDJ_FFMPEG"),
        std::env::var("HUAIDJ_FFPROBE"),
    ) else {
        eprintln!("skip batch_records_bad_files_and_continues: HUAIDJ_FFMPEG/HUAIDJ_FFPROBE 未设置");
        return;
    };
    let dir = std::env::temp_dir().join(format!("qf-batch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");

    let good = dir.join("good.wav");
    write_wav_i16(&good, 44_100, 2);
    let empty = dir.join("empty.wav");
    std::fs::write(&empty, b"").expect("write empty");
    let garbage = dir.join("garbage.wav");
    std::fs::write(&garbage, vec![0x41u8; 4096]).expect("write garbage");
    let tiny = dir.join("tiny.wav");
    std::fs::write(&tiny, b"RIFF\x24\x00").expect("write tiny");
    let missing = dir.join("does-not-exist.wav");

    let paths: Vec<PathBuf> = vec![
        missing.clone(),
        garbage.clone(),
        empty.clone(),
        tiny.clone(),
        good.clone(),
    ];
    let tools = Tools::from_paths(Some(ffmpeg.into()), Some(ffprobe.into())).expect("tools");
    let mut opts = AnalyzeOptions::new(tools);
    opts.compute_sha256 = false;
    let seen_facts = std::sync::Mutex::new(0usize);
    let seen_errors = std::sync::Mutex::new(0usize);
    let outcome = analyze_batch(
        &paths,
        &opts,
        2,
        &|_f| *seen_facts.lock().unwrap() += 1,
        &|_e| *seen_errors.lock().unwrap() += 1,
    )
    .expect("batch must not fail wholesale");

    assert_eq!(
        outcome.facts.len(),
        1,
        "只有 good.wav 应当成功：{:?}",
        outcome.facts.iter().map(|f| &f.path).collect::<Vec<_>>()
    );
    assert!(
        outcome.facts[0].path.ends_with("good.wav"),
        "{}",
        outcome.facts[0].path
    );
    assert_eq!(
        outcome.errors.len(),
        4,
        "四个坏文件都要记为 error：{:?}",
        outcome.errors
    );
    for e in &outcome.errors {
        assert!(!e.error.is_empty(), "每个失败都要带原因");
        assert!(e.path.ends_with(".wav"));
    }
    assert!(*seen_facts.lock().unwrap() == 1);
    assert!(*seen_errors.lock().unwrap() == 4);
    let _ = std::fs::remove_dir_all(&dir);
}
