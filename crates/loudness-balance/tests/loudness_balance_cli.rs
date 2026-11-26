//! Integration tests for the loudness balancer.
//!
//! These run the real library against real FFmpeg on synthetic 44.1 kHz stereo
//! PCM WAV fixtures: measurement, the batch-stop rules, constant-gain rendering,
//! the independent `verify` pass and the boundary/exit-code gates.
//!
//! The tests are skipped (with a message) only when no FFmpeg can be located,
//! because the balancer cannot measure without it.

use huaidj_loudness_balance::{
    analyze_folder, measure, render_batch, verify_run, RenderOutcome, RenderRequest, VerifyRequest,
    DEFAULT_CEILING_DBTP, DEFAULT_TARGET_LUFS,
};
use std::f64::consts::PI;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const RATE: u32 = 44_100;

fn ffmpeg() -> Option<PathBuf> {
    measure::resolve_ffmpeg(None).ok()
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lb-it-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Write a stereo 16-bit PCM WAV. `impulse_period` injects single-sample
/// full-scale impulses, which raise the true peak without adding loudness.
fn write_fixture(path: &Path, amplitude: f64, seconds: f64, impulse_period: Option<f64>) {
    let frames = (RATE as f64 * seconds) as usize;
    let step = impulse_period.map(|p| (RATE as f64 * p) as usize);
    let mut samples: Vec<i16> = Vec::with_capacity(frames * 2);
    for index in 0..frames {
        let mut value = amplitude * (2.0 * PI * 1000.0 * index as f64 / RATE as f64).sin();
        if let Some(step) = step {
            if step > 0 && index % step == 0 {
                value = 1.0;
            }
        }
        let pcm = (value.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        samples.push(pcm);
        samples.push(pcm);
    }
    let data_bytes = (samples.len() * 2) as u32;
    let mut out = fs::File::create(path).unwrap();
    out.write_all(b"RIFF").unwrap();
    out.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    out.write_all(b"WAVEfmt ").unwrap();
    out.write_all(&16u32.to_le_bytes()).unwrap();
    out.write_all(&1u16.to_le_bytes()).unwrap();
    out.write_all(&2u16.to_le_bytes()).unwrap();
    out.write_all(&RATE.to_le_bytes()).unwrap();
    out.write_all(&(RATE * 4).to_le_bytes()).unwrap();
    out.write_all(&4u16.to_le_bytes()).unwrap();
    out.write_all(&16u16.to_le_bytes()).unwrap();
    out.write_all(b"data").unwrap();
    out.write_all(&data_bytes.to_le_bytes()).unwrap();
    for sample in &samples {
        out.write_all(&sample.to_le_bytes()).unwrap();
    }
    out.flush().unwrap();
}

fn sha(path: &Path) -> String {
    huaidj_loudness_balance::sha256_file(path).unwrap()
}

#[test]
fn gain_and_prediction_follow_the_legacy_formula() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("skipping: no FFmpeg available");
        return;
    };
    let dir = scratch("formula");
    write_fixture(&dir.join("bed.wav"), 0.3, 1.0, None);
    let plan = analyze_folder(
        &dir,
        DEFAULT_TARGET_LUFS,
        DEFAULT_CEILING_DBTP,
        &ffmpeg,
        false,
    )
    .unwrap();
    assert_eq!(plan.count, 1);
    assert_eq!(plan.eligible, 1);
    assert!(plan.blocked.is_empty());
    assert!(!plan.audio_written && !plan.database_written);
    let row = &plan.rows[0];
    let lufs = row.lufs.unwrap();
    let tp = row.true_peak_dbtp.unwrap();
    let gain = row.gain_db.unwrap();
    assert!(
        (gain - (-16.0 - lufs)).abs() <= 5e-4,
        "gain {gain} must equal round(target - lufs, 3) for lufs {lufs}"
    );
    assert!(
        (row.predicted_true_peak_dbtp.unwrap() - (tp + gain)).abs() <= 5e-4,
        "predicted peak must be true_peak + gain"
    );
    assert_eq!(plan.engine, "ffmpeg-loudnorm");
    // Pure 1 kHz bed: peak-to-loudness is small, so the suggested target is the
    // quietest of the two legacy terms and must never exceed the target's track LUFS.
    let suggested = plan.suggested_max_common_target_lufs.unwrap();
    assert!(
        suggested <= lufs + 1e-6,
        "suggestion {suggested} above lufs {lufs}"
    );
}

