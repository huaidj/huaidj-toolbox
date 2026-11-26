//! Exit-code contract tests.
//!
//! The legacy CLI promises **0** success / **2** analysis contains blocked tracks
//! / **1** any runtime error. An earlier revision of this port returned 2 for a
//! backup directory nested inside the source tree (the overlap check silently
//! missed directories that did not exist yet), and later returned 1 for the same
//! input once the check was fixed — i.e. the classification depended on an
//! unrelated code path. These tests pin the mapping down through the real CLI
//! entry point and assert that validation failures always win over a blocked
//! batch, so the same input can never change class.

use huaidj_loudness_balance::{analyze_folder, cli, measure};
use std::f64::consts::PI;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const RATE: u32 = 44_100;

fn ffmpeg() -> Option<String> {
    measure::resolve_ffmpeg(None)
        .ok()
        .map(|p| p.display().to_string())
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lb-exit-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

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

fn code(args: &[&str]) -> i32 {
    cli::run(args.iter().map(|a| a.to_string()).collect())
}

/// 0 = success · 2 = the analysis has blocked tracks · 1 = runtime error.
#[test]
fn exit_codes_follow_the_legacy_contract() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("skipping: no FFmpeg available");
        return;
    };
    let ff = ffmpeg.as_str();
    let dir = scratch("codes");

    // An ordinary in-spec batch and a batch that cannot be balanced.
    let good = dir.join("good");
    let hot = dir.join("hot");
    fs::create_dir_all(&good).unwrap();
    fs::create_dir_all(&hot).unwrap();
    write_fixture(&good.join("bed.wav"), 0.3, 1.5, None);
    write_fixture(&hot.join("bed.wav"), 0.3, 1.5, None);
    write_fixture(&hot.join("hot.wav"), 0.19, 1.5, Some(0.1));
    // The hot track carries full-scale impulses, so its peak-to-loudness ratio
    // makes any target near its own loudness unreachable. Probe its measured
    // loudness first, then aim 0.1 LU below it: that keeps the move pure
    // attenuation (gain <= 0.001) and still breaks the 0.1 dB peak margin, so
    // the batch-stop rule fires for the documented reason.
    let probe = analyze_folder(&hot, -16.0, -1.5, Path::new(&ffmpeg), false).unwrap();
    let hot_lufs = probe
        .rows
        .iter()
        .find(|r| r.relative_path == "hot.wav")
        .expect("the hot fixture must be measured")
        .lufs
        .expect("the hot fixture must be measurable");
    let hot_target = format!("{:.2}", hot_lufs - 0.1);
    let target = "-16";

    let good_source = good.display().to_string();
    let hot_source = hot.display().to_string();
    let backup = dir.join("backup");
    let output = dir.join("output");
    let backup_s = backup.display().to_string();
    let output_s = output.display().to_string();
    let inside = hot.join("nested-backup");
    let inside_s = inside.display().to_string();

    // 0 — a clean analysis succeeds, twice in a row.
    for _ in 0..2 {
        assert_eq!(
            code(&[
                "analyze",
                "--source",
                &good_source,
                "--target",
                target,
                "--ceiling",
                "-1.5",
                "--ffmpeg",
                ff,
                "--quiet"
            ]),
            0
        );
    }

    // 2 — blocked tracks are a *successful analysis* with a known outcome.
    for _ in 0..2 {
        assert_eq!(
            code(&[
                "analyze",
                "--source",
                &hot_source,
                "--target",
                &hot_target,
                "--ceiling",
                "-1.5",
                "--ffmpeg",
                ff,
                "--quiet"
            ]),
            2
        );
    }

    // 2 — rendering that batch refuses and writes nothing.
    assert_eq!(
        code(&[
            "render",
            "--source",
            &hot_source,
            "--backup",
            &backup_s,
            "--output",
            &output_s,
            "--target",
            &hot_target,
            "--ceiling",
            "-1.5",
            "--run-name",
            "blocked-refused",
            "--ffmpeg",
            ff,
            "--quiet"
        ]),
        2
    );
    assert!(!backup.join("blocked-refused").exists());
    assert!(!output.join("blocked-refused").exists());

    // 1 — an unacceptable request is a runtime error, and it is decided *before*
    // any measurement: the same batch that would be classified 2 above is 1 here
    // because the backup directory lives inside the source tree.
    for _ in 0..2 {
        assert_eq!(
            code(&[
                "render",
                "--source",
                &hot_source,
                "--backup",
                &inside_s,
                "--output",
                &output_s,
                "--target",
                &hot_target,
                "--ceiling",
                "-1.5",
                "--ffmpeg",
                ff,
                "--quiet"
            ]),
            1
        );
    }
    assert!(
        !inside.exists(),
        "a refused request must not create its directories"
    );

    // 1 — other rejected requests.
    assert_eq!(
        code(&[
            "analyze",
            "--source",
            &good_source,
            "--ceiling",
            "0",
            "--ffmpeg",
            ff,
            "--quiet"
        ]),
        1,
        "a ceiling of 0 dBTP must be refused"
    );
    assert_eq!(
        code(&[
            "analyze",
            "--source",
            &good_source,
            "--ceiling",
            "-1.5",
            "--target",
            "nan",
            "--ffmpeg",
            ff,
            "--quiet"
        ]),
        1,
        "a non-finite target must be refused"
    );
    assert_eq!(
        code(&[
            "analyze",
            "--source",
            &dir.join("missing").display().to_string(),
            "--ffmpeg",
            ff,
            "--quiet"
        ]),
        1,
        "a missing source directory must be refused"
    );
    assert_eq!(
        code(&[
            "analyze",
            "--source",
            &good_source,
            "--ffmpeg",
            ff,
            "--backup",
            "x",
            "--quiet"
        ]),
        1,
        "an option that does not belong to the subcommand must be refused"
    );
    assert_eq!(
        code(&[
            "verify",
            "--run",
            &dir.join("no-such-run").display().to_string(),
            "--ffmpeg",
            ff,
            "--quiet"
        ]),
        1,
        "verifying a run without RUN.json must be refused"
    );

    // The classification must not depend on leftovers: a second identical call
    // after all of the above still returns the same codes.
    assert_eq!(
        code(&[
            "analyze",
            "--source",
            &hot_source,
            "--target",
            &hot_target,
            "--ceiling",
            "-1.5",
            "--ffmpeg",
            ff,
            "--quiet"
        ]),
        2
    );
    assert_eq!(
        code(&[
            "render",
            "--source",
            &hot_source,
            "--backup",
            &inside_s,
            "--output",
            &output_s,
            "--target",
            &hot_target,
            "--ceiling",
            "-1.5",
            "--ffmpeg",
            ff,
            "--quiet"
        ]),
        1
    );

    // 0 — the full render + verify chain on the ordinary batch.
    assert_eq!(
        code(&[
            "render",
            "--source",
            &good_source,
            "--backup",
            &backup_s,
            "--output",
            &output_s,
            "--target",
            target,
            "--ceiling",
            "-1.5",
            "--run-name",
            "run-ok",
            "--ffmpeg",
            ff,
            "--quiet"
        ]),
        0
    );
    let run_dir = output.join("run-ok");
    assert_eq!(
        code(&[
            "verify",
            "--run",
            &run_dir.display().to_string(),
            "--ffmpeg",
            ff,
            "--quiet"
        ]),
        0
    );
    // 1 — re-rendering into the very same run directory is refused, never
    // overwritten.
    assert_eq!(
        code(&[
            "render",
            "--source",
            &good_source,
            "--backup",
            &backup_s,
            "--output",
            &output_s,
            "--target",
            target,
            "--ceiling",
            "-1.5",
            "--run-name",
            "run-ok",
            "--ffmpeg",
            ff,
            "--quiet"
        ]),
        1
    );
}
