//! HuaiDJBeatgrid —— Beatgrid/ANLZ 只读 CLI（P6）。
//!
//! 用法（所有子命令都只读输入；只有 `--out/--plan/--dump` 指定的路径会被写出）：
//!
//! ```text
//! HuaiDJBeatgrid probe --anlz <文件|目录> [--out r.json]
//! HuaiDJBeatgrid scan --share <rekordbox share 目录|USBANLZ> [--limit N] [--include-2ex] [--out store.json]
//! HuaiDJBeatgrid claims --share <share> --inventory <inventory-active.json> [--out claims.json]
//! HuaiDJBeatgrid compare --share <share> --inventory <inv.json> [--limit N] [--min-seconds S]
//!                       [--max-seconds S] [--stratum] [--out compare.json] [--plan plan.json]
//! HuaiDJBeatgrid analyze --audio <file> [--max-seconds S] [--out r.json]
//! HuaiDJBeatgrid fingerprint --share <share> [--hash] [--out manifest.json]
//! HuaiDJBeatgrid fingerprint-diff --before a.json --after b.json [--out diff.json]
//! HuaiDJBeatgrid selftest
//! ```
//!
//! 写保护：`--out` 等输出路径若落在分析库/share 树内会被拒绝；工具永不写 ANLZ/master.db/媒体。

use anyhow::{bail, Context, Result};
use huaidj_beatgrid::anlz::{self, AnlzFile};
use huaidj_beatgrid::compare::{self, TrackComparison};
use huaidj_beatgrid::fingerprint::{self, Manifest};
use huaidj_beatgrid::plan::{self, MissingAnalysis};
use huaidj_beatgrid::tempo::{self, TempoOptions};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

const TOOL: &str = "HuaiDJBeatgrid";

fn usage() -> String {
    [
        "HuaiDJBeatgrid — rekordbox Beatgrid/ANLZ 只读工具（P6）",
        "",
        "用法：",
        "  HuaiDJBeatgrid probe --anlz <文件|目录> [--out r.json]",
        "      解析单个 ANLZ 文件或一个曲目分析目录（.DAT/.EXT/.2EX），输出 BPM/拍格/Cue 摘要。",
        "  HuaiDJBeatgrid scan --share <share|USBANLZ> [--limit N] [--include-2ex] [--out store.json]",
        "      整库只读盘点：目录数、文件数、有拍格/有 Cue 的曲目数、BPM 分布。",
        "  HuaiDJBeatgrid claims --share <share> --inventory <inventory.json> [--out claims.json]",
        "      用库导出 JSON 的 analysis_path 逐条核对分析文件是否存在（缺失 = 待生成分析候选）。",
        "  HuaiDJBeatgrid compare --share <share> --inventory <inv.json> [选项]",
        "      --limit <N>           对比前 N 首（按 UUID 升序，可复现）",
        "      --min-seconds <S>     只取库内拍格跨度 >= S 秒的曲目（默认 120）",
        "      --ext <wav,mp3,...>   只取这些扩展名的媒体",
        "      --max-seconds <S>     每首最多解码 S 秒（默认全曲）",
        "      --stratum             追加 stratum-dsp 独立 BPM 对照（限长 120s）",
        "      --out <compare.json>  逐曲表 + 误差分布",
        "      --plan <plan.json>    额外输出 dry-run 建议计划（不含任何写入动作）",
        "  HuaiDJBeatgrid analyze --audio <file> [--max-seconds S] [--out r.json]",
        "      只做自算拍格（不需要 ANLZ）。",
        "  HuaiDJBeatgrid fingerprint --share <share> [--hash] [--out manifest.json]",
        "  HuaiDJBeatgrid fingerprint-diff --before a.json --after b.json [--out diff.json]",
        "      只读自证：跑读操作前后各取一次指纹清单，diff 为空即为未改动。",
        "  HuaiDJBeatgrid selftest",
        "",
        "只读承诺：不生成/不覆盖任何 ANLZ、数据库或媒体文件；输出只写到 --out/--plan 指定路径。",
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

fn write_json(out: Option<&str>, value: &Value, share_root: Option<&Path>) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    match out {
        None => {
            println!("{text}");
            Ok(())
        }
        Some(p) => {
            let path = PathBuf::from(p);
            guard_output_path(&path, share_root)?;
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("创建输出目录 {}", parent.display()))?;
                }
            }
            std::fs::write(&path, text).with_context(|| format!("写出 {}", path.display()))?;
            eprintln!("{TOOL}: wrote {}", path.display());
            Ok(())
        }
    }
}

