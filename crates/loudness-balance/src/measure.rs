//! Loudness measurement with two independent engines.
//!
//! * [`Engine::Loudnorm`] — `ffmpeg -af loudnorm=I=-18:TP=-1.5:LRA=50:print_format=json`,
//!   reading `input_i` / `input_tp` / `input_lra`. This is the exact command the
//!   legacy Python balancer used (`core.py:65-80`), so historical numbers line up.
//! * [`Engine::Ebur128`] — `ffmpeg -af ebur128=peak=true`, reading the
//!   `Summary:` block (`I:` LUFS, `LRA:` LU, `Peak:` dBFS). A genuinely different
//!   implementation (libebur128 semantics) used for the independent `verify` pass.
//!
//! INTENDED ENGINE 2 IS NOT YET AVAILABLE: the plan was the Rust `ebur128`
//! crate, but it is not in the offline vendor directory yet (subagent D9 is
//! still adding it — `vendor/ebur128*` is absent, and `crates/loudness` cannot
//! build offline because of it). Running `cargo vendor` here would collide with
//! D9, so the fallback named in the task is used: FFmpeg's own `ebur128`
//! filter. It is still an independent measurement path from `loudnorm`, but it
//! shares the FFmpeg binary — noted as a residual risk in the D11 report.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Loudnorm,
    Ebur128,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Engine::Loudnorm => "ffmpeg-loudnorm",
            Engine::Ebur128 => "ffmpeg-ebur128",
        }
    }
    pub fn filter(self) -> &'static str {
        match self {
            Engine::Loudnorm => "loudnorm=I=-18:TP=-1.5:LRA=50:print_format=json",
            Engine::Ebur128 => "ebur128=peak=true",
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Measurement {
    pub lufs: f64,
    pub true_peak_dbtp: f64,
    pub lra_lu: f64,
    pub engine: String,
}

/// A `PathBuf` for our own processes, never for shelling out through a shell.
pub fn ffmpeg_from_dir(dir: &Path) -> PathBuf {
    dir.join("ffmpeg.exe")
}

/// Resolve FFmpeg: explicit `--ffmpeg` path, then `--tools-dir`/`MIXTAPE_TOOLS_DIR`,
/// then `PATH`. The legacy code bundled FFmpeg next to the executable; this CLI
/// makes the choice explicit and records it in every receipt.
pub fn resolve_ffmpeg(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
        return Err(format!(
            "the ffmpeg executable {} does not exist",
            p.display()
        ));
    }
    if let Ok(dir) = std::env::var("MIXTAPE_TOOLS_DIR") {
        let candidate = ffmpeg_from_dir(Path::new(&dir));
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for name in ["ffmpeg.exe", "ffmpeg"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }
    Err("FFmpeg was not found: pass --ffmpeg ABS_PATH or --tools-dir DIR (or set MIXTAPE_TOOLS_DIR)".into())
}

pub fn ffmpeg_version(ffmpeg: &Path) -> String {
    let mut cmd = Command::new(ffmpeg);
    cmd.arg("-version");
    trim_window(&mut cmd);
    match run_capture(cmd, 30) {
        Ok((stdout, _)) => stdout
            .lines()
            .next()
            .unwrap_or("ffmpeg (unknown version)")
            .trim()
            .to_string(),
        Err(e) => format!("ffmpeg version unavailable: {e}"),
    }
}

/// Keep a console window from flashing up on Windows when a GUI parent is used.
fn trim_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Run a command, draining both pipes on their own threads (ebur128 prints a
/// line per 100 ms, so a full stderr pipe would otherwise deadlock) and killing
/// it after `timeout_secs` (the legacy code used 300 s for measurement).
pub fn run_capture(mut cmd: Command, timeout_secs: u64) -> Result<(String, String), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {:?}: {e}", cmd.get_program()))?;
    let mut stdout = child.stdout.take().ok_or("child stdout unavailable")?;
    let mut stderr = child.stderr.take().ok_or("child stderr unavailable")?;
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    });
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if started.elapsed() > Duration::from_secs(timeout_secs) {
                    let _ = child.kill();
                    timed_out = true;
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("cannot wait for the child process: {e}")),
        }
    };
    let out = String::from_utf8_lossy(&out_handle.join().unwrap_or_default()).to_string();
    let err = String::from_utf8_lossy(&err_handle.join().unwrap_or_default()).to_string();
    if timed_out {
        return Err(format!(
            "the measurement subprocess exceeded {timeout_secs} s and was stopped"
        ));
    }
    match status {
        Some(s) if s.success() => Ok((out, err)),
        Some(s) => Err(format!("subprocess exited with {s}: {}", tail(&err, 400))),
        None => Err("the subprocess did not report a status".into()),
    }
}

fn tail(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= limit {
        return trimmed.to_string();
    }
    let skip = trimmed.chars().count() - limit;
    trimmed.chars().skip(skip).collect()
}

/// Measure one audio file with the requested engine.
///
/// Fails loudly on silence/NaN exactly like the legacy implementation
/// ("Silent or invalid loudness measurements require manual review").
pub fn measure(
    ffmpeg: &Path,
    path: &Path,
    engine: Engine,
    timeout_secs: u64,
) -> Result<Measurement, String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-threads",
        "1",
        "-filter_threads",
        "1",
        "-i",
    ])
    .arg(path)
    .args([
        "-map",
        "0:a:0",
        "-vn",
        "-af",
        engine.filter(),
        "-f",
        "null",
        "-",
    ]);
    trim_window(&mut cmd);
    let (_, stderr) = run_capture(cmd, timeout_secs)
        .map_err(|e| format!("FFmpeg could not measure {}: {e}", path.display()))?;
    let parsed = match engine {
        Engine::Loudnorm => parse_loudnorm(&stderr),
        Engine::Ebur128 => parse_ebur128(&stderr),
    }
    .map_err(|e| format!("FFmpeg could not measure {}: {e}", path.display()))?;
    for (label, value) in [
        ("lufs", parsed.lufs),
        ("true_peak_dbtp", parsed.true_peak_dbtp),
        ("lra_lu", parsed.lra_lu),
    ] {
        if !value.is_finite() {
            return Err(format!(
                "{} is silent or produced an invalid {label} measurement ({value}); manual review required",
                path.display()
            ));
        }
    }
    Ok(Measurement {
        lufs: parsed.lufs,
        true_peak_dbtp: parsed.true_peak_dbtp,
        lra_lu: parsed.lra_lu,
        engine: engine.name().to_string(),
    })
}

