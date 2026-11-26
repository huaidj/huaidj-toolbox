//! Q21 真实音质取证：频谱/位深/时域检测工具（只读输入）。
//!
//! 设计立场（对齐 findings/Q21-authenticity-detection.md §0）：
//! - 只报证据与置信度；结论只有五类（未见异常 / 疑似转码 / 疑似升采样 / 疑似增强 / 无法判断）；
//! - 平台名不是证据；每个结论都要能落到可复核的数值与命令上；
//! - 本 crate 只读输入文件，只写调用者指定的输出文件。

pub mod analyze;
pub mod compare;
pub mod detect;
pub mod dsp;
pub mod facts;
pub mod pcm;
pub mod selftest;

use anyhow::{Context, Result};
use facts::{FactReport, FileError, FACTS_SCHEMA};
use std::io::Read;
use std::path::Path;

pub use analyze::{analyze_file, analyze_samples, AnalyzeOptions};
pub use facts::{AnalyzeReport, Verdict, VerdictCode};

pub const TOOL_NAME: &str = "HuaiDJForensics";

pub fn tool_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// 单文件完整流程：探针 + 指标 + 检测器 + 判决 → `mixtape.authenticity-facts.v1` 记录。
pub fn analyze_path(path: &Path, opts: &AnalyzeOptions) -> Result<FactReport> {
    let stream = pcm::probe(&opts.tools, path)?;
    let metrics = analyze::analyze_file(path, opts)?;
    let metadata = std::fs::metadata(path).with_context(|| format!("stat {}", path.display()))?;
    let sha256 = if opts.compute_sha256 {
        Some(sha256_file(path)?)
    } else {
        None
    };
    let detection = detect::detect(&stream, &metrics);
    let mut notes = detection.notes;
    notes.push(format!(
        "分析：{} 个 FFT 窗（窗长 {} 样本，df {:.2} Hz），覆盖 {:.1} s 解码音频",
        metrics.windows_used, metrics.window_len, metrics.df_hz, metrics.decoded_seconds
    ));
    if metrics.stereo.is_mono {
        notes.push("单声道文件：K6 立体声检测不适用".into());
    }
    Ok(FactReport {
        schema: FACTS_SCHEMA.to_string(),
        status: "ok".to_string(),
        path: path.display().to_string(),
        file_bytes: metadata.len(),
        sha256,
        stream,
        metrics,
        detectors: detection.detectors,
        verdict: detection.verdict,
        notes,
    })
}

/// 把 panic 转成 `Err`（单文件失败不得拖垮整批）。
pub fn isolate<T>(f: impl FnOnce() -> T + std::panic::UnwindSafe) -> Result<T, String> {
    let previous = std::panic::take_hook();
    let captured: std::sync::Arc<std::sync::Mutex<Option<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let sink = std::sync::Arc::clone(&captured);
    std::panic::set_hook(Box::new(move |info| {
        let msg = match info.payload().downcast_ref::<&str>() {
            Some(s) => (*s).to_string(),
            None => match info.payload().downcast_ref::<String>() {
                Some(s) => s.clone(),
                None => "panic (non-string payload)".to_string(),
            },
        };
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        eprintln!("[forensics] 单文件分析发生 panic：{loc} {msg}（已隔离，批处理继续）");
        if let Ok(mut slot) = sink.lock() {
            *slot = Some(format!("{loc}: {msg}"));
        }
    }));
    let outcome = std::panic::catch_unwind(f);
    std::panic::set_hook(previous);
    match outcome {
        Ok(v) => Ok(v),
        Err(_) => Err(captured
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_else(|| "panic (message unavailable)".to_string())),
    }
}

#[derive(Debug, Default)]
pub struct BatchOutcome {
    pub facts: Vec<FactReport>,
    pub errors: Vec<FileError>,
}

/// 批处理：每个文件独立隔离（错误/panic 只记为该项失败），其余文件继续。
/// `on_fact` 在每个文件完成后立即回调（供 JSONL 增量落盘）。
pub fn analyze_batch(
    paths: &[std::path::PathBuf],
    opts: &AnalyzeOptions,
    workers: usize,
    on_fact: &(dyn Fn(&FactReport) + Sync),
    on_error: &(dyn Fn(&FileError) + Sync),
) -> Result<BatchOutcome, String> {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    let queue: Arc<Mutex<VecDeque<std::path::PathBuf>>> =
        Arc::new(Mutex::new(VecDeque::from(paths.to_vec())));
    let facts: Arc<Mutex<Vec<FactReport>>> = Arc::new(Mutex::new(Vec::new()));
    let errors: Arc<Mutex<Vec<FileError>>> = Arc::new(Mutex::new(Vec::new()));
    let opts = Arc::new(opts.clone());
    std::thread::scope(|scope| {
        for _ in 0..workers.max(1).min(paths.len().max(1)) {
            let queue = Arc::clone(&queue);
            let facts = Arc::clone(&facts);
            let errors = Arc::clone(&errors);
            let opts = Arc::clone(&opts);
            scope.spawn(move || loop {
                let item = { queue.lock().expect("queue").pop_front() };
                let Some(path) = item else { break };
                let result = isolate({
                    let path = path.clone();
                    let opts = Arc::clone(&opts);
                    move || analyze_path(&path, &opts)
                });
                match result {
                    Ok(Ok(fact)) => {
                        on_fact(&fact);
                        facts.lock().expect("facts").push(fact);
                    }
                    Ok(Err(e)) => {
                        let err = FileError {
                            path: path.display().to_string(),
                            status: "error".into(),
                            error: format!("{e:#}"),
                        };
                        eprintln!("[forensics] {} → ERROR: {}", path.display(), err.error);
                        on_error(&err);
                        errors.lock().expect("errors").push(err);
                    }
                    Err(panic) => {
                        let err = FileError {
                            path: path.display().to_string(),
                            status: "panic".into(),
                            error: panic,
                        };
                        eprintln!("[forensics] {} → PANIC: {}", path.display(), err.error);
                        on_error(&err);
                        errors.lock().expect("errors").push(err);
                    }
                }
            });
        }
    });
    let mut out = BatchOutcome {
        facts: Arc::try_unwrap(facts)
            .map_err(|_| "facts still shared".to_string())?
            .into_inner()
            .map_err(|_| "facts poisoned".to_string())?,
        errors: Arc::try_unwrap(errors)
            .map_err(|_| "errors still shared".to_string())?
            .into_inner()
            .map_err(|_| "errors poisoned".to_string())?,
    };
    out.facts.sort_by(|a, b| a.path.cmp(&b.path));
    out.errors.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}