/// 写保护：不允许把输出写进分析库/share 树，也不允许写出 ANLZ* 文件名。
fn guard_output_path(path: &Path, share_root: Option<&Path>) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_uppercase();
    if name.starts_with("ANLZ") {
        bail!("拒绝写出 ANLZ* 文件名（只读承诺）：{}", path.display());
    }
    if let Some(root) = share_root {
        let p = normalize(path);
        let r = normalize(root);
        if p.starts_with(&r) {
            bail!(
                "拒绝把输出写进 rekordbox share/分析库目录（只读承诺）：{}",
                path.display()
            );
        }
    }
    Ok(())
}

fn normalize(p: &Path) -> String {
    p.canonicalize()
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{TOOL}: error: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn run(args: &[String]) -> Result<i32> {
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        println!("{}", usage());
        return Ok(2);
    };
    match cmd {
        "probe" => cmd_probe(args),
        "scan" => cmd_scan(args),
        "claims" => cmd_claims(args),
        "compare" => cmd_compare(args),
        "analyze" => cmd_analyze(args),
        "fingerprint" => cmd_fingerprint(args),
        "fingerprint-diff" => cmd_fingerprint_diff(args),
        "selftest" => cmd_selftest(),
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            Ok(0)
        }
        other => {
            eprintln!("{TOOL}: 未知子命令 {other}\n");
            println!("{}", usage());
            Ok(2)
        }
    }
}

// ---------------------------------------------------------------- probe

fn cmd_probe(args: &[String]) -> Result<i32> {
    let Some(input) = arg_value(args, "--anlz") else {
        bail!("probe 需要 --anlz <文件|目录>");
    };
    let path = PathBuf::from(&input);
    let (files, errors) = if path.is_dir() {
        anlz::parse_track_dir(&path)?
    } else {
        (vec![anlz::parse_anlz_file(&path)?], Vec::new())
    };
    let report = json!({
        "schema": "mixtape.beatgrid.anlz-probe.v1",
        "tool": TOOL,
        "input": path.to_string_lossy().replace('\\', "/"),
        "files": files,
        "errors": errors.into_iter().map(|(n, e)| json!({"file": n, "error": e})).collect::<Vec<_>>(),
    });
    write_json(arg_value(args, "--out").as_deref(), &report, None)?;
    Ok(0)
}

// ---------------------------------------------------------------- scan

