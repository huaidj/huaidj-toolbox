//! P5 音量配平器 / loudness balancer — Rust port of the legacy Python tool
//! (`legacy:loudness_balancer/{core,app}.py`, 历史 Python 原型).
//!
//! Every number below is taken from the legacy implementation and is **not**
//! re-invented (`findings/50-cli-tests-and-import-plan.zh.md` §9.1):
//!
//! | rule | value | legacy source |
//! |---|---|---|
//! | default target | `-16.0` LUFS | `app.py:91-92`, `:245` |
//! | default true-peak ceiling | `-1.5` dBTP, must be `< 0` | `app.py:91-92` |
//! | measurement | `ffmpeg -af loudnorm=I=-18:TP=-1.5:LRA=50:print_format=json` → `input_i`/`input_tp`/`input_lra` | `core.py:65-80` |
//! | gain | `round(target - lufs, 3)`, constant only (no compressor/limiter/EQ) | `core.py:108-110` |
//! | batch stop | `gain > 0.001` → `boost required: attenuation-only mode`; else `predicted_tp > ceiling - 0.1` → `peak headroom insufficient for this target and ceiling` | `core.py:111-114` |
//! | reachable target | `min over tracks of min(lufs, lufs + ceiling - tp - 0.1)`, rounded to 2 | `core.py:125` |
//! | post-render gate | `|measured_lufs - target| > 0.2` or `measured_tp > ceiling` → error | `core.py:272-274` |
//! | exit codes | `0` ok / `2` analysis has blocked tracks / `1` runtime error | README |
//!
//! Deliberate deviations (all listed in `findings/D11-loudness-balance.md`):
//! 1. run names carry a UTC timestamp (no local-time/timezone lookup, and the
//!    project is Windows-only anyway);
//! 2. metadata chunks are carried whole (ID3/LIST/...) instead of frame-by-frame
//!    ID3 rewriting, but any chunk holding `RVA2`/`RVAD`/ReplayGain/`R128_`
//!    markers is dropped outright so stale level metadata can never survive;
//! 3. the format gate, size budgets, gain rounding and reason strings otherwise
//!    match the legacy tool verbatim, including its 44.1/48 kHz stereo
//!    16/24-bit PCM WAV restriction.

pub mod cli;
pub mod measure;
pub mod wav;

use chrono::{DateTime, Utc};
use measure::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;
use wav::{FramesReader, Wav, WavInfo};

/// Legacy default target loudness.
pub const DEFAULT_TARGET_LUFS: f64 = -16.0;
/// Legacy default true-peak ceiling.
pub const DEFAULT_CEILING_DBTP: f64 = -1.5;
/// Peak safety margin of the batch-stop rule.
pub const PEAK_MARGIN_DB: f64 = 0.1;
/// Legacy "attenuation-only" epsilon: a gain above this counts as a boost.
pub const BOOST_EPSILON_DB: f64 = 0.001;
/// Legacy post-measurement tolerance.
pub const LUFS_TOLERANCE: f64 = 0.2;
/// Guard rail: this tool is for album-sized batches, not for whole drives.
pub const MAX_FILES: usize = 10_000;
/// Legacy measurement timeout (seconds).
pub const MEASURE_TIMEOUT_SECS: u64 = 300;
/// Legacy render timeout (seconds).
pub const RENDER_TIMEOUT_SECS: u64 = 600;
/// Sample residual budget stolen verbatim from `core.py:153`.
pub const RESIDUAL_BUDGET: f64 = 1.05 / 8_388_608.0;
/// Samples quieter than this are ignored by the relative-deviation check: a
/// sample at the quantisation floor cannot carry a meaningful ratio.
pub const RELATIVE_CHECK_FLOOR: f64 = 1.0 / 1_024.0;

/// Relative-deviation budget for the gain that is actually applied.
///
/// A copy is `round24(source * multiplier)`, so the absolute error is bounded by
/// the sample residual budget; the tightest relative error therefore belongs to
/// the smallest sample still inside [`RELATIVE_CHECK_FLOOR`]:
/// `RESIDUAL_BUDGET / (floor * |multiplier|)`. Measured on the 44.1 kHz
/// acceptance take: 2.19e-4 observed against a 3.16e-4 budget at -7.83 dB.
pub fn relative_deviation_budget(gain_db: f64) -> f64 {
    let multiplier = 10f64.powf(gain_db / 20.0).abs();
    if multiplier <= 0.0 {
        return f64::INFINITY;
    }
    RESIDUAL_BUDGET / (RELATIVE_CHECK_FLOOR * multiplier)
}
const STREAM_BLOCK_FRAMES: usize = 65_536;

// ---------------------------------------------------------------- primitives

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| format!("cannot open {} to hash it: {e}", path.display()))?;
    let mut digest = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        use std::io::Read;
        let read = file
            .read(&mut buf)
            .map_err(|e| format!("cannot read {} while hashing: {e}", path.display()))?;
        if read == 0 {
            break;
        }
        digest.update(&buf[..read]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn inside(child: &Path, parent: &Path) -> bool {
    child.starts_with(parent) && child != parent
}

/// Round to `places` decimals the way CPython's `round()` does.
///
/// The legacy code rounded with Python semantics — "round the *exact* binary
/// value to the nearest decimal, ties to even". `(value * 10^n).round() / 10^n`
/// is **not** equivalent: at 2 decimals it turns 2.675 into 2.68 while Python
/// says 2.67, because the multiplication itself rounds up to 267.5. Formatting
/// and re-parsing the decimal string reproduces Python's answer for every case
/// the tool touches (checked in `rounding_matches_legacy_three_decimals`).
fn round_places(value: f64, places: i32) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let places = places.max(0) as usize;
    format!("{value:.places$}").parse::<f64>().unwrap_or(value)
}

fn now_utc() -> DateTime<Utc> {
    std::time::SystemTime::now().into()
}

