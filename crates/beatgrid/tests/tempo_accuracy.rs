//! 自算拍格准确度单测：合成节拍信号（已知答案）。
//!
//! 判定口径：BPM 误差 ≤ 0.3 BPM（合成信号是理想常数速度，允许很小的估计偏差）；
//! 首拍相位误差 ≤ 40 ms（相位搜索步长 5 ms + 起音包络帧长 11.6 ms 的量化上限）。

use huaidj_beatgrid::onset::onset_envelope;
use huaidj_beatgrid::synthetic::{synthetic_beat_track, synthetic_click_track};
use huaidj_beatgrid::tempo::{estimate_constant_tempo, TempoOptions};

const SR: u32 = 22_050;

fn estimate(samples: &[f32], sr: u32) -> huaidj_beatgrid::tempo::TempoEstimate {
    let env = onset_envelope(samples, sr);
    estimate_constant_tempo(&env, &TempoOptions::default()).expect("tempo estimate")
}

#[test]
fn click_tracks_match_known_bpm() {
    for bpm in [90.0, 100.0, 120.0, 128.0, 140.0, 174.0] {
        let first_beat = 0.25;
        let samples = synthetic_click_track(SR, bpm, 72.0, first_beat);
        let est = estimate(&samples, SR);
        assert!(
            (est.bpm - bpm).abs() <= 0.3,
            "clicks @{bpm} BPM: 估计值 {:.4}，置信度 {:.3}",
            est.bpm,
            est.confidence
        );
        assert!(
            (est.first_beat_ms - first_beat * 1000.0).abs() <= 40.0,
            "clicks @{bpm} BPM: 首拍 {:.1} ms（期望 {:.0}）",
            est.first_beat_ms,
            first_beat * 1000.0
        );
    }
}

#[test]
fn dance_pattern_with_offbeat_hats_keeps_beat_rate() {
    // 拍点 kick + 反拍 hat + 2/4 clap：最容易把倍速/半速判错的情形。
    for bpm in [124.0, 128.0, 132.0] {
        let samples = synthetic_beat_track(SR, bpm, 72.0, 0.0, true);
        let est = estimate(&samples, SR);
        assert!(
            (est.bpm - bpm).abs() <= 0.3,
            "beats+hats @{bpm} BPM: 估计值 {:.4}（若为 {:.2} 则是倍速误判）",
            est.bpm,
            est.bpm
        );
        let octave_off = (est.bpm - 2.0 * bpm).abs() < 1.0 || (est.bpm - bpm / 2.0).abs() < 1.0;
        assert!(
            !octave_off,
            "beats+hats @{bpm} BPM: 落入倍速关系 {:.4}",
            est.bpm
        );
    }
}

#[test]
fn slow_track_is_not_doubled() {
    // 70 BPM 的稀疏 kick：倍速候选会在空拍处注入能量，均值应下降 → 正确判为 70。
    let samples = synthetic_beat_track(SR, 70.0, 72.0, 0.0, false);
    let est = estimate(&samples, SR);
    assert!(
        (est.bpm - 70.0).abs() <= 0.3,
        "稀疏 70 BPM: 估计值 {:.4}（{:.2} 说明被倍速）",
        est.bpm,
        est.bpm
    );
}

#[test]
fn phase_offset_is_stable_across_repeat_runs() {
    let samples = synthetic_click_track(SR, 120.0, 48.0, 0.3);
    let a = estimate(&samples, SR);
    let b = estimate(&samples, SR);
    assert_eq!(a.bpm, b.bpm, "同输入必须给同结果（确定性）");
    assert_eq!(a.first_beat_ms, b.first_beat_ms);
}

#[test]
fn silence_is_rejected() {
    let silence = vec![0.0f32; SR as usize * 30];
    let env = onset_envelope(&silence, SR);
    let result = estimate_constant_tempo(&env, &TempoOptions::default());
    assert!(result.is_err(), "静音不应给出拍格");
}

#[test]
fn non_rhythmic_noise_is_rejected_or_low_confidence() {
    // 白噪：不应产生高置信度的“拍格”；要么报错，要么置信度很低。
    let mut seed = 12345u64;
    let noise: Vec<f32> = (0..SR as usize * 30)
        .map(|_| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as u32 as f32 / u32::MAX as f32) * 2.0 - 1.0
        })
        .collect();
    let env = onset_envelope(&noise, SR);
    match estimate_constant_tempo(&env, &TempoOptions::default()) {
        Err(_) => {}
        Ok(est) => assert!(
            est.confidence < 0.9,
            "白噪不该有高置信度拍格：confidence={:.3}, bpm={:.2}",
            est.confidence,
            est.bpm
        ),
    }
}