fn cmd_scan(args: &[String]) -> Result<i32> {
    let Some(share) = arg_value(args, "--share") else {
        bail!("scan 需要 --share <share|USBANLZ>");
    };
    let share = PathBuf::from(&share);
    let root = anlz::anlz_root_from_share(&share);
    let limit: Option<usize> = arg_value(args, "--limit").and_then(|v| v.parse().ok());
    let include_2ex = has_flag(args, "--include-2ex");

    let tracked = anlz::list_track_dirs(&root)?;
    let total_dirs = tracked.len();
    let mut entries = Vec::new();
    let mut parse_errors = Vec::new();
    let mut file_kind_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut tracks_with_pqtz = 0usize;
    let mut tracks_with_pqt2 = 0usize;
    let mut tracks_with_cues = 0usize;
    let mut bpm_hist: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_bytes = 0u64;
    let scan_start = Instant::now();

    for t in tracked.iter().take(limit.unwrap_or(usize::MAX)) {
        let dir = PathBuf::from(&t.dir);
        let mut per_file = Vec::new();
        let mut agg = json!({});
        let mut memory_cues = 0usize;
        let mut hot_cues = 0usize;
        let mut has_pqtz = false;
        let mut has_pqt2 = false;
        for file_name in &t.files {
            let ext = file_name.rsplit('.').next().unwrap_or("").to_ascii_uppercase();
            if ext == "2EX" && !include_2ex {
                continue;
            }
            let path = dir.join(file_name);
            total_bytes += std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            match anlz::parse_anlz_file(&path) {
                Ok(info) => {
                    *file_kind_counts.entry(ext.clone()).or_insert(0) += 1;
                    for s in &info.sections {
                        if s == "PQTZ" {
                            has_pqtz = true;
                        }
                        if s == "PQT2" {
                            has_pqt2 = true;
                        }
                    }
                    // Cue 统计：优先 PCO2（扩展），否则 PCOB。
                    for l in &info.cue_lists {
                        let is_ext = l.section == "PCO2";
                        let count = l.cue_count;
                        if l.list == "memory" {
                            if is_ext || memory_cues == 0 {
                                memory_cues = memory_cues.max(count);
                            }
                        } else if l.list == "hot" && (is_ext || hot_cues == 0) {
                            hot_cues = hot_cues.max(count);
                        }
                    }
                    per_file.push(info);
                }
                Err(e) => parse_errors.push(json!({
                    "dir": t.dir,
                    "file": file_name,
                    "error": format!("{e:#}"),
                })),
            }
        }
        if has_pqtz {
            tracks_with_pqtz += 1;
        }
        if has_pqt2 {
            tracks_with_pqt2 += 1;
        }
        if memory_cues + hot_cues > 0 {
            tracks_with_cues += 1;
        }
        let grid = per_file.iter().find_map(|f| f.beat_grid.as_ref());
        if let Some(g) = grid {
            if g.beat_count > 0 {
                let bucket = format!("{}", (g.bpm_median.round() as i64 / 10) * 10);
                *bpm_hist.entry(bucket).or_insert(0) += 1;
            }
            agg = json!({
                "bpm": g.bpm_median,
                "beat_count": g.beat_count,
                "first_beat_ms": g.first_beat_ms,
                "last_beat_ms": g.last_beat_ms,
                "constant_tempo": g.constant_tempo,
            });
        }
        entries.push(json!({
            "uuid": t.uuid,
            "dir": t.dir,
            "files": t.files,
            "beat_grid": agg,
            "memory_cues": memory_cues,
            "hot_cues": hot_cues,
            "has_pqtz": has_pqtz,
            "has_pqt2": has_pqt2,
            "analysis_path": per_file.iter().find_map(|f| f.analysis_path.clone()),
        }));
    }

    let report = json!({
        "schema": "mixtape.beatgrid.anlz-scan.v1",
        "tool": TOOL,
        "anlz_root": root.to_string_lossy().replace('\\', "/"),
        "scanned_dirs": entries.len(),
        "total_dirs": total_dirs,
        "file_kind_counts": file_kind_counts,
        "tracks_with_pqtz": tracks_with_pqtz,
        "tracks_with_pqt2": tracks_with_pqt2,
        "tracks_with_cues": tracks_with_cues,
        "bpm_histogram_10bpm": bpm_hist,
        "bytes_read": total_bytes,
        "elapsed_ms": scan_start.elapsed().as_millis(),
        "parse_errors": parse_errors,
        "tracks": entries,
    });
    write_json(arg_value(args, "--out").as_deref(), &report, Some(&share))?;
    Ok(0)
}

// ---------------------------------------------------------------- claims

