// SPDX-License-Identifier: GPL-3.0-or-later
//! 「音乐分类」页面（Q30）：本机离线模型 + 可选在线证据的三源裁决，逐首给出
//! 官方类名（Discogs-400）、依据与相似度；冲突必停、由用户选边；依据不足留白。
//!
//! 边界：
//! * 分类只读：不写曲库、不改文件；只写本工具自己的运行数据目录（分析记录与缓存）；
//! * 「写入备注/MyTag」属于写库：本模块只用现有契约产出**可审阅清单 + 写计划**
//!   （`mixtape.style-write-plan.v1`，`auto_write=false`），不产生任何写入；
//! * 术语不上屏：官方类名两侧只用「大类 / 风格名」的白话呈现。
use super::*;
use super::rbimport::ClassifyChoice;
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_style_classifier::decision::{
    self, Decision, Evidence, ExistingFields, Verdict, WriteAcceptance,
};
use huaidj_style_classifier::taxonomy::Taxonomy;
use huaidj_style_classifier::{Assets, Candidate, Fact, Input, Request};
use std::collections::BTreeMap;

/// 页面会一直用到的会话状态：视图 + 真实裁决对象（写计划与选边都走已测过的核心）。
pub(super) struct State {
    pub report: Value,
    decisions: BTreeMap<String, Decision>,
    evidence: Option<Evidence>,
}

pub(super) fn report(c: &Controller) -> Option<&Value> {
    c.classify.as_ref().map(|state| &state.report)
}

fn fact(path: PathBuf, sha: &str) -> Result<Fact> {
    huaidj_conversion_outcome::validate_local_path(&path)?;
    huaidj_identity_cover::source_index::no_links(&path)?;
    let bytes = fs::metadata(&path)
        .map_err(|_| "分类资源尚未完整安装，请更新整套 坏DJ工具箱 后重试。")?
        .len();
    Ok(Fact {
        path,
        sha256: sha.into(),
        bytes,
    })
}
/// 随包资源：模型与词表、运行库、解码器都必须在位并匹配固定校验值。
fn assets(c: &Controller) -> Result<Assets> {
    let root = c.backend.parent().ok_or("分类工具位置未确认")?;
    let model = root.join("models/style");
    Ok(Assets {
        model: fact(
            model.join("audio-model.onnx"),
            huaidj_style_classifier::MODEL_SHA,
        )?,
        vectors: fact(
            model.join("text-vectors.json"),
            huaidj_style_classifier::VECTORS_SHA,
        )?,
        runtime: fact(
            model.join("onnxruntime.dll"),
            huaidj_style_classifier::RUNTIME_SHA,
        )?,
        ffmpeg: fact(
            root.join("tools/scan/ffmpeg.exe"),
            huaidj_style_classifier::FFMPEG_SHA,
        )?,
    })
}
fn ffprobe(c: &Controller) -> Result<PathBuf> {
    let probe = c
        .backend
        .parent()
        .ok_or("工具位置未确认")?
        .join("tools/scan/ffprobe.exe");
    if !probe.is_file() {
        return Err("工具包里缺少音频检测组件，联网核对暂时用不了；可以先用本机分类。".into());
    }
    Ok(probe)
}
fn selected_paths(c: &Controller, selected: &[usize]) -> Result<Vec<PathBuf>> {
    c.selected(selected)
        .map_err(|_| "请先勾选要分类的音乐".into())
}
fn save(path: &Path, value: &Value) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    use std::io::Write;
    file.write_all(&serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())
}
fn offline_reason(code: &str) -> String {
    match code {
        "online_skipped_offline" => "这次没有联网核对：只有本机模型的建议。".into(),
        "online_no_usable_tags" => "联网查过，但没有找到能对上官方类名的标签。".into(),
        "insufficient_sources_offline" => {
            "依据不足：本机模型这次没能给出可用结果，又没联网核对。".into()
        }
        "insufficient_sources" => "依据不足：可用的来源都没有给出结论。".into(),
        "model_unavailable" => "本机模型这次没能给出建议，只看到在线来源。".into(),
        other => format!("依据不足（{other}）。"),
    }
}
/// 一句话白话：这首歌现在到底能不能用、依据是什么。
fn verdict_line(item: &Value) -> String {
    let verdict = item["decision"]["verdict"].as_str().unwrap_or("unknown");
    let basis = item["decision"]["basis_text"]
        .as_str()
        .unwrap_or("依据不足");
    match verdict {
        "confirmed" => format!("模型和在线来源对上了：{basis}。"),
        "limited" => format!("只有单一来源：{basis}（建议先听一下再定）。"),
        "conflict" => "模型和在线来源对不上，已停下等你选边。".into(),
        _ => offline_reason(item["decision"]["limited_reason"].as_str().unwrap_or("")),
    }
}
/// 把一组模型候选 + 这首歌拿到的证据重新交给已测过的裁决核心，
/// 结果与 `analyze_with_evidence` 里那一步完全同源（纯函数，无第二次解释）。
fn arbitrate(
    tax: &Taxonomy,
    candidates: &[Candidate],
    evidence: Option<&Evidence>,
    id: &str,
) -> Result<Decision> {
    let track_evidence = evidence.and_then(|doc| doc.tracks.iter().find(|track| track.id == id));
    decision::decide(tax, candidates, track_evidence).map_err(|e| format!("裁决失败：{e}"))
}