#[test]
fn batch_stops_when_the_constant_gain_would_cross_the_ceiling() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("skipping: no FFmpeg available");
        return;
    };
    let dir = scratch("peakstop");
    let source_dir = dir.join("source");
    fs::create_dir_all(&source_dir).unwrap();
    // A loud bed plus full-scale impulses: peak-to-loudness ~= 16 dB, so even a
    // zero/negative gain would land above the ceiling.
    write_fixture(&source_dir.join("hot.wav"), 0.19, 2.0, Some(0.1));
    write_fixture(&source_dir.join("normal.wav"), 0.3, 2.0, None);

    // First pass only to learn the measured loudness, then aim exactly at it so
    // the move is pure attenuation and the peak rule (not the boost rule) fires.
    let probe = analyze_folder(
        &source_dir,
        DEFAULT_TARGET_LUFS,
        DEFAULT_CEILING_DBTP,
        &ffmpeg,
        false,
    )
    .unwrap();
    let hot = probe
        .rows
        .iter()
        .find(|r| r.relative_path == "hot.wav")
        .unwrap();
    let measured = hot.lufs.expect("the hot bed must be measurable");
    let target = measured.min(-10.0); // never above -10 LUFS, always attenuation

    let plan = analyze_folder(&source_dir, target, DEFAULT_CEILING_DBTP, &ffmpeg, false).unwrap();
    assert_eq!(plan.blocked.len(), 1, "exactly one track must be blocked");
    let blocked = &plan.blocked[0];
    assert_eq!(blocked.relative_path, "hot.wav");
    assert_eq!(
        blocked.reason.as_deref(),
        Some("peak headroom insufficient for this target and ceiling")
    );
    // The blocked row still reports its numbers (legacy behaviour).
    let gain = blocked.gain_db.unwrap();
    assert!(
        gain <= 0.001,
        "the blocked move must be attenuation, got {gain}"
    );
    assert!(
        blocked.predicted_true_peak_dbtp.unwrap() > plan.ceiling_dbtp - 0.1,
        "the blocked row must break the 0.1 dB peak margin"
    );
    // Reachable target: min(lufs, lufs + ceiling - tp - 0.1) over every track.
    let expected = plan
        .rows
        .iter()
        .map(|r| {
            let lufs = r.lufs.unwrap();
            let tp = r.true_peak_dbtp.unwrap();
            lufs.min(lufs + plan.ceiling_dbtp - tp - 0.1)
        })
        .fold(f64::INFINITY, f64::min);
    let suggested = plan.suggested_max_common_target_lufs.unwrap();
    assert!(
        (suggested - expected).abs() <= 0.005,
        "suggested {suggested} must match the legacy formula {expected}"
    );
    assert!(
        suggested < target,
        "the suggestion must be quieter than the blocked target"
    );
    // And the suggestion is genuinely reachable: the batch stops blocking there
    // (one rounding step of slack absorbs the 2-decimal rounding of the value).
    let retry = analyze_folder(
        &source_dir,
        suggested - 0.05,
        DEFAULT_CEILING_DBTP,
        &ffmpeg,
        false,
    )
    .unwrap();
    assert_eq!(
        retry.blocked.len(),
        0,
        "the suggested target still blocks: {retry:?}"
    );

    // Rendering the blocked batch must refuse and write nothing at all.
    let backup = dir.join("backup");
    let output = dir.join("output");
    let outcome = render_batch(RenderRequest {
        source: source_dir.clone(),
        backup: backup.clone(),
        output: output.clone(),
        target,
        ceiling: DEFAULT_CEILING_DBTP,
        ffmpeg: ffmpeg.clone(),
        plan: None,
        run_name: Some("should-not-exist".into()),
        progress: false,
    })
    .unwrap();
    assert!(
        matches!(outcome, RenderOutcome::Blocked(_)),
        "the batch must be refused"
    );
    assert!(!backup.join("should-not-exist").exists());
    assert!(!output.join("should-not-exist").exists());
}

