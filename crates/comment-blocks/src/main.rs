//! `HuaiDJComments`：备注块文本契约 CLI（**只生成文本，绝不写库**）。
//!
//! 子命令：
//! ```text
//! HuaiDJComments markers [--json]                     历史标记兼容表
//! HuaiDJComments parse --comment <文本>                解析现有备注（用户原文 + 历史块）
//! HuaiDJComments quality --facts <facts.json>          逐首渲染音质块 + MyTag 建议（mixtape.authenticity-facts.v1）
//!                      [--limit N] [--out-md <f>] [--out-json <f>]
//! HuaiDJComments mytags --facts <facts.json> [--limit N]
//! HuaiDJComments genre --verdict <verdict.json>        三源裁决 → 分类块（冲突/依据不足：拒绝出块，exit 2）
//! HuaiDJComments merge --comment <文本> --block <块文本> [--block …]
//! HuaiDJComments dryrun --manifest <import-manifest.json> --facts <facts.json>
//!                      --out-md <表.md> [--out-json <行.json>]
//! ```
//! 退出码：0 成功；1 运行错误；2 结论不足/拒绝（分类冲突未决、unknown、无依据）。

use anyhow::{bail, Context, Result};
use huaidj_comment_blocks::dryrun::{dryrun_rows, rows_to_markdown, DryRunRow, ManifestDoc};
use huaidj_comment_blocks::render::{
    canonical_verdict_phrase, render_genre_block, render_quality_block, FactItem, FactsReport,
    GenreVerdict, MyTagKind, MyTagPayload,
};
use huaidj_comment_blocks::{
    merge, mytag_names, parse_existing, NewBlock, KNOWN_MARKERS, LEGACY_RESIDUE, TOOL_VERSION,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

fn usage() -> String {
    [
        "HuaiDJComments —— 备注/MyTag 文本契约（Q20；只生成文本，不写库）",
        "",
        "用法：",
        "  HuaiDJComments markers [--json]                   历史标记兼容表（[MIXTAPE]/[HUAIDJ_STYLE]/[HUAIDJ_VOL]/[HUAIDJ_QUALITY]）",
        "  HuaiDJComments parse --comment <文本>             解析现有备注 → 用户原文 + 历史机器块（JSON）",
        "  HuaiDJComments quality --facts <facts.json>       逐首渲染音质块（mixtape.authenticity-facts.v1）",
        "      [--limit N] [--out-md <文件>] [--out-json <文件>]",
        "  HuaiDJComments mytags --facts <facts.json> [--limit N]",
        "  HuaiDJComments genre --verdict <verdict.json>     三源裁决 → Discogs-400 分类块（冲突/依据不足 → 拒绝，exit 2）",
        "  HuaiDJComments merge --comment <文本> --block <块文本> [--block <块文本> …]",
        "  HuaiDJComments dryrun --manifest <import-manifest.json> --facts <facts.json>",
        "      --out-md <表.md> [--out-json <行.json>]",
        "",
        "退出码：0 成功 / 1 运行错误 / 2 结论不足被拒绝。任何子命令都不会写数据库、不改输入文件。",
    ]
    .join("\n")
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn arg_values(args: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == name {
            if let Some(v) = args.get(i + 1) {
                out.push(v.clone());
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn read_text(path: &str) -> Result<String> {
    fs::read_to_string(path).with_context(|| format!("读取失败：{path}"))
}

fn write_text(path: &str, text: &str) -> Result<()> {
    if let Some(parent) = Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建目录失败：{}", parent.display()))?;
        }
    }
    fs::write(path, text).with_context(|| format!("写入失败：{path}"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let d = h.finalize();
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_comment_arg(args: &[String]) -> Result<String> {
    if let Some(path) = arg_value(args, "--comment-file") {
        return read_text(&path);
    }
    match arg_value(args, "--comment") {
        Some(text) => Ok(text),
        None => bail!("缺少 --comment <文本> 或 --comment-file <路径>"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || has_flag(&args, "--help") || has_flag(&args, "-h") {
        println!("{}", usage());
        std::process::exit(0);
    }
    match run(&args) {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("错误：{err:#}");
            std::process::exit(1);
        }
    }
}

fn run(args: &[String]) -> Result<i32> {
    match args[0].as_str() {
        "markers" => cmd_markers(args),
        "parse" => cmd_parse(args),
        "quality" => cmd_quality(args),
        "mytags" => cmd_mytags(args),
        "genre" => cmd_genre(args),
        "merge" => cmd_merge(args),
        "dryrun" => cmd_dryrun(args),
        "version" => {
            println!("HuaiDJComments {TOOL_VERSION}");
            Ok(0)
        }
        other => bail!("未知子命令「{other}」\n\n{}", usage()),
    }
}

fn cmd_markers(args: &[String]) -> Result<i32> {
    if has_flag(args, "--json") {
        let json = serde_json::json!({
            "schema": "mixtape.comment-markers.v1",
            "tool": "HuaiDJComments",
            "known_markers": KNOWN_MARKERS,
            "legacy_residue_not_blocks": LEGACY_RESIDUE,
            "note": "未识别的括号文本与未闭合标记一律按用户原文保留；只替换/追加同标记的块。",
        });
        println!("{}", serde_json::to_string_pretty(&json)?);
        return Ok(0);
    }
    println!("已知机器块标记（兼容表）：");
    for m in KNOWN_MARKERS {
        println!(
            "  {} … {}   kind={:?}  owner={}\n      证据：{}",
            m.open, m.close, m.kind, m.owner, m.evidence
        );
    }
    println!("\n历史机器残留（不是块；按用户原文保留，不删）：");
    for r in LEGACY_RESIDUE {
        println!(
            "  {}  —— {}\n      证据：{}\n      处理：{}",
            r.pattern, r.what, r.evidence, r.handling
        );
    }
    Ok(0)
}

fn cmd_parse(args: &[String]) -> Result<i32> {
    let comment = read_comment_arg(args)?;
    let parsed = parse_existing(&comment);
    println!("{}", serde_json::to_string_pretty(&parsed)?);
    Ok(0)
}

fn load_facts(path: &str) -> Result<FactsReport> {
    let text = read_text(path)?;
    let report: FactsReport = serde_json::from_str(&text).with_context(|| {
        format!("解析 facts 失败（应为 mixtape.authenticity-facts.v1）：{path}")
    })?;
    Ok(report)
}

/// 逐首渲染：`(行, 行 JSON)`；行文本形如 `path\tbody\tmytags\tsuggest`。
fn quality_lines(items: &[FactItem], limit: usize) -> Vec<serde_json::Value> {
    items
        .iter()
        .take(if limit == 0 { items.len() } else { limit })
        .map(|item| {
            let r = render_quality_block(item);
            serde_json::json!({
                "path": item.path,
                "verdict_code": r.verdict_code,
                "confidence": item.verdict.confidence,
                "source_label": r.source_label,
                "body": r.body,
                "block": r.block,
                "mytags": r.mytags,
                "suggest_write": r.suggest_write,
                "reason": r.reason,
                "forbidden_hit": huaidj_comment_blocks::contains_forbidden_terms(&r.body),
            })
        })
        .collect()
}

fn cmd_quality(args: &[String]) -> Result<i32> {
    let facts_path = arg_value(args, "--facts").context("缺少 --facts <facts.json>")?;
    let limit: usize = arg_value(args, "--limit")
        .map(|v| v.parse())
        .transpose()?
        .unwrap_or(0);
    let facts = load_facts(&facts_path)?;
    let rows = quality_lines(&facts.inputs, limit);

    if let Some(out) = arg_value(args, "--out-json") {
        write_text(&out, &serde_json::to_string_pretty(&rows)?)?;
        println!("已写出 JSON：{out}");
    }
    let mut md = String::new();
    md.push_str(&format!("# 音质块渲染（{}）\n\n", facts_path));
    md.push_str(&format!(
        "- schema：{}　tool：{} {}\n- 行数：{}\n\n",
        facts.schema,
        facts.tool.as_deref().unwrap_or("-"),
        facts.tool_version.as_deref().unwrap_or("-"),
        rows.len()
    ));
    md.push_str(
        "| 文件 | 结论码 | 置信度 | 生成正文 | MyTag 建议 | 拟写 |\n|---|---|---|---|---|---|\n",
    );
    for row in &rows {
        let cell = |k: &str| {
            row.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .replace('|', "\\|")
        };
        md.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            row["path"].as_str().unwrap_or(""),
            cell("verdict_code"),
            cell("confidence"),
            cell("body"),
            row["mytags"]
                .as_array()
                .map(|a| a
                    .iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join("、"))
                .unwrap_or_default(),
            if row["suggest_write"].as_bool().unwrap_or(false) {
                "是"
            } else {
                "否"
            },
        ));
    }
    if let Some(out) = arg_value(args, "--out-md") {
        write_text(&out, &md)?;
        println!("已写出 Markdown：{out}");
    } else {
        print!("{md}");
    }
    let suggest = rows
        .iter()
        .filter(|r| r["suggest_write"].as_bool().unwrap_or(false))
        .count();
    println!(
        "音质块：{} 行，其中建议写入 {} 行（人工接受后才写；本工具不写库）",
        rows.len(),
        suggest
    );
    Ok(0)
}

fn cmd_mytags(args: &[String]) -> Result<i32> {
    let facts_path = arg_value(args, "--facts").context("缺少 --facts <facts.json>")?;
    let limit: usize = arg_value(args, "--limit")
        .map(|v| v.parse())
        .transpose()?
        .unwrap_or(0);
    let facts = load_facts(&facts_path)?;
    let mut out = serde_json::json!({"schema": "mixtape.mytag-suggestions.v1", "items": []});
    let items = out["items"].as_array_mut().unwrap();
    for item in facts.inputs.iter().take(if limit == 0 {
        facts.inputs.len()
    } else {
        limit
    }) {
        let names = mytag_names(
            MyTagKind::Quality,
            &MyTagPayload {
                verdict_code: Some(item.verdict.code.clone()),
                ..Default::default()
            },
        );
        items.push(serde_json::json!({
            "path": item.path,
            "verdict_code": item.verdict.code,
            "mytags": names,
            "tables": ["djmdMyTag", "djmdSongMyTag"],
            "note": "只生成建议名，不写库；写库需用户接受并走 writer 安全边界",
        }));
    }
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(0)
}

fn cmd_genre(args: &[String]) -> Result<i32> {
    let path = arg_value(args, "--verdict").context("缺少 --verdict <verdict.json>")?;
    let text = read_text(&path)?;
    let verdict: GenreVerdict = serde_json::from_str(&text)
        .with_context(|| format!("解析类别裁决失败（应为 mixtape.genre-verdict.v1）：{path}"))?;
    let render = render_genre_block(&verdict);
    println!("{}", serde_json::to_string_pretty(&render)?);
    if render.block.is_none() {
        // 拒绝出块：exit 2（结论不足/冲突未决）
        return Ok(2);
    }
    Ok(0)
}

fn cmd_merge(args: &[String]) -> Result<i32> {
    let existing = read_comment_arg(args).unwrap_or_default();
    let block_texts = arg_values(args, "--block");
    if block_texts.is_empty() {
        bail!("至少给一个 --block <块文本>（形如 [HUAIDJ_QUALITY]…[/HUAIDJ_QUALITY]）");
    }
    let mut blocks = Vec::new();
    for text in &block_texts {
        blocks.push(NewBlock::from_text(text)?);
    }
    let merged = merge(&existing, &blocks);
    println!("{merged}");
    Ok(0)
}

fn cmd_dryrun(args: &[String]) -> Result<i32> {
    let manifest_path =
        arg_value(args, "--manifest").context("缺少 --manifest <import-manifest.json>")?;
    let facts_path = arg_value(args, "--facts").context("缺少 --facts <facts.json>")?;
    let out_md = arg_value(args, "--out-md").context("缺少 --out-md <表.md>")?;

    let manifest_bytes =
        fs::read(&manifest_path).with_context(|| format!("读取失败：{manifest_path}"))?;
    let facts_bytes = fs::read(&facts_path).with_context(|| format!("读取失败：{facts_path}"))?;
    let manifest: ManifestDoc = serde_json::from_slice(&manifest_bytes)
        .with_context(|| format!("解析 manifest 失败：{manifest_path}"))?;
    let facts: FactsReport = serde_json::from_slice(&facts_bytes)
        .with_context(|| format!("解析 facts 失败：{facts_path}"))?;

    let rows = dryrun_rows(&manifest, &facts);
    let meta = vec![
        format!("工具：HuaiDJComments {TOOL_VERSION}（只读 dry-run；未写任何数据库）"),
        format!(
            "清单：{manifest_path}（sha256 {}，{} 字节）",
            sha256_hex(&manifest_bytes),
            manifest_bytes.len()
        ),
        format!(
            "取证事实：{facts_path}（sha256 {}，{} 字节；schema {}{}）",
            sha256_hex(&facts_bytes),
            facts_bytes.len(),
            facts.schema,
            facts
                .tool
                .as_deref()
                .map(|t| format!(
                    "；tool {} {}",
                    t,
                    facts.tool_version.as_deref().unwrap_or("")
                ))
                .unwrap_or_default()
        ),
        "生成规则：正文＝「来源 {格式}{ 码率}，{结论短句}」；结论短句逐字取 mixtape.authenticity-facts.v1 的 verdict.zh_short（非术语）。".to_string(),
        "拟写＝建议值（有损来源恒建议；无损容器仅在有线索时建议）；真正写库需用户逐字段接受。".to_string(),
    ];
    let title = "Q20 备注块契约 · 144 首真机 dry-run 逐首证据表";
    let md = rows_to_markdown(title, &meta, &rows);
    write_text(&out_md, &md)?;

    if let Some(out_json) = arg_value(args, "--out-json") {
        let doc = serde_json::json!({
            "schema": "mixtape.comment-dryrun.v1",
            "tool": "HuaiDJComments",
            "tool_version": TOOL_VERSION,
            "manifest": {"path": manifest_path, "sha256": sha256_hex(&manifest_bytes), "bytes": manifest_bytes.len()},
            "facts": {"path": facts_path, "sha256": sha256_hex(&facts_bytes), "bytes": facts_bytes.len(), "schema": facts.schema},
            "rows": rows,
        });
        write_text(out_json.as_str(), &serde_json::to_string_pretty(&doc)?)?;
        println!("已写出 JSON：{out_json}");
    }
    println!("已写出 Markdown：{out_md}");
    let summary = summarize_rows(&rows);
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(0)
}

fn summarize_rows(rows: &[DryRunRow]) -> serde_json::Value {
    let mut by_code = std::collections::BTreeMap::new();
    for r in rows {
        let key = if r.verdict_code.is_empty() {
            "(no_facts)".to_string()
        } else {
            r.verdict_code.clone()
        };
        *by_code.entry(key).or_insert(0usize) += 1;
    }
    let examples: Vec<String> = rows
        .iter()
        .filter(|r| r.container_lossy)
        .map(|r| r.body.clone())
        .take(3)
        .collect();
    let phrases: Vec<serde_json::Value> = [
        "no_anomaly_detected",
        "suspected_transcode",
        "suspected_upsample",
        "suspected_enhancement",
        "undetermined",
    ]
    .iter()
    .map(|c| serde_json::json!({"code": c, "zh": canonical_verdict_phrase(c)}))
    .collect();
    serde_json::json!({
        "rows": rows.len(),
        "facts_present": rows.iter().filter(|r| r.facts_present).count(),
        "lossy_container": rows.iter().filter(|r| r.container_lossy).count(),
        "suggest_write": rows.iter().filter(|r| r.suggest_write).count(),
        "forbidden_hits": rows.iter().filter(|r| r.forbidden_hit.is_some()).count(),
        "by_verdict_code": by_code,
        "example_mp3_bodies": examples,
        "canonical_phrases": phrases,
    })
}