/// 本机离线分类（可选带上一份已采集的在线证据）。
pub(super) fn run(
    c: &mut Controller,
    selected: &[usize],
    evidence: Option<(PathBuf, String)>,
    emit: &dyn Fn(Value),
) -> Result<()> {
    let paths = selected_paths(c, selected)?;
    let cache = c.state.join("风格缓存");
    huaidj_audio_prepare::validate_owned_output(&c.state, &cache)?;
    fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let inputs = paths
        .iter()
        .map(|path| Input {
            id: path.to_string_lossy().into_owned(),
            uuid: format!(
                "local:{}",
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            ),
            path: path.clone(),
        })
        .collect::<Vec<_>>();
    let request = Request {
        schema: "mixtape.style-request.v1".into(),
        assets: assets(c)?,
        inputs,
        cache,
    };
    let job = c.job(&c.state.join("处理记录"))?;
    let request_file = job.join("style-request.json");
    save(
        &request_file,
        &serde_json::to_value(&request).map_err(|e| e.to_string())?,
    )?;
    let (evidence_value, evidence_fact) = match &evidence {
        Some((path, sha)) => {
            let pin = ReadOnlyFile::open(path)?;
            if pin.fact()["sha256"].as_str() != Some(sha.as_str()) {
                return Err("在线证据记录已变化，请重新核对一次。".into());
            }
            let (_, value) = huaidj_style_classifier::load_evidence(path)
                .map_err(|e| format!("在线证据无法使用：{e}"))?;
            pin.check()?;
            (Some(value), Some(json!({"path": path, "sha256": sha})))
        }
        None => (None, None),
    };
    emit(json!({"phase":"classifying","message":"正在本机离线分类；音频不会被上传。"}));
    let analysis = huaidj_style_classifier::analyze_with_evidence(
        &request,
        evidence_value.as_ref(),
        &c.cancel,
        emit,
    )
    .map_err(|e| format!("分类未完成：{e}。已保存的结果保留。"))?;
    let analysis_file = job.join("style-analysis.json");
    save(&analysis_file, &analysis)?;
    let tax = Taxonomy::official().map_err(|e| e.to_string())?;
    let mut decisions = BTreeMap::new();
    let mut items = vec![];
    for row in analysis["items"].as_array().cloned().unwrap_or_default() {
        let id = row["id"].as_str().unwrap_or_default().to_string();
        let path = PathBuf::from(row["path"].as_str().unwrap_or_default());
        let candidates =
            serde_json::from_value::<Vec<Candidate>>(row["candidates"].clone()).unwrap_or_default();
        let decision = if row["state"] == json!("suggested") && !candidates.is_empty() {
            arbitrate(&tax, &candidates, evidence_value.as_ref(), &id)?
        } else {
            Decision::no_result(
                row["reason"]
                    .as_str()
                    .unwrap_or("audio_held_or_model_failed"),
            )
        };
        let mut item = json!({
            "id": id,
            "path": path,
            "name": path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            "state": row["state"],
            "reason": row["reason"],
            "candidates": row["candidates"],
            "audio": row["audio"],
            "cache_hit": row["cache_hit"],
            "decision": serde_json::to_value(&decision).unwrap_or(Value::Null),
            "verdict_line": "",
            "suggested": Value::Null,
        });
        item["verdict_line"] = json!(verdict_line(&item));
        if matches!(decision.verdict, Verdict::Confirmed | Verdict::Limited) {
            item["suggested"] = json!(decision.class_name.clone());
        }
        decisions.insert(id, decision);
        items.push(item);
    }
    let counts = analysis["decision_counts"].clone();
    let report = json!({
        "schema": "mixtape.dj-classify.v1",
        "session": job,
        "selected": paths,
        "items": items,
        "counts": counts,
        "held_count": analysis["held_count"],
        "selected_count": analysis["selected_count"],
        "processed_count": analysis["processed_count"],
        "cache_hits": analysis["cache_hits"],
        "model_session_loaded": analysis["model_session_loaded"],
        "model_revision": analysis["model_revision"],
        "asset_binding": analysis["asset_binding"],
        "taxonomy": analysis["taxonomy"],
        "taxonomy_classes": analysis["taxonomy_classes"],
        "scores_are_calibrated_probabilities": false,
        "source_confidence": "unknown",
        "release_verified": false,
        "evidence": evidence_fact.map(|fact| json!({"fact": fact})),
        "analysis": {"path": analysis_file, "sha256": huaidj_batch_workflow::file_hash(&analysis_file)?},
        "request": {"path": request_file, "sha256": huaidj_batch_workflow::file_hash(&request_file)?},
        "write_plan": Value::Null,
        "source_write": false,
        "rb_write": false,
        "library_write": false,
        "summary_text": format!(
            "已在本机分类 {} 首：模型与在线一致 {}、单一来源 {}、需要你选边 {}、依据不足 {}。",
            analysis["processed_count"].as_u64().unwrap_or(0),
            counts["confirmed"].as_u64().unwrap_or(0),
            counts["limited"].as_u64().unwrap_or(0),
            counts["conflict"].as_u64().unwrap_or(0),
            counts["unknown"].as_u64().unwrap_or(0),
        ),
    });
    save(&job.join("user-report.json"), &report)?;
    c.classify = Some(State {
        report,
        decisions,
        evidence: evidence_value,
    });
    Ok(())
}
/// 联网核对（可选）：先只读读出歌名/艺人/专辑/时长 → 采集在线证据 → 再分类。
pub(super) fn online(c: &mut Controller, selected: &[usize], emit: &dyn Fn(Value)) -> Result<()> {
    let paths = selected_paths(c, selected)?;
    let probe = ffprobe(c)?;
    let mut tracks = vec![];
    let mut skipped = vec![];
    for path in &paths {
        let document = huaidj_conversion_core::native::probe_file(&probe, path)
            .map_err(|_| "这首音乐的标签读不出来，可以先核对文件是否完整。".to_string())?;
        let tags = document["format"]["tags"].clone();
        let tag = |name: &str| {
            tags.as_object()
                .and_then(|map| {
                    map.iter()
                        .find(|(key, _)| {
                            key.rsplit(':')
                                .next()
                                .unwrap_or(key)
                                .eq_ignore_ascii_case(name)
                        })
                        .and_then(|(_, value)| value.as_str())
                        .map(str::to_owned)
                })
                .filter(|value| !value.trim().is_empty())
        };
        let title = tag("title");
        let artist = tag("artist");
        let duration_ms = document["format"]["duration"]
            .as_str()
            .and_then(|value| value.parse::<f64>().ok())
            .map(|seconds| (seconds * 1000.0).round() as i64)
            .unwrap_or(0);
        match (title, artist) {
            (Some(title), Some(artist)) if duration_ms > 0 => tracks.push(json!({
                "id": path.to_string_lossy(),
                "title": title,
                "artist": artist,
                "album": tag("album"),
                "duration_ms": duration_ms,
            })),
            _ => skipped.push(json!({
                "path": path,
                "reason": "文件里没有歌名或艺人资料，联网查不到；可以先在文件里补上，或只看本机模型的建议。",
            })),
        }
    }
    let job = c
        .classify
        .as_ref()
        .and_then(|state| state.report["session"].as_str().map(PathBuf::from))
        .unwrap_or(c.job(&c.state.join("处理记录"))?);
    if tracks.is_empty() {
        if c.classify.is_none() {
            return Err("这些音乐没有可联网核对的歌名/艺人资料，这次只保留了本机分类入口。".into());
        }
        let state = c.classify.as_mut().unwrap();
        state.report["online"] = json!({
            "schema": "mixtape.classify-evidence.v1",
            "status": "not_queried",
            "skipped": skipped,
            "summary_text": "这些音乐没有可联网核对的歌名/艺人资料，这次只保留本机分类的建议。",
        });
        return Ok(());
    }
    let request = json!({
        "schema": "mixtape.online-evidence-request.v1",
        "note": "统一入口·音乐分类：只发送歌名/艺人/专辑/时长，不上传音频。",
        "approve_online": true,
        "cache_dir": c.state.join("在线证据缓存"),
        "tracks": tracks,
    });
    let request_file = job.join("online-evidence-request.json");
    save(&request_file, &request)?;
    let request_sha = huaidj_batch_workflow::file_hash(&request_file)?;
    let args = vec![
        "--request".to_string(),
        request_file.to_string_lossy().into_owned(),
        "--request-sha".to_string(),
        request_sha,
        "--online".to_string(),
        "yes".to_string(),
        "--cache".to_string(),
        c.state.join("在线证据缓存").to_string_lossy().into_owned(),
    ];
    let evidence = c.call("classify-evidence", &job, &args, emit)?;
    let (evidence_path, evidence_sha) = (
        evidence["evidence"]["path"]
            .as_str()
            .map(PathBuf::from)
            .ok_or("在线证据没有保存")?,
        evidence["evidence"]["sha256"]
            .as_str()
            .ok_or("在线证据缺少校验值")?
            .to_owned(),
    );
    // 用同一份证据重新分类：模型+在线一致才算「对上了」。
    run(c, selected, Some((evidence_path, evidence_sha)), emit)?;
    let state = c.classify.as_mut().ok_or("分类结果丢失")?;
    let mut online = evidence;
    online["skipped"] = json!(skipped);
    state.report["online"] = online;
    Ok(())
}