struct Parsed {
    lufs: f64,
    true_peak_dbtp: f64,
    lra_lu: f64,
}

fn number(raw: &str) -> Result<f64, String> {
    let cleaned = raw.trim();
    if cleaned.eq_ignore_ascii_case("-inf") || cleaned.eq_ignore_ascii_case("inf") {
        return Err("loudness is -inf (silent material)".into());
    }
    cleaned
        .parse::<f64>()
        .map_err(|_| format!("unexpected number {cleaned:?} in the FFmpeg output"))
}

fn parse_loudnorm(stderr: &str) -> Result<Parsed, String> {
    let start = stderr
        .rfind('{')
        .ok_or("no JSON block in the FFmpeg output")?;
    let end = stderr
        .rfind('}')
        .ok_or("no JSON block in the FFmpeg output")?;
    if end <= start {
        return Err("the FFmpeg JSON block is malformed".into());
    }
    let value: serde_json::Value = serde_json::from_str(&stderr[start..=end])
        .map_err(|e| format!("the FFmpeg JSON block is not valid JSON: {e}"))?;
    let field = |name: &str| -> Result<f64, String> {
        let raw = value
            .get(name)
            .ok_or_else(|| format!("the FFmpeg JSON block has no {name}"))?;
        let text = raw
            .as_str()
            .map(|s| s.to_string())
            .unwrap_or_else(|| raw.to_string());
        number(&text)
    };
    Ok(Parsed {
        lufs: field("input_i")?,
        true_peak_dbtp: field("input_tp")?,
        lra_lu: field("input_lra")?,
    })
}

/// Parse the `Summary:` block of FFmpeg's `ebur128` filter.
///
/// Only text after the last `Summary:` is inspected, so the per-100 ms status
/// lines (which also contain `I:` and `LRA:`) cannot be mistaken for the result.
fn parse_ebur128(stderr: &str) -> Result<Parsed, String> {
    let at = stderr
        .rfind("Summary:")
        .ok_or("no ebur128 Summary block in the FFmpeg output")?;
    let body = &stderr[at..];
    let mut lufs = None;
    let mut lra = None;
    let mut peak = None;
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("I:") {
            if rest.contains("LUFS") {
                lufs = Some(number(
                    rest.trim_start_matches(':')
                        .trim()
                        .split_whitespace()
                        .next()
                        .unwrap_or(""),
                )?);
            }
        } else if let Some(rest) = trimmed.strip_prefix("LRA:") {
            if rest.contains("LU") {
                lra = Some(number(rest.trim().split_whitespace().next().unwrap_or(""))?);
            }
        } else if let Some(rest) = trimmed.strip_prefix("Peak:") {
            peak = Some(number(rest.trim().split_whitespace().next().unwrap_or(""))?);
        }
    }
    Ok(Parsed {
        lufs: lufs.ok_or("the ebur128 Summary has no integrated loudness")?,
        true_peak_dbtp: peak.ok_or("the ebur128 Summary has no true peak")?,
        lra_lu: lra.ok_or("the ebur128 Summary has no loudness range")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_loudnorm_json() {
        let stderr = "junk\n{\n\t\"input_i\" : \"-8.17\",\n\t\"input_tp\" : \"0.49\",\n\t\"input_lra\" : \"5.50\",\n\t\"output_i\" : \"-17.18\"\n}\n";
        let p = parse_loudnorm(stderr).unwrap();
        assert!((p.lufs + 8.17).abs() < 1e-9, "{}", p.lufs);
        assert!((p.true_peak_dbtp - 0.49).abs() < 1e-9);
        assert!((p.lra_lu - 5.5).abs() < 1e-9);
    }

    #[test]
    fn parses_ebur128_summary_and_ignores_status_lines() {
        let stderr = concat!(
            "[Parsed_ebur128_0 @ 0x1] t: 1.1 TARGET:-23 LUFS    M: -54.7 S: -13.3     I:  -8.1 LUFS       LRA:   5.3 LU  FTPK: -55.6 dBFS  TPK:   0.5   0.2 dBFS\r\n",
            "[Parsed_ebur128_0 @ 0x1] Summary:\r\n\r\n",
            "  Integrated loudness:\r\n    I:          -8.1 LUFS\r\n    Threshold: -18.2 LUFS\r\n\r\n",
            "  Loudness range:\r\n    LRA:         5.3 LU\r\n    Threshold: -28.2 LUFS\r\n\r\n",
            "  True peak:\r\n    Peak:        0.5 dBFS\r\n"
        );
        let p = parse_ebur128(stderr).unwrap();
        assert!((p.lufs + 8.1).abs() < 1e-9, "{}", p.lufs);
        assert!((p.true_peak_dbtp - 0.5).abs() < 1e-9);
        assert!((p.lra_lu - 5.3).abs() < 1e-9);
    }

    #[test]
    fn silent_material_is_rejected() {
        assert!(number("-inf").is_err());
        assert!(parse_loudnorm("nope").is_err());
    }
}