/// 从库导出 JSON（mixtape 的 inventory）里取每条曲目的 (uuid, media_path, title, analysis_path)。
fn read_inventory(path: &Path) -> Result<Vec<InvEntry>> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("读取 inventory {}", path.display()))?;
    let v: Value = serde_json::from_str(&raw).context("inventory 不是合法 JSON")?;
    let objs = v
        .get("objects")
        .and_then(|o| o.as_array())
        .context("inventory 缺少 objects 数组")?;
    let mut out = Vec::with_capacity(objs.len());
    for o in objs {
        let input = o.get("input").unwrap_or(o);
        let uuid = input
            .get("historical_uuid")
            .or_else(|| o.get("current_uuid"))
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let media = input
            .get("canonical_file_path")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
        let title = input
            .get("library_protected")
            .and_then(|lp| lp.get("title"))
            .filter(|t| t.get("observed").and_then(|o| o.as_bool()).unwrap_or(false))
            .and_then(|t| t.get("value"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
        let analysis_path = input
            .get("source_assertions")
            .and_then(|sa| sa.get("analysis_path"))
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        if uuid.is_empty() && media.is_empty() {
            continue;
        }
        out.push(InvEntry {
            uuid,
            media_path: media,
            title,
            analysis_path,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone)]
struct InvEntry {
    uuid: String,
    media_path: String,
    title: Option<String>,
    analysis_path: Option<String>,
}

/// `/PIONEER/USBANLZ/abc/def/ANLZ0000.DAT`（相对 share）→ 实际路径。
fn resolve_share_path(share: &Path, rel: &str) -> PathBuf {
    let trimmed = rel.trim_start_matches(['/', '\\']).replace('\\', "/");
    share.join(trimmed.replace('/', std::path::MAIN_SEPARATOR_STR))
}

fn cmd_claims(args: &[String]) -> Result<i32> {
    let share = PathBuf::from(arg_value(args, "--share").context("claims 需要 --share")?);
    let inv_path = PathBuf::from(arg_value(args, "--inventory").context("claims 需要 --inventory")?);
    let inv = read_inventory(&inv_path)?;
    let mut missing = Vec::new();
    let mut present = 0usize;
    let mut no_claim = 0usize;
    for e in &inv {
        match e.analysis_path.as_ref() {
            None => {
                no_claim += 1;
                missing.push(MissingAnalysis {
                    uuid: e.uuid.clone(),
                    title: e.title.clone(),
                    media_path: e.media_path.clone(),
                    claimed_analysis_path: None,
                    claimed_path_present: None,
                    reason: "no_analysis_path".to_string(),
                    library_beat_count: None,
                });
            }
            Some(rel) => {
                let p = resolve_share_path(&share, rel);
                if p.is_file() {
                    present += 1;
                } else {
                    missing.push(MissingAnalysis {
                        uuid: e.uuid.clone(),
                        title: e.title.clone(),
                        media_path: e.media_path.clone(),
                        claimed_analysis_path: Some(rel.clone()),
                        claimed_path_present: Some(false),
                        reason: "analysis_file_missing".to_string(),
                        library_beat_count: None,
                    });
                }
            }
        }
    }
    let report = json!({
        "schema": "mixtape.beatgrid.analysis-claims.v1",
        "tool": TOOL,
        "share_root": share.to_string_lossy().replace('\\', "/"),
        "inventory": inv_path.to_string_lossy().replace('\\', "/"),
        "records": inv.len(),
        "claimed_present": present,
        "claimed_missing": missing.len(),
        "no_claim": no_claim,
        "missing": missing,
    });
    write_json(arg_value(args, "--out").as_deref(), &report, Some(&share))?;
    Ok(0)
}

// ---------------------------------------------------------------- compare

fn cmd_compare(args: &[String]) -> Result<i32> {
    let share = PathBuf::from(arg_value(args, "--share").context("compare 需要 --share")?);
    let inv_path =
        PathBuf::from(arg_value(args, "--inventory").context("compare 需要 --inventory")?);
    let root = anlz::anlz_root_from_share(&share);
    let limit: usize = arg_value(args, "--limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(12);
    let min_seconds: f64 = arg_value(args, "--min-seconds")
        .and_then(|v| v.parse().ok())
        .unwrap_or(120.0);
    let max_seconds: Option<f64> = arg_value(args, "--max-seconds").and_then(|v| v.parse().ok());
    let exts: Option<Vec<String>> = arg_value(args, "--ext").map(|s| {
        s.split(',')
            .map(|x| x.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|x| !x.is_empty())
            .collect()
    });
    let stratum_on = has_flag(args, "--stratum");
    let tempo_opts = TempoOptions::default();

    let inv = read_inventory(&inv_path)?;
    let mut by_uuid: BTreeMap<String, InvEntry> = BTreeMap::new();
    for e in inv {
        if !e.uuid.is_empty() {
            by_uuid.insert(e.uuid.clone(), e);
        }
    }

    // 遍历全库（UUID 升序，可复现）：选“有拍格 + 媒体在 + 时长足够”的曲目，
    // 同时把“有分析文件但拍格为空”的曲目收进“待生成分析候选”。
    let tracked = anlz::list_track_dirs(&root)?;
    let mut selected: Vec<(String, PathBuf, InvEntry, Vec<AnlzFile>)> = Vec::new();
    let mut no_grid: Vec<MissingAnalysis> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    let mut errors: Vec<Value> = Vec::new();
    let t0 = Instant::now();
    for t in &tracked {
        let dir = PathBuf::from(&t.dir);
        let Some(inv_entry) = by_uuid.get(&t.uuid) else {
            continue;
        };
        if inv_entry.media_path.is_empty() {
            continue;
        }
        if let Some(wanted) = exts.as_ref() {
            let ext = Path::new(&inv_entry.media_path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if !wanted.contains(&ext) {
                continue;
            }
        }
        let (files, file_errors) = match anlz::parse_track_dir(&dir) {
            Ok(v) => v,
            Err(e) => {
                errors.push(json!({"uuid": t.uuid, "stage": "anlz", "error": format!("{e:#}")}));
                continue;
            }
        };
        for (f, e) in file_errors {
            errors.push(json!({"uuid": t.uuid, "stage": "anlz", "file": f, "error": e}));
        }
        let grid = files.iter().find_map(|f| f.beat_grid.as_ref());
        let usable = grid.filter(|bg| bg.beat_count > 0);
        let Some(bg) = usable else {
            no_grid.push(MissingAnalysis {
                uuid: t.uuid.clone(),
                title: inv_entry.title.clone(),
                media_path: inv_entry.media_path.clone(),
                claimed_analysis_path: inv_entry.analysis_path.clone(),
                claimed_path_present: Some(true),
                reason: if grid.is_some() {
                    "empty_beat_grid".to_string()
                } else {
                    "no_beat_grid_section".to_string()
                },
                library_beat_count: grid.map(|g| g.beat_count),
            });
            continue;
        };
        if selected.len() >= limit {
            // 已经选够对比样本；继续扫完只为把 no_grid 列表收全。
            continue;
        }
        let span_s = (bg.last_beat_ms - bg.first_beat_ms) as f64 / 1000.0;
        if span_s < min_seconds {
            skipped.push(json!({"uuid": t.uuid, "reason": "too_short", "span_secs": span_s}));
            continue;
        }
        if !Path::new(&inv_entry.media_path).is_file() {
            skipped.push(json!({
                "uuid": t.uuid,
                "reason": "media_missing",
                "media_path": inv_entry.media_path,
            }));
            continue;
        }
        selected.push((t.uuid.clone(), dir, inv_entry.clone(), files));
    }

    let mut rows: Vec<TrackComparison> = Vec::new();
    let mut dump = Vec::new();
    for (uuid, dir, inv_entry, files) in &selected {
        let media = Path::new(&inv_entry.media_path);
        let t1 = Instant::now();
        match compare::compare_audio_with_anlz(
            media,
            files,
            max_seconds,
            &tempo_opts,
            if stratum_on { Some(120.0) } else { None },
        ) {
            Ok(mut row) => {
                row.uuid = uuid.clone();
                row.title = inv_entry.title.clone();
                row.media_path = Some(inv_entry.media_path.clone());
                eprintln!(
                    "{TOOL}: {:>8}  {} → 自算 {:.3} BPM / 库内 {} ({:.0} ms)",
                    &uuid[..8.min(uuid.len())],
                    Path::new(&inv_entry.media_path)
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy(),
                    row.computed.as_ref().map(|c| c.bpm).unwrap_or(f64::NAN),
                    row.library
                        .as_ref()
                        .map(|l| format!("{:.2}", l.bpm))
                        .unwrap_or_else(|| "n/a".to_string()),
                    t1.elapsed().as_millis()
                );
                dump.push(json!({
                    "uuid": uuid,
                    "dir": dir,
                    "row": row,
                }));
                rows.push(row);
            }
            Err(e) => {
                errors.push(json!({
                    "uuid": uuid,
                    "stage": "compare",
                    "media_path": inv_entry.media_path,
                    "error": format!("{e:#}"),
                }));
            }
        }
    }

    let aggregates = compare::aggregate(&rows);
    let report = json!({
        "schema": "mixtape.beatgrid.compare.v1",
        "tool": TOOL,
        "read_only": true,
        "share_root": share.to_string_lossy().replace('\\', "/"),
        "anlz_root": root.to_string_lossy().replace('\\', "/"),
        "inventory": inv_path.to_string_lossy().replace('\\', "/"),
        "selection": {
            "limit": limit,
            "min_seconds": min_seconds,
            "max_seconds": max_seconds,
            "ext": exts,
            "stratum": stratum_on,
            "selected": selected.len(),
            "uuids": selected.iter().map(|(u, _, _, _)| u.clone()).collect::<Vec<_>>(),
        },
        "tracks": dump.into_iter().map(|d| d["row"].clone()).collect::<Vec<_>>(),
        "aggregates": aggregates,
        "no_grid_tracks": no_grid,
        "skipped": skipped,
        "errors": errors,
        "elapsed_ms": t0.elapsed().as_millis(),
    });
    write_json(arg_value(args, "--out").as_deref(), &report, Some(&share))?;

    if let Some(plan_path) = arg_value(args, "--plan") {
        let plan = plan::build_suggestion_plan(&rows, &no_grid, TOOL);
        let v = serde_json::to_value(&plan)?;
        write_json(Some(&plan_path), &v, Some(&share))?;
    }
    Ok(0)
}

// ---------------------------------------------------------------- analyze

fn cmd_analyze(args: &[String]) -> Result<i32> {
    let audio = PathBuf::from(arg_value(args, "--audio").context("analyze 需要 --audio")?);
    let max_seconds: Option<f64> = arg_value(args, "--max-seconds").and_then(|v| v.parse().ok());
    let t0 = Instant::now();
    let decoded = huaidj_beatgrid::pcm::decode_mono_limited(&audio, max_seconds)?;
    let (samples, rate) = decoded.analysis_downsample();
    let env = huaidj_beatgrid::onset::onset_envelope(&samples, rate);
    let est = tempo::estimate_constant_tempo(&env, &TempoOptions::default())?;
    let report = json!({
        "schema": "mixtape.beatgrid.self-analysis.v1",
        "tool": TOOL,
        "audio": audio.to_string_lossy().replace('\\', "/"),
        "decode": {
            "source_rate": decoded.sample_rate,
            "channels": decoded.channels,
            "duration_secs": decoded.duration_secs,
            "truncated": decoded.truncated,
        },
        "estimate": est,
        "grid": {
            "bpm": est.bpm,
            "first_beat_ms": est.first_beat_ms,
            "beat_period_ms": est.beat_period_secs * 1000.0,
        },
        "elapsed_ms": t0.elapsed().as_millis(),
    });
    write_json(arg_value(args, "--out").as_deref(), &report, None)?;
    Ok(0)
}

// ---------------------------------------------------------------- fingerprint

fn cmd_fingerprint(args: &[String]) -> Result<i32> {
    let share = PathBuf::from(arg_value(args, "--share").context("fingerprint 需要 --share")?);
    let root = anlz::anlz_root_from_share(&share);
    let with_hash = has_flag(args, "--hash");
    let manifest = fingerprint::build_manifest(&root, with_hash)?;
    let v = serde_json::to_value(&manifest)?;
    write_json(arg_value(args, "--out").as_deref(), &v, Some(&share))?;
    Ok(0)
}

fn cmd_fingerprint_diff(args: &[String]) -> Result<i32> {
    let before = PathBuf::from(arg_value(args, "--before").context("需要 --before")?);
    let after = PathBuf::from(arg_value(args, "--after").context("需要 --after")?);
    let b: Manifest = serde_json::from_str(&std::fs::read_to_string(&before)?)?;
    let a: Manifest = serde_json::from_str(&std::fs::read_to_string(&after)?)?;
    let diff = fingerprint::diff_manifests(&b, &a);
    let report = json!({
        "schema": "mixtape.beatgrid.readonly-diff.v1",
        "tool": TOOL,
        "before": before.to_string_lossy().replace('\\', "/"),
        "after": after.to_string_lossy().replace('\\', "/"),
        "diff": diff,
    });
    let out_path = arg_option(args, "--out");
    write_json(out_path.as_deref(), &report, None)?;
    // 不一致时返回非 0，便于脚本断言。
    let identical = report["diff"]["identical"].as_bool().unwrap_or(false);
    Ok(if identical { 0 } else { 1 })
}

fn arg_option(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

// ---------------------------------------------------------------- selftest

fn cmd_selftest() -> Result<i32> {
    use huaidj_beatgrid::synthetic::{synthetic_anlz_bytes, synthetic_click_track};

    // 1) 合成 ANLZ：128 BPM、16 拍、1 个内存点 + 1 个热 Cue。
    let bytes = synthetic_anlz_bytes(128.0, 16, 500, 500, 1, 1);
    let parsed = anlz::parse_anlz_bytes(&bytes)?;
    let bg = parsed.beat_grid.as_ref().context("selftest: 无拍格")?;
    ensure_selftest((bg.bpm_median - 128.0).abs() < 1e-9, "bpm!=128")?;
    ensure_selftest(bg.beat_count == 16, "beat_count!=16")?;
    ensure_selftest(bg.first_beat_ms == 500, "first_beat!=500ms")?;
    ensure_selftest(parsed.memory_cue_count() == 1, "memory_cue!=1")?;
    ensure_selftest(parsed.hot_cue_count() == 1, "hot_cue!=1")?;

    // 2) 合成节拍音：100 BPM 的点击声，估计值应贴着 100。
    let sr = 22_050u32;
    let clicks = synthetic_click_track(sr, 100.0, 60.0, 0.25);
    let env = huaidj_beatgrid::onset::onset_envelope(&clicks, sr);
    let est = tempo::estimate_constant_tempo(&env, &TempoOptions::default())?;
    ensure_selftest(
        (est.bpm - 100.0).abs() < 1.0,
        &format!("selftest BPM 偏差过大: {}", est.bpm),
    )?;
    let phase_err_ms = (est.first_beat_ms - 250.0).abs();
    ensure_selftest(
        phase_err_ms < 30.0,
        &format!("selftest 首拍偏差过大: {} ms", est.first_beat_ms),
    )?;

    println!(
        "{TOOL} selftest ok: anlz(128 BPM/16 拍/cue 2) + 自算({:.3} BPM, 首拍 {:.0} ms)",
        est.bpm, est.first_beat_ms
    );
    Ok(0)
}

fn ensure_selftest(cond: bool, msg: &str) -> Result<()> {
    if cond {
        Ok(())
    } else {
        bail!("selftest 失败: {msg}")
    }
}