/// 冲突选边：用测过的核心把冲突变成「人工已选」的单源建议（不会自动写入）。
pub(super) fn resolve(c: &mut Controller, id: &str, choice: &str) -> Result<()> {
    if !matches!(choice, "model" | "online") {
        return Err("只能选择模型侧或在线侧".into());
    }
    let state = c.classify.as_mut().ok_or("请先分类")?;
    let decision = state
        .decisions
        .get(id)
        .ok_or("这首音乐不在本次分类里")?
        .clone();
    let tax = Taxonomy::official().map_err(|e| e.to_string())?;
    let resolved = decision::resolve_conflict(&tax, &decision, choice)
        .map_err(|_| "这首歌不是冲突状态，不需要选边".to_string())?;
    let class_name = resolved.class_name.clone().unwrap_or_default();
    state.decisions.insert(id.to_string(), resolved.clone());
    let items = state.report["items"]
        .as_array_mut()
        .ok_or("分类结果无法读取")?;
    for item in items.iter_mut() {
        if item["id"] == json!(id) {
            item["decision"] = serde_json::to_value(&resolved).unwrap_or(Value::Null);
            item["suggested"] = json!(class_name);
            item["verdict_line"] =
                json!("你在冲突里选了边，已记为人工确认；写库仍然要你逐项确认。");
        }
    }
    Ok(())
}

