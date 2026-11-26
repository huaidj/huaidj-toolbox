//! Command-line surface of `HuaiDJLoudnessBalance`.
//!
//! ```text
//! HuaiDJLoudnessBalance analyze --source DIR [--target -16.0] [--ceiling -1.5]
//!                                [--report FILE] [--tools-dir DIR | --ffmpeg EXE] [--quiet]
//! HuaiDJLoudnessBalance render  --source DIR --backup DIR --output DIR
//!                                [--target -16.0] [--ceiling -1.5] [--plan PREVIEW.json]
//!                                [--run-name NAME] [--report FILE] [--tools-dir|--ffmpeg] [--quiet]
//! HuaiDJLoudnessBalance verify  (--run RUN_DIR | --manifest RUN.json)
//!                                [--target F] [--ceiling F] [--report FILE] [--tools-dir|--ffmpeg] [--quiet]
//! ```
//!
//! Exit codes follow the legacy CLI contract: **0** success, **2** the analysis
//! contains blocked tracks, **1** any runtime error. stdout is always a single
//! line of JSON so the suite runner can parse it; progress goes to stderr.

use crate::{
    analyze_folder, measure, render_batch, verify_run, write_json_atomic, RenderOutcome,
    RenderRequest, VerifyRequest, DEFAULT_CEILING_DBTP, DEFAULT_TARGET_LUFS,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
HuaiDJLoudnessBalance - P5 loudness balancer (EBU R128, constant gain, batch stop)

USAGE:
  HuaiDJLoudnessBalance analyze --source DIR [--target -16.0] [--ceiling -1.5] [--report FILE]
  HuaiDJLoudnessBalance render  --source DIR --backup DIR --output DIR
                                 [--target -16.0] [--ceiling -1.5] [--plan PREVIEW.json]
                                 [--run-name NAME] [--report FILE]
  HuaiDJLoudnessBalance verify  (--run RUN_DIR | --manifest RUN.json)
                                 [--target F] [--ceiling F] [--report FILE]

COMMON:
  --ffmpeg EXE     ffmpeg executable to use (default: PATH, else MIXTAPE_TOOLS_DIR)
  --tools-dir DIR  directory holding ffmpeg.exe (same as --ffmpeg DIR/ffmpeg.exe)
  --quiet          do not print progress lines on stderr

EXIT CODES:
  0 success / 2 analysis has blocked tracks (nothing was written) / 1 runtime error
";

const COMMANDS: [&str; 3] = ["analyze", "render", "verify"];
const COMMON_FLAGS: [&str; 5] = ["--ffmpeg", "--tools-dir", "--report", "--quiet", "--help"];

fn allowed_flags(command: &str) -> Vec<&'static str> {
    let mut flags = COMMON_FLAGS.to_vec();
    match command {
        "analyze" => flags.extend(["--source", "--target", "--ceiling"]),
        "render" => flags.extend([
            "--source",
            "--backup",
            "--output",
            "--target",
            "--ceiling",
            "--plan",
            "--run-name",
        ]),
        "verify" => flags.extend(["--run", "--manifest", "--target", "--ceiling"]),
        _ => {}
    }
    flags
}

#[derive(Debug)]
struct Parsed {
    command: String,
    values: BTreeMap<String, String>,
    quiet: bool,
}