#[test]
fn render_then_verify_writes_a_new_copy_and_leaves_the_source_alone() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("skipping: no FFmpeg available");
        return;
    };
    let dir = scratch("roundtrip");
    let source_dir = dir.join("source");
    fs::create_dir_all(&source_dir).unwrap();
    let source = source_dir.join("bed.wav");
    write_fixture(&source, 0.3, 2.0, None);
    let source_sha = sha(&source);

    let probe = analyze_folder(
        &source_dir,
        DEFAULT_TARGET_LUFS,
        DEFAULT_CEILING_DBTP,
        &ffmpeg,
        false,
    )
    .unwrap();
    let measured = probe.rows[0].lufs.unwrap();
    // 3 LU of attenuation keeps a healthy peak margin.
    let target = measured - 3.0;
    let backup = dir.join("backup");
    let output = dir.join("output");

    let outcome = render_batch(RenderRequest {
        source: source_dir.clone(),
        backup: backup.clone(),
        output: output.clone(),
        target,
        ceiling: DEFAULT_CEILING_DBTP,
        ffmpeg: ffmpeg.clone(),
        plan: None,
        run_name: Some("run-1".into()),
        progress: false,
    })
    .unwrap();
    let RenderOutcome::Done(report) = outcome else {
        panic!("render must succeed for an in-spec batch")
    };
    assert_eq!(report.status, "verified");
    assert_eq!(report.rows.len(), 1);
    let receipt = &report.rows[0];
    assert!(receipt.constant_gain.constant_gain_verified);
    assert!(receipt.constant_gain.max_sample_residual <= 1.05 / 8_388_608.0);
    assert!(
        receipt.constant_gain.max_relative_deviation
            <= receipt.constant_gain.relative_deviation_budget,
        "relative deviation {} exceeds the quantisation-derived budget {}",
        receipt.constant_gain.max_relative_deviation,
        receipt.constant_gain.relative_deviation_budget
    );
    assert!(receipt.output_true_peak_dbtp <= DEFAULT_CEILING_DBTP);
    assert!((receipt.output_lufs - target).abs() <= 0.2);
    assert!(Path::new(&receipt.output).exists());
    assert!(Path::new(&report.manifest).exists());
    assert_eq!(receipt.metadata_chunks_carried.len(), 0);
    assert_eq!(
        sha(&source),
        source_sha,
        "the original source must not change"
    );
    // A rendered copy is 24-bit PCM and its bytes differ from the source.
    let copy = fs::read(&receipt.output).unwrap();
    assert_eq!(&copy[20..22], &1u16.to_le_bytes(), "copy is not PCM");
    assert_eq!(&copy[34..36], &24u16.to_le_bytes(), "copy is not 24-bit");

    // The same run directory must never be created twice.
    let again = render_batch(RenderRequest {
        source: source_dir.clone(),
        backup: backup.clone(),
        output: output.clone(),
        target,
        ceiling: DEFAULT_CEILING_DBTP,
        ffmpeg: ffmpeg.clone(),
        plan: None,
        run_name: Some("run-1".into()),
        progress: false,
    });
    assert!(again.is_err(), "an existing run directory must be refused");
    assert!(again.unwrap_err().contains("never overwritten"));

    // Independent verification uses the second engine.
    let (verified, passed) = verify_run(VerifyRequest {
        manifest: PathBuf::from(&report.manifest),
        target: None,
        ceiling: None,
        ffmpeg: ffmpeg.clone(),
        progress: false,
    })
    .unwrap();
    assert!(passed, "verify failed: {:?}", verified.checks_failed);
    assert_eq!(verified.engine_verify, "ffmpeg-ebur128");
    assert_eq!(verified.status, "verified");
    for row in &verified.rows {
        assert!(row.source_sha256_unchanged);
        assert!(row.output_sha256_matches);
        assert!(row.lufs_within_tolerance, "{row:?}");
        assert!(row.true_peak_within_ceiling, "{row:?}");
        assert!(row.engine_agreement_ok, "{row:?}");
        assert!(row.passed, "{row:?}");
        assert!(row.constant_gain.constant_gain_verified);
    }
}

#[test]
fn boundaries_are_refused() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("skipping: no FFmpeg available");
        return;
    };
    let dir = scratch("bounds");
    write_fixture(&dir.join("bed.wav"), 0.3, 0.5, None);

    // ceiing must stay below 0 dBTP
    let err = analyze_folder(&dir, -16.0, 0.0, &ffmpeg, false).unwrap_err();
    assert!(err.contains("below 0 dBTP"), "{err}");
    let err = analyze_folder(&dir, -16.0, 1.5, &ffmpeg, false).unwrap_err();
    assert!(err.contains("below 0 dBTP"), "{err}");
    // a missing source is an error, not a silent empty run
    let err = analyze_folder(&dir.join("nope"), -16.0, -1.5, &ffmpeg, false).unwrap_err();
    assert!(err.contains("does not exist"), "{err}");
    // a folder without WAVs is an error too
    let empty = dir.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let err = analyze_folder(&empty, -16.0, -1.5, &ffmpeg, false).unwrap_err();
    assert!(err.contains("No WAV files"), "{err}");
    // backup/output may not sit inside the source tree
    let err = render_batch(RenderRequest {
        source: dir.clone(),
        backup: dir.join("inside"),
        output: dir.join("inside2"),
        target: -16.0,
        ceiling: -1.5,
        ffmpeg: ffmpeg.clone(),
        plan: None,
        run_name: None,
        progress: false,
    })
    .unwrap_err();
    assert!(err.contains("separate trees"), "{err}");
}