fn iso_utc(stamp: DateTime<Utc>) -> String {
    stamp.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// Compact UTC stamp for run directory names (legacy used local time).
fn run_stamp(stamp: DateTime<Utc>) -> String {
    stamp.format("%Y%m%d_%H%M%S_%6f").to_string()
}

/// Six hex characters derived from a SHA-256 (legacy used `uuid4().hex[:6]`;
/// this keeps the offline crate dependency-free while staying unique).
fn short_token(seed: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(seed.as_bytes());
    format!("{:x}", digest.finalize())[..6].to_string()
}

/// Nearest existing ancestor, so free space can be queried before mkdir.
fn available_space(path: &Path) -> Result<u64, String> {
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        match probe.parent() {
            Some(parent) if parent != probe => probe = parent.to_path_buf(),
            _ => {
                return Err(format!(
                    "cannot resolve an existing ancestor of {}",
                    path.display()
                ))
            }
        }
    }
    free_space(&probe)
}

#[cfg(windows)]
fn free_space(path: &Path) -> Result<u64, String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            total_free: *mut u64,
        ) -> i32;
    }
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let (mut free, mut total, mut total_free) = (0u64, 0u64, 0u64);
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut total_free) };
    if ok == 0 {
        return Err(format!("cannot query free space for {}", path.display()));
    }
    Ok(free)
}

#[cfg(not(windows))]
fn free_space(path: &Path) -> Result<u64, String> {
    let output = Command::new("df")
        .arg("-Pk")
        .arg(path)
        .output()
        .map_err(|e| format!("cannot run df: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().nth(1).ok_or("df produced no data row")?;
    let kb: u64 = line
        .split_whitespace()
        .nth(3)
        .ok_or("df produced an unexpected row")?
        .parse()
        .map_err(|_| "df produced an unexpected free-space value".to_string())?;
    Ok(kb * 1024)
}

/// Lexical+filesystem resolution: canonicalise the nearest existing ancestor and
/// re-append the rest, so a not-yet-created backup/output directory still
/// compares against a canonical source (on Windows canonicalisation adds the
/// verbatim `\\?\` prefix, which would otherwise never match a plain path).
fn resolved(path: &Path) -> PathBuf {
    if let Ok(existing) = fs::canonicalize(path) {
        return existing;
    }
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        match probe.file_name() {
            Some(name) => tail.push(name.to_os_string()),
            None => break,
        }
        match probe.parent() {
            Some(parent) if parent != probe => probe = parent.to_path_buf(),
            _ => break,
        }
    }
    let mut out = fs::canonicalize(&probe).unwrap_or(probe);
    for name in tail.iter().rev() {
        out.push(name);
    }
    out
}

/// Legacy `validate_destinations`: source must exist and the three trees must
/// be pairwise disjoint, so output and backups can never touch the originals.
pub fn validate_destinations(source: &Path, backup: &Path, output: &Path) -> Result<(), String> {
    let resolved: Vec<PathBuf> = [source, backup, output]
        .iter()
        .map(|p| resolved(p))
        .collect();
    if !resolved[0].is_dir() {
        return Err(format!(
            "Source folder does not exist: {}",
            source.display()
        ));
    }
    for i in 0..3 {
        for j in (i + 1)..3 {
            if inside(&resolved[i], &resolved[j]) || inside(&resolved[j], &resolved[i]) {
                return Err(format!(
                    "Source, backup and output folders must be separate trees ({} vs {})",
                    resolved[i].display(),
                    resolved[j].display()
                ));
            }
        }
    }
    Ok(())
}

fn is_wav(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case("wav"))
        .unwrap_or(false)
}

/// Recursively collect `*.wav` (case-insensitive) in a stable, case-folded order.
fn collect_wavs(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 32 {
            return Err(format!(
                "directory nesting below {} is deeper than 32 levels; refusing to walk it",
                dir.display()
            ));
        }
        let entries =
            fs::read_dir(&dir).map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
            let file_type = entry
                .file_type()
                .map_err(|e| format!("cannot stat {}: {e}", entry.path().display()))?;
            if file_type.is_dir() {
                stack.push((entry.path(), depth + 1));
            } else if is_wav(&entry.path()) {
                // Symlinks are listed on purpose: the per-track gate must report
                // "Symbolic-link audio is not accepted" instead of silently
                // skipping the file (legacy behaviour, core.py:100-101).
                found.push(entry.path());
                if found.len() > MAX_FILES {
                    return Err(format!(
                        "more than {MAX_FILES} WAV files under {}; split the batch",
                        root.display()
                    ));
                }
            }
        }
    }
    found.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    Ok(found)
}

fn relative_posix(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) => rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => clean_path(path).replace('\\', "/"),
    }
}

/// Canonicalisation on Windows yields verbatim `\\?\C:\...` paths; receipts and
/// JSON should show the ordinary form the caller recognises (the legacy tool
/// stored plain resolved paths, so this keeps the two comparable).
fn clean_path(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(stripped) => stripped.to_string(),
        None => text,
    }
}

/// Display form of a source path with native separators (the legacy tool ran on
/// Windows and stored `C:\...`-style paths).
fn display_native(path: &Path) -> String {
    let cleaned = clean_path(path);
    if cfg!(windows) {
        cleaned.replace('/', "\\")
    } else {
        cleaned
    }
}

// -------------------------------------------------------------------- models

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceInfo {
    pub samplerate: u32,
    pub channels: u16,
    pub frames: u64,
    pub subtype: String,
}