fn parse(argv: &[String]) -> Result<Parsed, String> {
    let Some(command) = argv.first() else {
        return Err(format!("a subcommand is required\n\n{USAGE}"));
    };
    if command == "--help" || command == "-h" || command == "help" {
        return Ok(Parsed {
            command: "help".into(),
            values: BTreeMap::new(),
            quiet: false,
        });
    }
    if command == "--version" {
        return Ok(Parsed {
            command: "version".into(),
            values: BTreeMap::new(),
            quiet: false,
        });
    }
    if !COMMANDS.contains(&command.as_str()) {
        return Err(format!(
            "unknown subcommand {command:?}; expected one of analyze, render, verify"
        ));
    }
    let allowed = allowed_flags(command);
    let mut values = BTreeMap::new();
    let mut quiet = false;
    let mut index = 1;
    while index < argv.len() {
        let token = &argv[index];
        let (name, inline) = match token.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (token.clone(), None),
        };
        if !allowed.contains(&name.as_str()) {
            return Err(format!(
                "unknown option {name:?} for {command}; allowed: {}",
                allowed.join(" ")
            ));
        }
        if name == "--quiet" {
            quiet = true;
            index += 1;
            continue;
        }
        let value = match inline {
            Some(value) => value,
            None => {
                index += 1;
                argv.get(index)
                    .cloned()
                    .ok_or_else(|| format!("option {name} needs a value"))?
            }
        };
        values.insert(name, value);
        index += 1;
    }
    Ok(Parsed {
        command: command.clone(),
        values,
        quiet,
    })
}

fn number(values: &BTreeMap<String, String>, key: &str, default: f64) -> Result<f64, String> {
    match values.get(key) {
        None => Ok(default),
        Some(raw) => raw
            .parse::<f64>()
            .map_err(|_| format!("{key} must be a number, got {raw:?}")),
    }
}

fn required(values: &BTreeMap<String, String>, key: &str) -> Result<PathBuf, String> {
    values
        .get(key)
        .map(PathBuf::from)
        .ok_or_else(|| format!("{key} is required"))
}

fn resolve_ffmpeg(values: &BTreeMap<String, String>) -> Result<PathBuf, String> {
    if let Some(path) = values.get("--ffmpeg") {
        return measure::resolve_ffmpeg(Some(Path::new(path)));
    }
    if let Some(dir) = values.get("--tools-dir") {
        return measure::resolve_ffmpeg(Some(&measure::ffmpeg_from_dir(Path::new(dir))));
    }
    measure::resolve_ffmpeg(None)
}

fn emit<T: serde::Serialize>(report: &T, path: Option<&PathBuf>) -> Result<(), String> {
    let line =
        serde_json::to_string(report).map_err(|e| format!("cannot serialise the report: {e}"))?;
    if let Some(path) = path {
        write_json_atomic(path, report)?;
    }
    println!("{line}");
    Ok(())
}

fn emit_error(command: &str, error: &str) {
    let payload = serde_json::json!({
        "mode": command,
        "status": "error",
        "exit_code": 1,
        "error": error,
    });
    println!("{payload}");
    eprintln!("error: {error}");
}

/// Run the CLI and return the process exit code (0 / 2 / 1).
pub fn run(argv: Vec<String>) -> i32 {
    let parsed = match parse(&argv) {
        Ok(parsed) => parsed,
        Err(error) => {
            emit_error("cli", &error);
            return 1;
        }
    };
    match parsed.command.as_str() {
        "help" => {
            println!("{USAGE}");
            0
        }
        "version" => {
            println!(
                "{}",
                serde_json::json!({
                    "name": env!("CARGO_PKG_NAME"),
                    "version": env!("CARGO_PKG_VERSION"),
                    "default_target_lufs": DEFAULT_TARGET_LUFS,
                    "default_ceiling_dbtp": DEFAULT_CEILING_DBTP,
                })
            );
            0
        }
        command => match dispatch(command, &parsed) {
            Ok(code) => code,
            Err(error) => {
                emit_error(command, &error);
                1
            }
        },
    }
}

