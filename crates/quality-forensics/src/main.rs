//! PuaiDJForensics：真实音质取证 CLI（离线、只读输入、只写指定输出）。
//!
//! 用法：
//!   HuaiDJForensics analyze --input <文件|目录> [--out facts.json] [--jsonl facts.jsonl]
//!                           [--ffmpeg <path>] [--ffprobe <path>] [--max-seconds N] [--workers N]
//!   HuaiDJForensics compare --a <高格式> --b <低格式> [--out compare.json]
//!   HuaiDJForensics selftest

use anyhow::{bail, Context, Result};
use huaidj_quality_forensics::analyze::AnalyzeOptions;
use huaidj_quality_forensics::compare::{compare_files, CompareOptions};
use huaidj_quality_forensics::facts::{AnalyzeReport, Confidence, FactReport, FileError, FACTS_SCHEMA};
use huaidj_quality_forensics::pcm::Tools;
use huaidj_quality_forensics::{analyze_batch, tool_version};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const AUDIO_EXT: &[&str] = &[
    "wav", "flac", "mp3", "aiff", "aif", "aifc", "m4a", "mp4", "ape", "wv", "tta", "ogg", "opus",
    "wma", "alac", "caf", "dsf", "dff",
];

fn usage() -> String {
    [
        "HuaiDJForensics — 真实音质取证（假无损/有损转无损/升采样/位深包装/HF 合成）",
        "",
        "用法：",
        "  HuaiDJForensics analyze --input <文件|目录> [选项]",
        "      --input <path>        单个音频文件或目录（目录递归扫描常见扩展名）",
        "      --list <file.json>    JSON 数组形式的绝对路径清单（替代 --input）",
        "      --out <facts.json>    mixtape.authenticity-facts.v1 汇总输出",
        "      --jsonl <out.jsonl>   逐文件一行 JSON（崩溃安全，便于长跑）",
        "      --ffmpeg <path>       pinned ffmpeg.exe（默认 $HUAIDJ_FFMPEG 或 PATH）",
        "      --ffprobe <path>      pinned ffprobe.exe（默认 $HUAIDJ_FFPROBE 或 PATH）",
        "      --max-seconds <N>     每文件最多分析的秒数（默认全部）",
        "      --workers <N>         并行文件数（默认 4）",
        "  HuaiDJForensics compare --a <高格式> --b <低格式> [--out <compare.json>]",
        "  HuaiDJForensics selftest   内置合成信号自检（不需要 ffmpeg）",
        "",
        "只读输入文件；除 --out/--jsonl 指定路径外不写任何文件。",
    ]
    .join("\n")
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn collect_inputs(input: &Path) -> Result<Vec<PathBuf>> {
    if input.is_file() {
        return Ok(vec![input.to_path_buf()]);
    }
    if !input.is_dir() {
        bail!("--input not found: {}", input.display());
    }
    let mut out = Vec::new();
    let mut stack = vec![input.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)
            .with_context(|| format!("read_dir {}", dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                stack.push(p);
            } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                if AUDIO_EXT.contains(&ext.to_ascii_lowercase().as_str()) {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

fn summarize(facts: &[FactReport], errors: &[FileError]) -> serde_json::Value {
    let mut by_code = std::collections::BTreeMap::new();
    let mut by_conf = std::collections::BTreeMap::new();
    for f in facts {
        *by_code
            .entry(f.verdict.code_str.clone())
            .or_insert(0u32) += 1;
        let c = match f.verdict.confidence {
            Confidence::High => "high",
            Confidence::Medium => "medium",
            Confidence::Low => "low",
        };
        *by_conf.entry(c.to_string()).or_insert(0u32) += 1;
    }
    let mut by_error: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    for e in errors {
        *by_error.entry(e.status.clone()).or_insert(0u32) += 1;
    }
    serde_json::json!({
        "files": facts.len() + errors.len(),
        "ok": facts.len(),
        "error": errors.len(),
        "by_verdict": by_code,
        "by_confidence": by_conf,
        "by_error_status": by_error,
        "errors": errors,
    })
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || has_flag(&args, "--help") || has_flag(&args, "-h") {
        println!("{}", usage());
        return Ok(());
    }
    if has_flag(&args, "--version") {
        println!("HuaiDJForensics {}", tool_version());
        return Ok(());
    }
    match args[0].as_str() {
        "selftest" => {
            let report = huaidj_quality_forensics::selftest::run()?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if report["failed"].as_u64().unwrap_or(1) != 0 {
                std::process::exit(1);
            }
            Ok(())
        }
        "analyze" => run_analyze(&args[1..]),
        "compare" => run_compare(&args[1..]),
        other => {
            bail!("unknown command {other:?}\n\n{}", usage());
        }
    }
}

fn run_compare(args: &[String]) -> Result<()> {
    let a = arg_value(args, "--a").context("--a required")?;
    let b = arg_value(args, "--b").context("--b required")?;
    let tools = Tools::from_paths(
        arg_value(args, "--ffmpeg").map(PathBuf::from),
        arg_value(args, "--ffprobe").map(PathBuf::from),
    )?;
    let mut opts = CompareOptions::new(tools);
    if let Some(s) = arg_value(args, "--max-seconds") {
        opts.max_seconds = s.parse().context("--max-seconds")?;
    }
    let result = compare_files(Path::new(&a), Path::new(&b), &opts)?;
    let json = serde_json::to_string_pretty(&result)?;
    match arg_value(args, "--out") {
        Some(p) => {
            std::fs::write(&p, json)?;
            println!("{}: {}", p, result.verdict_zh);
        }
        None => println!("{json}"),
    }
    Ok(())
}

fn run_analyze(args: &[String]) -> Result<()> {
    let tools = Tools::from_paths(
        arg_value(args, "--ffmpeg").map(PathBuf::from),
        arg_value(args, "--ffprobe").map(PathBuf::from),
    )?;
    let mut opts = AnalyzeOptions::new(tools);
    if let Some(s) = arg_value(args, "--max-seconds") {
        opts.max_seconds = Some(s.parse().context("--max-seconds")?);
    }
    let workers: usize = arg_value(args, "--workers")
        .map(|v| v.parse().context("--workers"))
        .transpose()?
        .unwrap_or(4)
        .max(1);
    let out_path = arg_value(args, "--out");
    let jsonl_path = arg_value(args, "--jsonl");

    let inputs: Vec<PathBuf> = match (arg_value(args, "--input"), arg_value(args, "--list")) {
        (Some(dir), None) => collect_inputs(Path::new(&dir))?,
        (None, Some(list)) => {
            let raw = std::fs::read_to_string(&list).with_context(|| format!("read {list}"))?;
            let v: Vec<String> = serde_json::from_str(&raw).context("--list must be JSON array")?;
            v.into_iter().map(PathBuf::from).collect()
        }
        (None, None) => bail!("analyze 需要 --input 或 --list"),
        (Some(_), Some(_)) => bail!("--input 与 --list 不能同时给出"),
    };
    if inputs.is_empty() {
        bail!("no input files");
    }
    eprintln!("[forensics] {} file(s), workers={workers}", inputs.len());

    let jsonl: Arc<Option<Mutex<std::fs::File>>> = Arc::new(match &jsonl_path {
        Some(p) => Some(Mutex::new(
            std::fs::File::create(p).with_context(|| format!("create {p}"))?,
        )),
        None => None,
    });
    // 每文件独立隔离：坏文件只记为自己的 error/panic，批处理继续（单首坏文件不得拖垮整批）。
    let jsonl_for_fact = Arc::clone(&jsonl);
    let on_fact = move |fact: &FactReport| {
        eprintln!("[forensics] {} → {}", fact.path, fact.verdict.zh_short);
        if let Some(f) = jsonl_for_fact.as_ref() {
            let line = serde_json::to_string(fact).unwrap_or_default();
            let mut f = f.lock().expect("jsonl");
            let _ = writeln!(f, "{line}");
        }
    };
    let jsonl_for_err = Arc::clone(&jsonl);
    let on_error = move |err: &FileError| {
        if let Some(f) = jsonl_for_err.as_ref() {
            let line = serde_json::to_string(err).unwrap_or_default();
            let mut f = f.lock().expect("jsonl");
            let _ = writeln!(f, "{line}");
        }
    };
    let outcome = analyze_batch(&inputs, &opts, workers, &on_fact, &on_error)
        .map_err(|e| anyhow::anyhow!("batch failed: {e}"))?;
    let facts = outcome.facts;
    let errors = outcome.errors;
    eprintln!(
        "[forensics] 完成：ok={} error={}（总计 {}）",
        facts.len(),
        errors.len(),
        facts.len() + errors.len()
    );

    let generated_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let report = AnalyzeReport {
        schema: FACTS_SCHEMA.to_string(),
        generated_unix,
        tool: "HuaiDJForensics".into(),
        tool_version: tool_version().into(),
        threshold_note: "阈值在 T1–T8 夹具上校准；见 findings/Q21-authenticity-detection.md §夹具与阈值来源"
            .into(),
        summary: summarize(&facts, &errors),
        errors,
        inputs: facts,
    };
    let json = serde_json::to_string_pretty(&report)?;
    match &out_path {
        Some(p) => {
            std::fs::write(p, &json).with_context(|| format!("write {p}"))?;
            println!(
                "wrote {p} (ok={} error={})",
                report.inputs.len(),
                report.errors.len()
            );
        }
        None => println!("{json}"),
    }
    Ok(())
}