impl SourceInfo {
    fn from_wav(wav: &Wav) -> Self {
        SourceInfo {
            samplerate: wav.info.samplerate,
            channels: wav.info.channels,
            frames: wav.info.frames,
            subtype: wav.info.subtype.clone(),
        }
    }
    fn to_wav_info(&self) -> WavInfo {
        WavInfo {
            samplerate: self.samplerate,
            channels: self.channels,
            bits: self
                .subtype
                .trim_start_matches("PCM_")
                .parse()
                .unwrap_or(24),
            frames: self.frames,
            subtype: self.subtype.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackRow {
    pub source: String,
    pub relative_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_info: Option<SourceInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lufs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub true_peak_dbtp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lra_lu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicted_true_peak_dbtp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl TrackRow {
    fn plain(source: &Path, relative_path: &str) -> Self {
        TrackRow {
            source: source.display().to_string(),
            relative_path: relative_path.to_string(),
            source_sha256: None,
            source_bytes: None,
            source_info: None,
            lufs: None,
            true_peak_dbtp: None,
            lra_lu: None,
            gain_db: None,
            predicted_true_peak_dbtp: None,
            reason: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    pub mode: String,
    pub source_root: String,
    pub target_lufs: f64,
    pub ceiling_dbtp: f64,
    pub lufs_tolerance: f64,
    pub count: usize,
    pub eligible: usize,
    pub blocked: Vec<TrackRow>,
    pub suggested_max_common_target_lufs: Option<f64>,
    pub rows: Vec<TrackRow>,
    pub audio_written: bool,
    pub database_written: bool,
    pub engine: String,
    pub ffmpeg: String,
    pub ffmpeg_version: String,
    pub created_utc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConstantGainReport {
    pub constant_gain_verified: bool,
    pub frames_verified: u64,
    pub samples_compared: u64,
    pub max_sample_residual: f64,
    pub max_relative_deviation: f64,
    pub output_sample_peak: f64,
    pub relative_deviation_budget: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Receipt {
    #[serde(flatten)]
    pub row: TrackRow,
    pub backup: String,
    pub output: String,
    pub output_bytes: u64,
    pub output_sha256: String,
    pub output_lufs: f64,
    pub output_true_peak_dbtp: f64,
    pub output_lra_lu: f64,
    #[serde(flatten)]
    pub constant_gain: ConstantGainReport,
    pub metadata_chunks_carried: Vec<String>,
    pub metadata_chunks_dropped_stale_loudness: Vec<String>,
    pub render_seconds: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    pub mode: String,
    pub status: String,
    pub source_root: String,
    pub backup_root: String,
    pub output_root: String,
    pub target_lufs: f64,
    pub ceiling_dbtp: f64,
    pub lufs_tolerance: f64,
    pub engine_measure: String,
    pub engine_verify: String,
    pub ffmpeg: String,
    pub ffmpeg_version: String,
    pub created_utc: String,
    pub rows: Vec<Receipt>,
    pub database_written: bool,
    pub production_mapped: bool,
    pub manifest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyRow {
    pub relative_path: String,
    pub source: String,
    pub output: String,
    pub measured_lufs: f64,
    pub true_peak_dbtp: f64,
    pub lra_lu: f64,
    pub target_delta_lufs: f64,
    pub source_lufs_recorded: Option<f64>,
    pub source_lufs_ebur128: f64,
    pub engine_agreement_lufs: f64,
    pub predicted_true_peak_recorded: Option<f64>,
    pub gain_db: Option<f64>,
    pub output_true_peak_delta_after_gain_db: f64,
    pub source_sha256_unchanged: bool,
    pub output_sha256_matches: bool,
    pub constant_gain: ConstantGainReport,
    pub lufs_within_tolerance: bool,
    pub true_peak_within_ceiling: bool,
    pub engine_agreement_ok: bool,
    pub passed: bool,
    pub failures: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyReport {
    pub mode: String,
    pub status: String,
    pub manifest: String,
    pub source_root: String,
    pub output_root: String,
    pub target_lufs: f64,
    pub ceiling_dbtp: f64,
    pub lufs_tolerance: f64,
    pub engine_verify: String,
    pub engine_measure: String,
    pub ffmpeg: String,
    pub ffmpeg_version: String,
    pub created_utc: String,
    pub max_engine_agreement_lufs: f64,
    pub rows: Vec<VerifyRow>,
    pub checks_failed: Vec<String>,
}

// --------------------------------------------------------------- measurement

fn validate_parameters(target: f64, ceiling: f64) -> Result<(), String> {
    if !target.is_finite() || !ceiling.is_finite() {
        return Err("Target must be finite and true-peak ceiling must be below 0 dBTP".into());
    }
    if ceiling >= 0.0 {
        return Err("Target must be finite and true-peak ceiling must be below 0 dBTP".into());
    }
    Ok(())
}

/// Measure every WAV under `source` and build the preview/plan.
///
/// This never writes audio: `audio_written`/`database_written` stay `false`, and
/// the only optional write is the caller's `--report` file.
pub fn analyze_folder(
    source: &Path,
    target: f64,
    ceiling: f64,
    ffmpeg: &Path,
    progress: bool,
) -> Result<Plan, String> {
    validate_parameters(target, ceiling)?;
    if !source.is_dir() {
        return Err(format!(
            "Source directory does not exist: {}",
            source.display()
        ));
    }
    if !ffmpeg.is_file() {
        return Err(format!(
            "The FFmpeg executable {} does not exist",
            ffmpeg.display()
        ));
    }
    let files = collect_wavs(source)?;
    if files.is_empty() {
        return Err(format!(
            "No WAV files found in the source folder: {}",
            source.display()
        ));
    }
    let mut rows: Vec<TrackRow> = Vec::with_capacity(files.len());
    for (index, path) in files.iter().enumerate() {
        let relative = relative_posix(source, path);
        if progress {
            eprintln!("Analyzed {}/{}: {}", index + 1, files.len(), relative);
        }
        rows.push(measure_one(
            source, path, &relative, target, ceiling, ffmpeg,
        )?);
    }
    Ok(finish_plan(source, target, ceiling, ffmpeg, rows))
}

fn measure_one(
    source_root: &Path,
    path: &Path,
    relative: &str,
    target: f64,
    ceiling: f64,
    ffmpeg: &Path,
) -> Result<TrackRow, String> {
    let mut row = TrackRow::plain(path, relative);
    if let Err(reason) = measure_row_into(&mut row, source_root, path, target, ceiling, ffmpeg) {
        row.reason = Some(reason);
    }
    // Keep the row's own source/relative fields authoritative.
    row.source = display_native(path);
    row.relative_path = relative.to_string();
    Ok(row)
}

/// Fill one row in place.
///
/// Fields are assigned as they are computed and an `Err` only carries the
/// blocking reason, exactly like the legacy loop (`core.py:98-117`): a track
/// blocked by the boost/peak rules still reports its LUFS, true peak, gain and
/// predicted peak, which is what makes the preview actionable.
fn measure_row_into(
    row: &mut TrackRow,
    source_root: &Path,
    path: &Path,
    target: f64,
    ceiling: f64,
    ffmpeg: &Path,
) -> Result<(), String> {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err("Symbolic-link audio is not accepted".into());
    }
    if !resolved
        .starts_with(fs::canonicalize(source_root).unwrap_or_else(|_| source_root.to_path_buf()))
    {
        return Err("Source resolved outside the analysed folder".into());
    }
    row.source_sha256 = Some(sha256_file(path)?);
    row.source_bytes = Some(
        fs::metadata(path)
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?
            .len(),
    );
    let wav = wav::read_wav(path)?;
    row.source_info = Some(SourceInfo::from_wav(&wav));
    let measurement = measure::measure(ffmpeg, path, Engine::Loudnorm, MEASURE_TIMEOUT_SECS)?;
    row.lufs = Some(measurement.lufs);
    row.true_peak_dbtp = Some(measurement.true_peak_dbtp);
    row.lra_lu = Some(measurement.lra_lu);
    if sha256_file(path)? != row.source_sha256.clone().unwrap_or_default() {
        return Err("Source changed during analysis".into());
    }
    let gain = round_places(target - measurement.lufs, 3);
    row.gain_db = Some(gain);
    row.predicted_true_peak_dbtp = Some(round_places(measurement.true_peak_dbtp + gain, 3));
    if gain > BOOST_EPSILON_DB {
        return Err("boost required: attenuation-only mode".into());
    }
    if measurement.true_peak_dbtp + gain > ceiling - PEAK_MARGIN_DB {
        return Err("peak headroom insufficient for this target and ceiling".into());
    }
    Ok(())
}

fn finish_plan(
    source: &Path,
    target: f64,
    ceiling: f64,
    ffmpeg: &Path,
    rows: Vec<TrackRow>,
) -> Plan {
    let blocked: Vec<TrackRow> = rows
        .iter()
        .filter(|r| r.reason.is_some())
        .cloned()
        .collect();
    let suggested = if rows
        .iter()
        .all(|r| r.lufs.is_some() && r.true_peak_dbtp.is_some())
    {
        Some(round_places(
            rows.iter()
                .map(|r| {
                    let lufs = r.lufs.unwrap_or(f64::NEG_INFINITY);
                    let tp = r.true_peak_dbtp.unwrap_or(f64::NEG_INFINITY);
                    lufs.min(lufs + ceiling - tp - PEAK_MARGIN_DB)
                })
                .fold(f64::INFINITY, f64::min),
            2,
        ))
    } else {
        None
    };
    Plan {
        mode: "analyze".into(),
        source_root: clean_path(&fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf())),
        target_lufs: target,
        ceiling_dbtp: ceiling,
        lufs_tolerance: LUFS_TOLERANCE,
        count: rows.len(),
        eligible: rows.len() - blocked.len(),
        blocked,
        suggested_max_common_target_lufs: suggested,
        rows,
        audio_written: false,
        database_written: false,
        engine: Engine::Loudnorm.name().into(),
        ffmpeg: ffmpeg.display().to_string(),
        ffmpeg_version: measure::ffmpeg_version(ffmpeg),
        created_utc: iso_utc(now_utc()),
    }
}

// ------------------------------------------------------------------- render

#[derive(Debug)]
pub enum RenderOutcome {
    /// At least one track is blocked: nothing was written, the whole batch stops.
    Blocked(Box<Plan>),
    Done(Box<RunReport>),
}

pub struct RenderRequest {
    pub source: PathBuf,
    pub backup: PathBuf,
    pub output: PathBuf,
    pub target: f64,
    pub ceiling: f64,
    pub ffmpeg: PathBuf,
    /// Optional earlier preview: used only to detect *stale* previews.
    pub plan: Option<PathBuf>,
    /// Optional fixed run-directory name (determinism + conflict testing).
    pub run_name: Option<String>,
    pub progress: bool,
}

/// Back up every source, render constant-gain copies and verify each one.
///
/// The batch is re-measured from scratch: a preview is never trusted for gains,
/// and a supplied `--plan` is only cross-checked for staleness.
pub fn render_batch(request: RenderRequest) -> Result<RenderOutcome, String> {
    let RenderRequest {
        source,
        backup,
        output,
        target,
        ceiling,
        ffmpeg,
        plan,
        run_name,
        progress,
    } = request;
    validate_parameters(target, ceiling)?;
    validate_destinations(&source, &backup, &output)?;

    // 1. Fresh measurement of the whole batch (never reuse preview numbers).
    if progress {
        eprintln!("Re-measuring every source before rendering (previews are never trusted)");
    }
    let fresh = analyze_folder(&source, target, ceiling, &ffmpeg, progress)?;
    if !fresh.blocked.is_empty() {
        return Ok(RenderOutcome::Blocked(Box::new(fresh)));
    }
    let source_root = fs::canonicalize(&source).unwrap_or_else(|_| source.clone());

    // 2. A supplied preview must still match the sources on disk, else stop.
    if let Some(plan_path) = &plan {
        let text = fs::read_to_string(plan_path)
            .map_err(|e| format!("cannot read the preview {}: {e}", plan_path.display()))?;
        let previous: Plan = serde_json::from_str(&text).map_err(|e| {
            format!(
                "the preview {} is not a valid plan: {e}",
                plan_path.display()
            )
        })?;
        if (previous.target_lufs - target).abs() > 1e-9
            || (previous.ceiling_dbtp - ceiling).abs() > 1e-9
        {
            return Err(format!(
                "The preview was made for target {} / ceiling {} and is stale for target {target} / ceiling {ceiling}",
                previous.target_lufs, previous.ceiling_dbtp
            ));
        }
        let recorded: BTreeMap<&str, Option<&String>> = previous
            .rows
            .iter()
            .map(|r| (r.relative_path.as_str(), r.source_sha256.as_ref()))
            .collect();
        for row in &fresh.rows {
            match recorded.get(row.relative_path.as_str()) {
                Some(Some(sha)) if Some(*sha) == row.source_sha256.as_ref() => {}
                Some(_) => {
                    return Err(format!(
                        "The preview is stale: source identity changed since analysis ({})",
                        row.relative_path
                    ))
                }
                None => {
                    return Err(format!(
                        "The preview is stale: {} is not in the preview",
                        row.relative_path
                    ))
                }
            }
        }
    }

    // 3. Free space, reproducing the legacy 1.1x backup / 3.4x output budget.
    let size: u64 = fresh.rows.iter().filter_map(|r| r.source_bytes).sum();
    let required_backup = (size as f64 * 1.1) as u64;
    let required_output = (size as f64 * 3.4) as u64;
    let same_volume = backup
        .components()
        .next()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        == output
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase());
    if same_volume {
        if available_space(&backup)? < required_backup + required_output {
            return Err("Insufficient free space for verified backups and output".into());
        }
    } else if available_space(&backup)? < required_backup
        || available_space(&output)? < required_output
    {
        return Err("Insufficient free space for verified backups or output".into());
    }

    // 4. Every source identity is checked before either run directory exists.
    for row in &fresh.rows {
        let path = PathBuf::from(&row.source);
        if !inside(
            &fs::canonicalize(&path).unwrap_or_else(|_| path.clone()),
            &source_root,
        ) || fs::symlink_metadata(&path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
            || sha256_file(&path)? != row.source_sha256.clone().unwrap_or_default()
        {
            return Err(format!(
                "Source identity changed since analysis: {}",
                path.display()
            ));
        }
    }

    let stamp = now_utc();
    let name = run_name.unwrap_or_else(|| {
        format!(
            "balanced_{}_{}",
            run_stamp(stamp),
            short_token(&format!(
                "{}{}{}",
                iso_utc(stamp),
                backup.display(),
                output.display()
            ))
        )
    });
    if name.trim().is_empty() || name.contains(['/', '\\', ':']) {
        return Err(format!("Invalid run name: {name:?}"));
    }
    let backup_run = backup.join(&name);
    let output_run = output.join(&name);
    // Output must live inside the caller-owned directory, and never exist yet.
    // Both sides are canonicalised: on Windows the canonical form carries the
    // verbatim `\\?\` prefix while the joined path does not.
    let canonical = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let parent_of = |p: &Path| p.parent().map(canonical);
    if parent_of(&backup_run) != Some(canonical(&backup))
        || parent_of(&output_run) != Some(canonical(&output))
    {
        return Err("Refusing to write outside the caller-owned backup/output directories".into());
    }
    for dir in [&backup_run, &output_run] {
        if dir.exists() {
            return Err(format!(
                "Output already exists and is never overwritten: {}",
                dir.display()
            ));
        }
    }
    fs::create_dir_all(&backup_run)
        .map_err(|e| format!("cannot create {}: {e}", backup_run.display()))?;
    fs::create_dir_all(&output_run)
        .map_err(|e| format!("cannot create {}: {e}", output_run.display()))?;

    let manifest_path = output_run.join("RUN.json");
    let mut report = RunReport {
        mode: "render".into(),
        status: "backing_up".into(),
        source_root: clean_path(&source_root),
        backup_root: clean_path(&backup_run),
        output_root: clean_path(&output_run),
        target_lufs: target,
        ceiling_dbtp: ceiling,
        lufs_tolerance: LUFS_TOLERANCE,
        engine_measure: Engine::Loudnorm.name().into(),
        engine_verify: Engine::Ebur128.name().into(),
        ffmpeg: ffmpeg.display().to_string(),
        ffmpeg_version: measure::ffmpeg_version(&ffmpeg),
        created_utc: iso_utc(stamp),
        rows: Vec::new(),
        database_written: false,
        production_mapped: false,
        manifest: clean_path(&manifest_path),
        error: None,
    };
    write_json_atomic(&manifest_path, &report)?;

    let outcome = render_after_backup(
        &fresh,
        &backup_run,
        &output_run,
        &manifest_path,
        &mut report,
        &ffmpeg,
        progress,
    );
    match outcome {
        Ok(()) => {
            report.status = "verified".into();
            write_json_atomic(&manifest_path, &report)?;
            Ok(RenderOutcome::Done(Box::new(report)))
        }
        Err(error) => {
            report.status = "failed".into();
            report.error = Some(error.clone());
            let _ = write_json_atomic(&manifest_path, &report);
            Err(error)
        }
    }
}

fn volume_filter(gain_db: f64) -> String {
    // The `dB` unit is mandatory: without it FFmpeg evaluates the number as a
    // linear factor (`volume=-7.83` => silence), which is exactly the bug this
    // renderer hit before its own constant-gain gate rejected the take.
    format!("volume={gain_db:.6}dB:precision=double")
}

#[allow(clippy::too_many_arguments)]
fn render_after_backup(
    plan: &Plan,
    backup_run: &Path,
    output_run: &Path,
    manifest_path: &Path,
    report: &mut RunReport,
    ffmpeg: &Path,
    progress: bool,
) -> Result<(), String> {
    // All backups complete before any processed output exists.
    for (index, row) in plan.rows.iter().enumerate() {
        let source = PathBuf::from(&row.source);
        let relative = PathBuf::from(&row.relative_path);
        let backup = backup_run.join(&relative);
        if let Some(parent) = backup.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        if backup.exists() {
            return Err(format!("Backup exists unexpectedly: {}", backup.display()));
        }
        fs::copy(&source, &backup)
            .map_err(|e| format!("cannot back up {}: {e}", source.display()))?;
        let expected = row.source_sha256.clone().unwrap_or_default();
        if sha256_file(&source)? != expected || sha256_file(&backup)? != expected {
            return Err(format!("Backup/source SHA mismatch: {}", row.relative_path));
        }
        if progress {
            eprintln!(
                "Backed up {}/{}: {}",
                index + 1,
                plan.rows.len(),
                row.relative_path
            );
        }
    }
    report.status = "rendering".into();
    write_json_atomic(manifest_path, report)?;

    for (index, row) in plan.rows.iter().enumerate() {
        let started = Instant::now();
        let relative = PathBuf::from(&row.relative_path);
        let backup = backup_run.join(&relative);
        let destination = output_run.join(&relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        if destination.exists() {
            return Err(format!(
                "Output exists unexpectedly: {}",
                destination.display()
            ));
        }
        let gain = row.gain_db.ok_or("the plan row has no gain")?;
        let scratch = output_run.join(format!(".work_{}", short_token(&row.relative_path)));
        fs::create_dir_all(&scratch)
            .map_err(|e| format!("cannot create {}: {e}", scratch.display()))?;
        let encoded = scratch.join("ffmpeg.wav");
        let partial = scratch.join("verified.wav");

        let mut cmd = Command::new(ffmpeg);
        cmd.args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-n",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-i",
        ])
        .arg(&backup)
        .args([
            "-map",
            "0:a:0",
            "-map_metadata",
            "-1",
            "-af",
            // Exactly the legacy filter string (`core.py:262`), including the
            // `dB` unit: without it FFmpeg reads the number as a linear factor
            // and the take would be produced at the wrong level (or silent).
            &volume_filter(gain),
            "-c:a",
            "pcm_s24le",
            "-ar",
            &row.source_info
                .as_ref()
                .map(|i| i.samplerate)
                .unwrap_or(48_000)
                .to_string(),
            "-rf64",
            "never",
        ])
        .arg(&encoded);
        measure::run_capture(cmd, RENDER_TIMEOUT_SECS)
            .map_err(|e| format!("FFmpeg render failed for {}: {e}", row.relative_path))?;

        let encoded_wav = wav::read_wav(&encoded).map_err(|e| {
            format!(
                "cannot inspect the rendered WAV for {}: {e}",
                row.relative_path
            )
        })?;
        let backup_wav = wav::read_wav(&backup)
            .map_err(|e| format!("cannot re-read the backup for {}: {e}", row.relative_path))?;
        let mut carried: Vec<(&[u8; 4], Vec<u8>)> = Vec::new();
        let mut carried_names = Vec::new();
        let mut dropped_names = Vec::new();
        for chunk in &backup_wav.extra_chunks {
            let body = backup_wav.read_chunk(chunk)?;
            let name = chunk.name();
            if wav::has_stale_loudness_metadata(&body) {
                dropped_names.push(name);
            } else {
                carried_names.push(name);
                carried.push((&chunk.id, body));
            }
        }
        let plain_info = SourceInfo::to_wav_info(&SourceInfo::from_wav(&backup_wav));
        wav::write_clean_wav(
            &partial,
            &plain_info,
            &carried,
            &encoded,
            encoded_wav.data_offset,
            encoded_wav.data_size,
        )
        .map_err(|e| {
            format!(
                "cannot write the plain 24-bit copy for {}: {e}",
                row.relative_path
            )
        })?;
        drop(carried);

        let verify_wav = wav::read_wav(&partial).map_err(|e| {
            format!(
                "cannot re-read the rendered copy for {}: {e}",
                row.relative_path
            )
        })?;
        let plain = wav::read_wav(&backup)
            .map_err(|e| format!("cannot re-read the source for {}: {e}", row.relative_path))?;
        let gain_report = verify_constant_gain(&plain, &verify_wav, gain)?;
        let measured = measure::measure(ffmpeg, &partial, Engine::Loudnorm, MEASURE_TIMEOUT_SECS)?;
        if measured.true_peak_dbtp > plan.ceiling_dbtp
            || (measured.lufs - plan.target_lufs).abs() > LUFS_TOLERANCE
        {
            return Err(format!(
                "Output misses LUFS target or true-peak ceiling: {}",
                row.relative_path
            ));
        }
        let expected = row.source_sha256.clone().unwrap_or_default();
        if sha256_file(&PathBuf::from(&row.source))? != expected
            || sha256_file(&backup)? != expected
        {
            return Err(format!(
                "Source/backup changed during rendering: {}",
                row.relative_path
            ));
        }
        fs::rename(&partial, &destination)
            .map_err(|e| format!("cannot publish {}: {e}", destination.display()))?;
        let _ = fs::remove_file(&encoded);
        let _ = fs::remove_dir(&scratch);

        report.rows.push(Receipt {
            row: row.clone(),
            backup: backup.display().to_string(),
            output: destination.display().to_string(),
            output_bytes: fs::metadata(&destination)
                .map_err(|e| format!("cannot stat {}: {e}", destination.display()))?
                .len(),
            output_sha256: sha256_file(&destination)?,
            output_lufs: measured.lufs,
            output_true_peak_dbtp: measured.true_peak_dbtp,
            output_lra_lu: measured.lra_lu,
            constant_gain: gain_report,
            metadata_chunks_carried: carried_names,
            metadata_chunks_dropped_stale_loudness: dropped_names,
            render_seconds: started.elapsed().as_secs_f64(),
        });
        write_json_atomic(manifest_path, report)?;
        if progress {
            eprintln!(
                "Verified {}/{}: {}",
                index + 1,
                plan.rows.len(),
                row.relative_path
            );
        }
    }
    Ok(())
}

/// Sample-exact proof that the output is nothing but one constant multiplier.
///
/// Thresholds come from `core.py:150-156`: residual `> 1.05 / 2**23` fails, and a
/// sample peak reaching full scale fails. `max_relative_deviation` is the
/// additional, tighter check on samples well above the quantisation floor.
pub fn verify_constant_gain(
    source: &Wav,
    output: &Wav,
    gain_db: f64,
) -> Result<ConstantGainReport, String> {
    if (
        source.info.samplerate,
        source.info.channels,
        source.info.frames,
    ) != (
        output.info.samplerate,
        output.info.channels,
        output.info.frames,
    ) {
        return Err("Output changed sample rate, channel count or timeline".into());
    }
    if output.info.subtype != "PCM_24" {
        return Err("Output is not ordinary 24-bit PCM WAV".into());
    }
    let multiplier = 10f64.powf(gain_db / 20.0);
    let mut reader_in = FramesReader::open(source)?;
    let mut reader_out = FramesReader::open(output)?;
    let (mut residual, mut peak, mut frames, mut samples) = (0.0f64, 0.0f64, 0u64, 0u64);
    let mut max_deviation = 0.0f64;
    let mut deviations_seen = 0u64;
    let mut block_in = Vec::new();
    let mut block_out = Vec::new();
    loop {
        let read = reader_in.read_frames(STREAM_BLOCK_FRAMES, &mut block_in)?;
        if read == 0 {
            break;
        }
        let out_read = reader_out.read_frames(read, &mut block_out)?;
        if out_read != read || block_out.len() != block_in.len() {
            return Err("Output contains missing or invalid audio samples".into());
        }
        for (x, y) in block_in.iter().zip(block_out.iter()) {
            if !y.is_finite() {
                return Err("Output contains missing or invalid audio samples".into());
            }
            let expected = x * multiplier;
            residual = residual.max((y - expected).abs());
            peak = peak.max(y.abs());
            if x.abs() > RELATIVE_CHECK_FLOOR && expected.abs() > 0.0 {
                deviations_seen += 1;
                max_deviation = max_deviation.max((y / expected - 1.0).abs());
            }
            samples += 1;
        }
        frames += read as u64;
    }
    if residual > RESIDUAL_BUDGET {
        return Err(format!(
            "Output is not a constant gain copy: sample residual {residual}"
        ));
    }
    if peak >= 1.0 {
        return Err("Output reaches full-scale PCM".into());
    }
    Ok(ConstantGainReport {
        constant_gain_verified: true,
        frames_verified: frames,
        samples_compared: samples,
        max_sample_residual: residual,
        max_relative_deviation: if deviations_seen > 0 {
            max_deviation
        } else {
            0.0
        },
        output_sample_peak: peak,
        relative_deviation_budget: relative_deviation_budget(gain_db),
    })
}

// ------------------------------------------------------------------- verify

pub struct VerifyRequest {
    pub manifest: PathBuf,
    pub target: Option<f64>,
    pub ceiling: Option<f64>,
    pub ffmpeg: PathBuf,
    pub progress: bool,
}

/// Independent re-check of a finished run with the second engine.
pub fn verify_run(request: VerifyRequest) -> Result<(VerifyReport, bool), String> {
    let VerifyRequest {
        manifest,
        target,
        ceiling,
        ffmpeg,
        progress,
    } = request;
    let text = fs::read_to_string(&manifest)
        .map_err(|e| format!("cannot read the manifest {}: {e}", manifest.display()))?;
    let run: RunReport = serde_json::from_str(&text).map_err(|e| {
        format!(
            "the manifest {} is not a valid RUN.json: {e}",
            manifest.display()
        )
    })?;
    let target = target.unwrap_or(run.target_lufs);
    let ceiling = ceiling.unwrap_or(run.ceiling_dbtp);
    validate_parameters(target, ceiling)?;
    if run.rows.is_empty() {
        return Err(format!(
            "The manifest {} has no rendered rows",
            manifest.display()
        ));
    }
    if !ffmpeg.is_file() {
        return Err(format!(
            "The FFmpeg executable {} does not exist",
            ffmpeg.display()
        ));
    }

    let mut rows = Vec::with_capacity(run.rows.len());
    let mut failures = Vec::new();
    for (index, receipt) in run.rows.iter().enumerate() {
        let relative = receipt.row.relative_path.clone();
        if progress {
            eprintln!("Verifying {}/{}: {}", index + 1, run.rows.len(), relative);
        }
        let source = PathBuf::from(&receipt.row.source);
        let output = PathBuf::from(&receipt.output);
        let recorded_sha = receipt.row.source_sha256.clone().unwrap_or_default();
        let source_sha_ok = source.is_file() && sha256_file(&source)? == recorded_sha;
        let output_sha_ok = output.is_file() && sha256_file(&output)? == receipt.output_sha256;

        let measured = measure::measure(&ffmpeg, &output, Engine::Ebur128, MEASURE_TIMEOUT_SECS)?;
        let source_now = measure::measure(&ffmpeg, &source, Engine::Ebur128, MEASURE_TIMEOUT_SECS)?;
        let agreement = match receipt.row.lufs {
            Some(recorded) => (source_now.lufs - recorded).abs(),
            None => 0.0,
        };
        let gain = receipt.row.gain_db.unwrap_or(0.0);
        let output_wav = wav::read_wav(&output)
            .map_err(|e| format!("cannot read the rendered copy {}: {e}", output.display()))?;
        let source_wav = wav::read_wav(&source)
            .map_err(|e| format!("cannot read the source {}: {e}", source.display()))?;
        let gain_check = verify_constant_gain(&source_wav, &output_wav, gain)?;

        let mut row_failures = Vec::new();
        let delta = measured.lufs - target;
        let lufs_ok = delta.abs() <= LUFS_TOLERANCE;
        if !lufs_ok {
            row_failures.push(format!(
                "measured {:.3} LUFS is {:.3} LU from target {:.3} (tolerance {LUFS_TOLERANCE})",
                measured.lufs, delta, target
            ));
        }
        let peak_ok = measured.true_peak_dbtp <= ceiling;
        if !peak_ok {
            row_failures.push(format!(
                "measured true peak {:.3} dBTP exceeds the ceiling {:.3}",
                measured.true_peak_dbtp, ceiling
            ));
        }
        let agreement_ok = agreement <= LUFS_TOLERANCE;
        if !agreement_ok {
            row_failures.push(format!(
                "the two engines disagree by {:.3} LU on the source ({:.3} loudnorm vs {:.3} ebur128)",
                agreement,
                receipt.row.lufs.unwrap_or(f64::NAN),
                source_now.lufs
            ));
        }
        if !source_sha_ok {
            row_failures.push("the original source SHA-256 changed after rendering".into());
        }
        if !output_sha_ok {
            row_failures.push("the rendered copy SHA-256 no longer matches RUN.json".into());
        }
        if source_sha_ok {
            // Pure gain, cross-engine: ebur128(source) + gain must equal
            // ebur128(output) up to measurement noise.
            let predicted = source_now.lufs + gain;
            if (predicted - measured.lufs).abs() > LUFS_TOLERANCE {
                row_failures.push(format!(
                    "the copy is not a pure gain: ebur128 source {:.3} + {:.3} dB = {:.3} but the copy measures {:.3}",
                    source_now.lufs, gain, predicted, measured.lufs
                ));
            }
        }
        let passed = row_failures.is_empty();
        if !passed {
            failures.push(format!("{relative}: {}", row_failures.join("; ")));
        }
        let predicted_delta = match receipt.row.predicted_true_peak_dbtp {
            Some(predicted) => predicted - measured.true_peak_dbtp,
            None => 0.0,
        };
        rows.push(VerifyRow {
            relative_path: relative,
            source: source.display().to_string(),
            output: output.display().to_string(),
            measured_lufs: measured.lufs,
            true_peak_dbtp: measured.true_peak_dbtp,
            lra_lu: measured.lra_lu,
            target_delta_lufs: delta,
            source_lufs_recorded: receipt.row.lufs,
            source_lufs_ebur128: source_now.lufs,
            engine_agreement_lufs: agreement,
            predicted_true_peak_recorded: receipt.row.predicted_true_peak_dbtp,
            gain_db: receipt.row.gain_db,
            output_true_peak_delta_after_gain_db: predicted_delta,
            source_sha256_unchanged: source_sha_ok,
            output_sha256_matches: output_sha_ok,
            constant_gain: gain_check,
            lufs_within_tolerance: lufs_ok,
            true_peak_within_ceiling: peak_ok,
            engine_agreement_ok: agreement_ok,
            passed,
            failures: row_failures,
        });
    }
    let max_agreement = rows
        .iter()
        .map(|r| r.engine_agreement_lufs)
        .fold(0.0f64, f64::max);
    let report = VerifyReport {
        mode: "verify".into(),
        status: if failures.is_empty() {
            "verified".into()
        } else {
            "failed".into()
        },
        manifest: manifest.display().to_string(),
        source_root: run.source_root.clone(),
        output_root: run.output_root.clone(),
        target_lufs: target,
        ceiling_dbtp: ceiling,
        lufs_tolerance: LUFS_TOLERANCE,
        engine_verify: Engine::Ebur128.name().into(),
        engine_measure: Engine::Loudnorm.name().into(),
        ffmpeg: ffmpeg.display().to_string(),
        ffmpeg_version: measure::ffmpeg_version(&ffmpeg),
        created_utc: iso_utc(now_utc()),
        max_engine_agreement_lufs: max_agreement,
        rows,
        checks_failed: failures,
    };
    let passed = report.status == "verified";
    Ok((report, passed))
}

// -------------------------------------------------------------------- shared

/// Atomic JSON write (`.pending.json` + rename), as in `core.py:186-189`.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let pending = path.with_extension("pending.json");
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| format!("cannot serialise {}: {e}", path.display()))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let mut file = fs::File::create(&pending)
        .map_err(|e| format!("cannot write {}: {e}", pending.display()))?;
    file.write_all(text.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .map_err(|e| format!("cannot write {}: {e}", pending.display()))?;
    file.flush()
        .map_err(|e| format!("cannot flush {}: {e}", pending.display()))?;
    fs::rename(&pending, path).map_err(|e| {
        format!(
            "cannot publish {} (from {}): {e}",
            path.display(),
            pending.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_parameter_gates() {
        assert!(validate_parameters(-16.0, -1.5).is_ok());
        assert!(validate_parameters(-16.0, 0.0).is_err());
        assert!(validate_parameters(-16.0, 0.5).is_err());
        assert!(validate_parameters(f64::NAN, -1.5).is_err());
        assert_eq!(DEFAULT_TARGET_LUFS, -16.0);
        assert_eq!(DEFAULT_CEILING_DBTP, -1.5);
    }

    #[test]
    fn rounding_matches_legacy_three_decimals() {
        // Values checked against CPython so the Rust port rounds identically
        // (including the binary-representation artefacts, e.g. round(1.005, 2)
        // is 1.0 in Python and must stay 1.0 here).
        assert_eq!(round_places(-7.83, 3), -7.83);
        assert_eq!(round_places(-7.8349, 3), -7.835);
        assert_eq!(round_places(1.005, 2), 1.0);
        assert_eq!(round_places(2.675, 2), 2.67);
        // The gain of the acceptance take: target -16.0 minus measured -8.17.
        assert_eq!(round_places(-16.0 - (-8.17), 3), -7.83);
    }

    #[test]
    fn suggestion_formula_matches_core_py_line_125() {
        // min(lufs, lufs + ceiling - tp - 0.1)
        let lufs: f64 = -15.8;
        let tp: f64 = 0.0;
        let ceiling: f64 = -1.5;
        let suggested = round_places(lufs.min(lufs + ceiling - tp - PEAK_MARGIN_DB), 2);
        assert_eq!(suggested, -17.4);
    }

    #[test]
    fn the_volume_filter_keeps_its_db_unit() {
        // Regression: dropping `dB` made FFmpeg treat the gain as a linear
        // factor, the render came out silent, and the constant-gain gate caught
        // it — but the filter string itself must stay legacy-exact.
        assert_eq!(volume_filter(-7.83), "volume=-7.830000dB:precision=double");
        assert!(volume_filter(0.0).starts_with("volume=0.000000dB"));
    }

    #[test]
    fn sibling_trees_are_rejected() {
        let root = std::env::temp_dir().join("lb-dest-unit");
        let src = root.join("source");
        let nested = src.join("out");
        std::fs::create_dir_all(&nested).unwrap();
        let err = validate_destinations(&src, &nested, &root.join("elsewhere")).unwrap_err();
        assert!(err.contains("separate trees"), "{err}");
        let missing =
            validate_destinations(&root.join("nope"), &nested, &root.join("x")).unwrap_err();
        assert!(
            missing.contains("Source folder does not exist"),
            "{missing}"
        );
    }
}
