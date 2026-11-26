use base64::{engine::general_purpose::STANDARD, Engine};
use huaidj_identity_cover::{source_index::*, *};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    schema: String,
    provenance: String,
    app_version: Option<String>,
    schema_hash: Option<String>,
    tracks: Vec<ExistingTrack>,
    lineage: Vec<VerifiedLineage>,
}
type Failure = (i32, &'static str);
fn error(code: i32, msg: &'static str) -> Failure {
    (code, msg)
}
fn path(s: &str) -> Result<PathBuf, Failure> {
    let p = Path::new(s);
    let p = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| error(5, "cwd_io"))?
            .join(p)
    };
    local_absolute(&p).map_err(|_| error(3, "local_path_required"))
}
fn load<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, Failure> {
    read_json(&path(s)?).map_err(|e| {
        if e == "invalid_schema_or_json" || e == "json_size_limit" {
            error(3, "invalid_schema_or_json")
        } else {
            error(5, "input_io")
        }
    })
}
fn new_out(s: &str) -> Result<PathBuf, Failure> {
    let p = path(s)?;
    let cwd = std::env::current_dir().map_err(|_| error(5, "cwd_io"))?;
    let root = fs::canonicalize(cwd).map_err(|_| error(5, "cwd_io"))?;
    let parent = fs::canonicalize(p.parent().ok_or(error(3, "output_parent"))?)
        .map_err(|_| error(5, "output_parent_io"))?;
    if !parent.starts_with(&root) {
        return Err(error(3, "output_must_be_inside_workdir"));
    }
    no_links(&parent).map_err(|_| error(4, "output_reparse_conflict"))?;
    let p = parent.join(p.file_name().ok_or(error(3, "output_name"))?);
    if p.exists() {
        return Err(error(4, "output_exists"));
    }
    fs::create_dir(&p).map_err(|_| error(5, "output_create_io"))?;
    Ok(p)
}
fn write_new(p: &Path, b: &[u8]) -> Result<(), Failure> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .map_err(|_| error(5, "output_io"))?;
    f.write_all(b).map_err(|_| error(5, "output_io"))?;
    f.sync_all().map_err(|_| error(5, "output_io"))
}
fn write_json(p: &Path, v: &impl Serialize) -> Result<(), Failure> {
    write_new(
        p,
        &serde_json::to_vec_pretty(v).map_err(|_| error(3, "serialization"))?,
    )
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn preview(p: &RecoveryPlan) -> String {
    let mut h=String::from("<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\"><title>历史封面恢复候选</title><style>body{font:16px system-ui;max-width:1000px;margin:32px auto;padding:16px}article{border:1px solid #888;padding:16px;margin:12px 0}img{width:100px;height:100px;object-fit:contain}code{overflow-wrap:anywhere}</style><h1>历史封面恢复 · 仅预览</h1><p>本地原始 NCM → 既有曲目候选。所有候选待审，未解密/重导音乐，未写数据库/USB。网络 not_run。图片使用 Windows 系统 codec 有界解码。</p>");
    h.push_str(&format!(
        "<p>计划 SHA <code>{}</code> · 范围 {} · 待审 {} · 未解决 {}</p>",
        p.plan_sha256, p.scope_count, p.review_count, p.unresolved_count
    ));
    h.push_str(&format!(
        "<p>complete={} · processed_count={} · unprocessed_count={}</p>",
        p.complete, p.processed_count, p.unprocessed_count
    ));
    if !p.complete {
        h.push_str(
            "<p role=\"alert\">部分计划：仍有未处理曲目。不得视为完整候选计划；exit 130。</p>",
        );
    }
    for d in &p.decisions {
        let t = &d.protected_track;
        h.push_str(&format!(
            "<article><h2>trackID {} · {}</h2><p>{} · UUID {} · rating {:?}</p><p>{} · {}</p>",
            escape(&t.track_id),
            escape(t.metadata.title.as_deref().unwrap_or("未知曲名")),
            escape(&t.path),
            escape(&t.uuid),
            t.rating,
            escape(&d.status),
            escape(&d.reasons.join(" / "))
        ));
        if let Some(f) = &d.target_observation {
            h.push_str(&format!("<section><h3>当前目标文件观察（与曲库快照分开）</h3><p>current_db_verified=false；audio_decoded=false；未写媒体/DB/USB。target_metadata 支持待审候选，不能证明当前真实库字段。</p><p>路径 {} · FileID {} · 完整 SHA <code>{}</code> · {} bytes · 时长 {}.{:03} ms（PCM fmt/data）</p><p>文件标题 {} · 艺人 {} · 专辑 {} · 版本/平台ID未知</p>", escape(&f.path),escape(&f.file_identity),escape(&f.full_sha256),f.bytes_hashed,f.duration_us/1000,f.duration_us%1000,escape(f.metadata.title.as_deref().unwrap_or("未知")),escape(&f.metadata.artists.join(" / ")),escape(f.metadata.album.as_deref().unwrap_or("未知"))));
            for tag in &f.observations {
                h.push_str(&format!(
                    "<p>{}：{}={}（offset {}）</p>",
                    escape(&tag.provider),
                    escape(&tag.field),
                    escape(&tag.value),
                    tag.byte_offset
                ));
            }
            for image in &f.artworks {
                h.push_str(&format!("<p>文件内嵌 APIC：{} · {} bytes · {}×{} · {} · SHA <code>{}</code>；不代表 rekordbox 已显示</p>",escape(&image.mime),image.bytes,image.width.unwrap_or(0),image.height.unwrap_or(0),escape(&image.validation),escape(&image.sha256)));
            }
            h.push_str(&format!(
                "<p>冲突 {} · 限制 {}</p></section>",
                escape(&f.conflicts.join(" / ")),
                escape(&f.reasons.join(" / "))
            ));
        }
        for c in &d.candidates {
            if let Some(e) = &c.full_lineage {
                h.push_str(&format!("<p>完整源文件 SHA <code>{}</code><br>完整目标文件 SHA <code>{}</code><br>receipt SHA <code>{}</code> · {} · raw bytes {} / {} · 仅核验 receipt 声明与文件字节，不代表当前数据库修复。</p>",e.source_sha256,e.target_sha256,e.receipt_sha256,escape(&e.verification_method),e.source_bytes_hashed,e.target_bytes_hashed));
            }
            let m = &c.source_metadata;
            h.push_str(&format!("<p>来源：{} · 曲名 {} · 艺人 {} · 专辑 {} · 版本 {} · 时长 {:?}ms · ID 命名空间 {} / song {} / album {} · {}×{}px</p>",escape(&c.provider),escape(m.title.as_deref().unwrap_or("未知")),escape(&m.artists.join(" / ")),escape(m.album.as_deref().unwrap_or("未知")),escape(m.version.as_deref().unwrap_or("未知")),m.duration_ms,escape(m.id_namespace.as_deref().unwrap_or("未知")),escape(m.music_id.as_deref().unwrap_or("未知")),escape(m.album_id.as_deref().unwrap_or("未知")),c.cover_width.unwrap_or(0),c.cover_height.unwrap_or(0)));
            if matches!(c.cover_mime.as_str(), "image/png" | "image/jpeg") {
                h.push_str(&format!(
                    "<img alt=\"本地原容器候选；待核验\" src=\"data:{};base64,{}\">",
                    c.cover_mime,
                    STANDARD.encode(&p.artworks[&c.cover_sha256])
                ));
            }
            h.push_str(&format!("<p>{} · {} · 图片校验 {}</p><p>封面 SHA <code>{}</code><br>来源 SHA（仅头部） <code>{}</code></p><p>{}</p><p>{}</p>",escape(&c.match_class),escape(&c.confidence),escape(&c.cover_validation),c.cover_sha256,c.source_prefix_sha256,escape(&c.reasons.join(" / ")),escape(&c.provenance)));
        }
        h.push_str("</article>");
    }
    h.push_str("<p>file_embedded_artwork=false · rb_cache_and_reference=false · rb_ui_visible=false · changed_count=0</p></html>");
    h
}
fn outcome(status: &str) -> Value {
    json!({"schema":"mixtape.recover-result.v1","status":status,"changed_count":0,"network":"not_run","file_embedded_artwork":false,"rb_cache_and_reference":false,"rb_ui_visible":false})
}
fn run(args: Vec<String>) -> Result<(i32, Value), Failure> {
    if args == ["capabilities", "--json"] {
        return Ok((
            0,
            json!({"schema":"mixtape.prepare-capabilities.v1","version":"0.2.0","commands":["covers recover scan","covers recover plan","covers recover preview","covers recover apply"],"scan_input":"NCM only; non-NCM sources are rejected invalid_magic (a trailing --json is accepted and ignored; ordinary wav/mp3/flac cover inventory runs through guided file-covers)","shared_crate":"huaidj-identity-cover","write_backend":"unsupported_backend","network":"not_run","audio_read":"header_only_default_full_raw_file_hash_opt_in","snapshot":"synthetic_or_exported_only","target_probe":{"formats":["wav_pcm_classic"],"id3":"v2.3_v2.4_plain_flags_only","full_raw_file_hash":"explicit_opt_in","matching":"metadata_candidate_needs_review","current_db":"not_verified"},"image_decoder":"bounded_windows_gdiplus"}),
        ));
    }
    if args.len() < 3 || args[0] != "covers" || args[1] != "recover" {
        return Err(error(2, "unsupported_command"));
    }
    let op = &args[2];
    if op == "apply" {
        return Err(error(2, "unsupported_backend"));
    }
    let allowed = match op.as_str() {
        "scan" => vec!["--request", "--out", "--cancel-file"],
        "plan" => vec![
            "--scan",
            "--library-snapshot",
            "--out",
            "--cancel-file",
            "--lineage-request",
            "--target-probe-request",
        ],
        "preview" => vec!["--plan", "--out", "--cancel-file"],
        _ => return Err(error(2, "unsupported_command")),
    };
    let mut flags = BTreeMap::new();
    let mut rest = &args[3..];
    // These commands always answer with JSON on stdout; a trailing --json (the family
    // convention) is accepted and ignored instead of failing the pair check (Q24/M2).
    if rest.last().is_some_and(|last| last == "--json") {
        rest = &rest[..rest.len() - 1];
    }
    if !rest.len().is_multiple_of(2) {
        return Err(error(2, "invalid_arguments"));
    }
    for pair in rest.chunks_exact(2) {
        if !allowed.contains(&pair[0].as_str())
            || flags.insert(pair[0].as_str(), pair[1].as_str()).is_some()
        {
            return Err(error(2, "unknown_or_duplicate_flag"));
        }
    }
    let get = |key: &str| flags.get(key).copied().ok_or(error(2, "missing_flag"));
    if let Some(c) = flags.get("--cancel-file") {
        if path(c)?.exists() {
            return Err(error(130, "cancelled"));
        }
    }
    let out = get("--out")?;
    match op.as_str() {
        "scan" => {
            let mut q: ScanRequest = load(get("--request")?)?;
            if let Some(c) = flags.get("--cancel-file") {
                q.cancel_file = Some(path(c)?.to_string_lossy().into_owned());
            }
            let s = scan(&q).map_err(|_| error(3, "request_or_root_invalid"))?;
            let dir = new_out(out)?;
            write_json(&dir.join("scan.json"), &s)?;
            let code = if !s.complete {
                130
            } else if s.rejected.iter().any(|r| r.status == "changed_source") {
                4
            } else if !s.rejected.is_empty() {
                2
            } else {
                0
            };
            let mut r = outcome(if !s.complete {
                "cancelled"
            } else if code == 0 {
                "scanned"
            } else {
                "scan_needs_attention"
            });
            r["scope_count"] = json!(s.scope_count);
            r["processed_count"] = json!(s.processed_count);
            r["complete"] = json!(s.complete);
            r["scan_sha256"] = json!(s.scan_sha256);
            r["output"] = json!(dir.to_string_lossy());
            Ok((code, r))
        }
        "plan" => {
            let s: ScanResult = load(get("--scan")?)?;
            verify_scan(&s).map_err(|_| error(4, "scan_conflict"))?;
            if !s.complete {
                return Err(error(130, "partial_scan"));
            }
            verify_sources(&s.sources).map_err(|_| error(4, "changed_source"))?;
            let snapshot: Snapshot = load(get("--library-snapshot")?)?;
            if snapshot.schema != "mixtape.library-snapshot.v1"
                || !matches!(
                    snapshot.provenance.as_str(),
                    "synthetic" | "exported_snapshot"
                )
                || snapshot.tracks.len() > 100000
            {
                return Err(error(3, "unsupported_snapshot"));
            }
            let cancel = flags.get("--cancel-file").map(|p| path(p)).transpose()?;
            let full = if let Some(request) = flags.get("--lineage-request") {
                let mut q: lineage::LineageRequest = load(request)?;
                if let Some(c) = &cancel {
                    q.cancel_file = Some(c.to_string_lossy().into_owned());
                }
                lineage::verify_full_lineage(&s.sources, &snapshot.tracks, &q).map_err(|e| {
                    if e == "cancelled" {
                        error(130, "cancelled")
                    } else if e.ends_with("unsupported") {
                        error(3, "lineage_schema_unsupported")
                    } else if e.ends_with("_io") {
                        error(5, "lineage_input_io")
                    } else {
                        error(4, "lineage_verification_conflict")
                    }
                })?
            } else {
                vec![]
            };
            let mut target_request = flags
                .get("--target-probe-request")
                .map(|request| load::<target_audio::TargetProbeRequest>(request))
                .transpose()?;
            if let Some(q) = &mut target_request {
                if let Some(c) = &cancel {
                    q.cancel_file = Some(c.to_string_lossy().into_owned());
                }
            }
            let targets = if let Some(q) = &target_request {
                target_audio::probe_targets(&snapshot.tracks, q).map_err(|e| {
                    if e == "cancelled" {
                        error(130, "target_probe_cancelled")
                    } else if e.ends_with("unsupported") {
                        error(3, "target_probe_unsupported")
                    } else if e.ends_with("_io") {
                        error(5, "target_probe_io")
                    } else {
                        error(4, "target_probe_conflict")
                    }
                })?
            } else {
                vec![]
            };
            // A cancellation marker is a runtime control, not persistent source evidence.
            if let Some(q) = &mut target_request {
                q.cancel_file = None;
            }
            let p = plan_recovery_with_target_evidence(
                &s.sources,
                &snapshot.tracks,
                &snapshot.lineage,
                &full,
                target_request.as_ref(),
                &targets,
                || cancel.as_ref().is_some_and(|p| p.exists()),
            );
            let dir = new_out(out)?;
            write_json(&dir.join("plan.json"), &p)?;
            let mut r = outcome(if p.complete {
                "review_required"
            } else {
                "partial_plan"
            });
            r["plan_sha256"] = json!(p.plan_sha256);
            r["scope_count"] = json!(p.scope_count);
            r["processed_count"] = json!(p.processed_count);
            r["full_lineage_verified_count"] = json!(full.len());
            r["full_file_hash_opt_in"] = json!(flags.contains_key("--lineage-request"));
            r["target_observed_count"] = json!(targets.len());
            r["target_full_file_hash_opt_in"] = json!(target_request.is_some());
            r["review_count"] = json!(p.review_count);
            r["unresolved_count"] = json!(p.unresolved_count);
            r["unprocessed_count"] = json!(p.unprocessed_count);
            r["complete"] = json!(p.complete);
            r["snapshot_provenance"] = json!(snapshot.provenance);
            r["output"] = json!(dir.to_string_lossy());
            Ok((
                if !p.complete {
                    130
                } else if p.scope_count > 0 {
                    2
                } else {
                    0
                },
                r,
            ))
        }
        "preview" => {
            let p: RecoveryPlan = load(get("--plan")?)?;
            if p.adapter_version != "0.2.0" {
                return Err(error(3, "plan_adapter_unsupported"));
            }
            verify_live_plan(&p).map_err(|_| error(4, "plan_or_candidate_conflict"))?;
            let mut full_seen = std::collections::HashSet::new();
            // Recheck referenced source headers before rendering the sealed candidate bytes.
            for d in &p.decisions {
                for c in &d.candidates {
                    if let Some(e) = &c.full_lineage {
                        if full_seen.insert((
                            e.source_identity.clone(),
                            e.target_identity.clone(),
                            e.receipt_sha256.clone(),
                        )) {
                            lineage::revalidate_full_lineage(e)
                                .map_err(|_| error(4, "full_lineage_changed"))?;
                        }
                    }
                    if let Some(src) = &c.source_path {
                        let f = inspect_path(&path(src)?, 8 * 1024 * 1024 * 1024)
                            .map_err(|_| error(4, "changed_source"))?;
                        if f.prefix_sha256 != c.source_prefix_sha256
                            || f.source_identity != c.source_identity
                            || f.cover_sha256.as_deref() != Some(&c.cover_sha256)
                        {
                            return Err(error(4, "changed_source"));
                        }
                    }
                }
            }
            let dir = new_out(out)?;
            write_new(&dir.join("preview.html"), preview(&p).as_bytes())?;
            write_json(&dir.join("candidates.json"), &p)?;
            let mut r = outcome(if p.complete {
                "preview_generated_review_required"
            } else {
                "partial_preview"
            });
            r["plan_sha256"] = json!(p.plan_sha256);
            r["scope_count"] = json!(p.scope_count);
            r["processed_count"] = json!(p.processed_count);
            r["unprocessed_count"] = json!(p.unprocessed_count);
            r["complete"] = json!(p.complete);
            r["review_count"] = json!(p.review_count);
            r["unresolved_count"] = json!(p.unresolved_count);
            r["output"] = json!(dir.to_string_lossy());
            r["ui_verified"] = json!(false);
            r["full_lineage_verified_count"] = json!(full_seen.len());
            r["full_file_hash_opt_in"] = json!(!full_seen.is_empty());
            r["target_observed_count"] = json!(p.target_observations.len());
            r["target_full_file_hash_opt_in"] = json!(p.target_probe_request.is_some());
            Ok((
                if !p.complete {
                    130
                } else if p.scope_count > 0 {
                    2
                } else {
                    0
                },
                r,
            ))
        }
        _ => unreachable!(),
    }
}
/// Adapter keeps cover exit2=review and all live source/target checks. Argument/command
/// usage errors also use exit2 (the shared family convention); exit3 stays for
/// input-document and output-io failures.
pub fn cli(args: Vec<String>) -> (i32, Value) {
    match run(args) {
        Ok(x) => x,
        Err((code, msg)) => {
            let mut value = outcome(msg);
            value["error"] = json!(msg);
            (code, value)
        }
    }
}
/// Render only after re-reading and replaying every persisted source/target fact.
pub fn checked_preview(plan: &RecoveryPlan) -> Result<String, String> {
    verify_live_plan(plan)?;
    Ok(preview(plan))
}
