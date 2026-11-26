//! 对比数学单测（纯函数，不需要音频）。

use huaidj_beatgrid::compare::{compare_grids, octave_relation, GridRef};

fn grid(bpm: f64, first_ms: f64) -> GridRef {
    GridRef {
        bpm,
        first_beat_ms: first_ms,
    }
}

#[test]
fn identical_grids_are_consistent() {
    let lib = grid(128.0, 400.0);
    let cmp = compare_grids(&lib, &lib);
    assert_eq!(cmp.octave_relation, "same");
    assert_eq!(cmp.bpm_verdict, "bpm_match");
    assert_eq!(cmp.phase_verdict, "phase_aligned");
    assert_eq!(cmp.verdict, "consistent");
    assert!(cmp.bpm_delta.abs() < 1e-12);
    assert!(cmp.phase_offset_ms.abs() < 1e-9);
}

#[test]
fn small_phase_shift_is_measured_signed() {
    // 自算网格在 128 BPM 上比库内早 7.5 ms ⇒ 偏移 +7.5 ms（正 = 库内首拍晚）。
    let lib = grid(128.0, 407.5);
    let mine = grid(128.0, 400.0);
    let cmp = compare_grids(&lib, &mine);
    assert!((cmp.phase_offset_ms - 7.5).abs() < 1e-6, "offset={}", cmp.phase_offset_ms);
    assert_eq!(cmp.phase_verdict, "phase_aligned");
}

#[test]
fn phase_offset_wraps_into_half_period() {
    // 128 BPM 拍周期 468.75 ms；库内首拍比自算晚 400 ms ⇒ 换算到 -68.75 ms（半拍外取反号）。
    let lib = grid(128.0, 400.0);
    let mine = grid(128.0, 0.0);
    let cmp = compare_grids(&lib, &mine);
    let period = 60_000.0 / 128.0;
    assert!(
        (cmp.phase_offset_ms - (400.0 - period)).abs() < 1e-6,
        "offset={} 期望 {}",
        cmp.phase_offset_ms,
        400.0 - period
    );
    assert!(cmp.phase_offset_ms.abs() <= period / 2.0 + 1e-9);
}

#[test]
fn double_time_mismatch_is_flagged_as_octave() {
    let lib = grid(128.0, 0.0);
    let mine = grid(64.0, 0.0);
    let cmp = compare_grids(&lib, &mine);
    assert_eq!(cmp.octave_relation, "library_double");
    assert_eq!(cmp.bpm_verdict, "bpm_octave_relation");
    assert_eq!(cmp.verdict, "octave_review");
}

#[test]
fn three_two_relation_is_recognized() {
    assert_eq!(octave_relation(174.0, 116.0), "library_three_halves");
    assert_eq!(octave_relation(116.0, 174.0), "library_two_thirds");
    assert_eq!(octave_relation(120.0, 120.0), "same");
    assert_eq!(octave_relation(120.0, 128.0), "irrational");
}

#[test]
fn small_bpm_difference_is_close_not_divergent() {
    let lib = grid(128.0, 0.0);
    let mine = grid(128.4, 0.0); // 0.3125% 相对误差
    let cmp = compare_grids(&lib, &mine);
    assert_eq!(cmp.bpm_verdict, "bpm_close");
    assert_eq!(cmp.verdict, "review");
    assert!((cmp.bpm_rel_error_pct - 0.3125).abs() < 1e-9);
}

#[test]
fn large_offset_is_flagged() {
    let lib = grid(128.0, 200.0); // 半拍附近
    let mine = grid(128.0, 0.0);
    let cmp = compare_grids(&lib, &mine);
    // 200 ms 相对 468.75 的半拍（234.375）以内 → 保留 +200 ms，超过 40 ms 阈值。
    assert_eq!(cmp.phase_verdict, "phase_offset");
    assert_eq!(cmp.verdict, "review");
}