/// 备注/MyTag 写计划：只用现有契约产出可审阅清单，**不产生任何写入**。
pub(super) fn write_plan(
    c: &mut Controller,
    accepted: &[ClassifyChoice],
    acceptance: WriteAcceptance,
) -> Result<()> {
    let state = c.classify.as_mut().ok_or("请先分类")?;
    let tax = Taxonomy::official().map_err(|e| e.to_string())?;
    let stamp = huaidj_update_core::pipeline::now_rfc3339();
    let evidence = state.evidence.clone();
    let mut rows = vec![];
    let mut refused = vec![];
    for choice in accepted {
        let Some(decision) = state.decisions.get(&choice.id).cloned() else {
            return Err("这首音乐不在本次分类里".into());
        };
        let item = state.report["items"]
            .as_array()
            .ok_or("分类结果无法读取")?
            .iter()
            .find(|item| item["id"] == json!(choice.id))
            .cloned()
            .ok_or("这首音乐不在本次分类里")?;
        // 用户改选了别的候选：用「选中的候选 + 同一份证据」重新走一遍裁决核心，
        // 结果依旧来自同一个纯函数（不会临时发明一个结论）。
        let mut decision = decision;
        if decision.class_name.as_deref() != Some(choice.class_name.as_str()) {
            let candidate = item["candidates"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .find(|candidate| candidate["class_name"] == json!(choice.class_name))
                .ok_or("这个风格不在本次的建议里，请重新分类")?;
            let candidates = vec![Candidate {
                class_name: choice.class_name.clone(),
                cosine_similarity: candidate["cosine_similarity"].as_f64().unwrap_or(0.0),
            }];
            decision = arbitrate(&tax, &candidates, evidence.as_ref(), &choice.id)?;
        }
        match decision::style_write_plan(
            &tax,
            &decision,
            &choice.id,
            &ExistingFields::default(),
            &acceptance,
            &stamp,
        ) {
            Ok(plan) => rows.push(json!({
                "id": choice.id,
                "name": item["name"],
                "class_name": plan.class_name,
                "family": plan.family,
                "verdict": plan.verdict,
                "basis": plan.basis,
                "changes": plan.changes,
                "mytag": plan.mytag,
                "plan": serde_json::to_value(&plan).unwrap_or(Value::Null),
            })),
            Err(refusal) => refused.push(json!({
                "id": choice.id,
                "name": item["name"],
                "reason": refusal.as_str(),
                "reason_text": match refusal {
                    decision::PlanRefusal::ConflictRequiresChoice => "这首歌还在冲突状态：先选边，再生成写计划。",
                    decision::PlanRefusal::NoStyleDecision => "这首歌没有可用结论，先不生成写计划。",
                    decision::PlanRefusal::NoFieldAccepted => "先勾选要写入的字段（风格标签 / 备注 / 标签名）。",
                },
            })),
        }
    }
    state.report["write_plan"] = json!({
        "schema": "mixtape.classify-write-plan-review.v1",
        "stamp": stamp,
        "acceptance": {"genre": acceptance.genre, "mytag": acceptance.mytag, "comment": acceptance.comment},
        "rows": rows,
        "refused": refused,
        "auto_write": false,
        "write_access": false,
        "targets": ["曲库里的风格标签字段", "曲库里的备注字段（追加 [MIXTAPE] 块，原文保留）", "曲库里的标签名与曲目标签关系"],
        "next": "这只是一份可审阅清单。真正写入要经过写库门：冻结 → 备份 → 先写 1~3 首给你核对 → 你确认后再批量；本版本不会自动写入。",
        "note": "这些音乐还没进 rekordbox，写计划按「库里还没有值」生成；入库之后按同一份计划执行。",
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_offline_reasons_read_as_sentences_not_machine_codes() {
        for code in ["online_skipped_offline", "insufficient_sources", "model_unavailable"] {
            let text = offline_reason(code);
            assert!(text.chars().count() > 8, "{code}");
            assert!(text.ends_with('。'), "{text}");
            assert!(!text.contains('_'), "{text}");
        }
        // 未知原因是后备分支：它照实带出代码，界面把它放进「依据不足」的白话括号里。
        let unknown = offline_reason("some_new_reason");
        assert!(unknown.starts_with("依据不足"), "{unknown}");
    }
}