fn dispatch(command: &str, parsed: &Parsed) -> Result<i32, String> {
    let report_path = parsed.values.get("--report").map(PathBuf::from);
    match command {
        "analyze" => {
            let source = required(&parsed.values, "--source")?;
            let target = number(&parsed.values, "--target", DEFAULT_TARGET_LUFS)?;
            let ceiling = number(&parsed.values, "--ceiling", DEFAULT_CEILING_DBTP)?;
            let ffmpeg = resolve_ffmpeg(&parsed.values)?;
            let plan = analyze_folder(&source, target, ceiling, &ffmpeg, !parsed.quiet)?;
            let blocked = plan.blocked.len();
            emit(&plan, report_path.as_ref())?;
            Ok(if blocked > 0 { 2 } else { 0 })
        }
        "render" => {
            let source = required(&parsed.values, "--source")?;
            let backup = required(&parsed.values, "--backup")?;
            let output = required(&parsed.values, "--output")?;
            let target = number(&parsed.values, "--target", DEFAULT_TARGET_LUFS)?;
            let ceiling = number(&parsed.values, "--ceiling", DEFAULT_CEILING_DBTP)?;
            let ffmpeg = resolve_ffmpeg(&parsed.values)?;
            let outcome = render_batch(RenderRequest {
                source,
                backup,
                output,
                target,
                ceiling,
                ffmpeg,
                plan: parsed.values.get("--plan").map(PathBuf::from),
                run_name: parsed.values.get("--run-name").cloned(),
                progress: !parsed.quiet,
            })?;
            match outcome {
                RenderOutcome::Blocked(plan) => {
                    let payload = serde_json::json!({
                        "mode": "render",
                        "status": "blocked",
                        "exit_code": 2,
                        "error": "The batch has blocked tracks; choose a reachable target and analyze again",
                        "plan": plan,
                    });
                    if let Some(path) = report_path.as_ref() {
                        write_json_atomic(path, &payload)?;
                    }
                    println!("{payload}");
                    Ok(2)
                }
                RenderOutcome::Done(report) => {
                    emit(&report, report_path.as_ref())?;
                    Ok(0)
                }
            }
        }
        "verify" => {
            let manifest = match (parsed.values.get("--manifest"), parsed.values.get("--run")) {
                (Some(file), None) => PathBuf::from(file),
                (None, Some(dir)) => PathBuf::from(dir).join("RUN.json"),
                (Some(_), Some(_)) => {
                    return Err("pass either --run or --manifest, not both".into());
                }
                (None, None) => {
                    return Err("--run RUN_DIR or --manifest RUN.json is required".into())
                }
            };
            let target = parsed
                .values
                .get("--target")
                .map(|_| number(&parsed.values, "--target", DEFAULT_TARGET_LUFS))
                .transpose()?;
            let ceiling = parsed
                .values
                .get("--ceiling")
                .map(|_| number(&parsed.values, "--ceiling", DEFAULT_CEILING_DBTP))
                .transpose()?;
            let ffmpeg = resolve_ffmpeg(&parsed.values)?;
            let (report, passed) = verify_run(VerifyRequest {
                manifest,
                target,
                ceiling,
                ffmpeg,
                progress: !parsed.quiet,
            })?;
            emit(&report, report_path.as_ref())?;
            Ok(if passed { 0 } else { 1 })
        }
        other => Err(format!("unknown subcommand {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_options_are_rejected() {
        let err = parse(&[
            "analyze".into(),
            "--source".into(),
            "x".into(),
            "--nope".into(),
            "1".into(),
        ])
        .unwrap_err();
        assert!(err.contains("unknown option"), "{err}");
    }

    #[test]
    fn render_flags_only_belong_to_render() {
        let err = parse(&[
            "analyze".into(),
            "--source".into(),
            "x".into(),
            "--backup".into(),
            "y".into(),
        ])
        .unwrap_err();
        assert!(err.contains("--backup"), "{err}");
    }

    #[test]
    fn defaults_come_from_the_legacy_tool() {
        let parsed = parse(&["analyze".into(), "--source".into(), "x".into()]).unwrap();
        assert_eq!(
            number(&parsed.values, "--target", DEFAULT_TARGET_LUFS).unwrap(),
            -16.0
        );
        assert_eq!(
            number(&parsed.values, "--ceiling", DEFAULT_CEILING_DBTP).unwrap(),
            -1.5
        );
    }

    #[test]
    fn equals_form_is_accepted() {
        let parsed = parse(&[
            "analyze".into(),
            "--source=C:\\x".into(),
            "--target=-16".into(),
        ])
        .unwrap();
        assert_eq!(parsed.values.get("--source").unwrap(), "C:\\x");
        assert_eq!(number(&parsed.values, "--target", 0.0).unwrap(), -16.0);
    }
}
