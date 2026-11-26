// SPDX-License-Identifier: GPL-3.0-or-later
//! Observe actual converter receipts; explicitly retry only unfinished sources.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_batch_workflow::VerifiedBatch;
use std::collections::{BTreeMap, BTreeSet};
fn require(b: bool, message: &str) -> Result<()> {
    if b {
        Ok(())
    } else {
        Err(message.into())
    }
}
pub(super) fn conversion_settings(request:&Value)->Value {
    json!({"preset":request["preset"],"device":request["device"],"sample_rate":request["sample_rate"]})
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .ok_or_else(|| format!("转换记录资料缺失：{k}"))
}
fn bound(v: &Value) -> Result<ReadOnlyFile> {
    let f = ReadOnlyFile::open(Path::new(text(v, "path")?))?;
    require(
        f.fact()["sha256"] == v["sha256"],
        "转换结果或收据内容已变化，已有文件保留",
    )?;
    Ok(f)
}
fn source_key(v: &Value) -> Result<String> {
    Ok(format!(
        "{}:{}",
        text(v, "path")?.replace('/', "\\").to_lowercase(),
        text(v, "sha256")?
    ))
}
fn own(c: &Controller, p: &Path) -> Result<()> {
    data_directory(p)?;
    if p.starts_with(&c.state) && p != c.state {
        huaidj_audio_prepare::validate_owned_output(&c.state, p)
    } else {
        huaidj_audio_prepare::validate_owned_output(&c.output, p)
    }
}
pub(super) struct Observed {
    pub report: Value,
    pub batch: VerifiedBatch,
}
pub(super) fn observe(c: &Controller, saved: &Value) -> Result<Observed> {
    require(saved["adapter_task"] == "convert", "当前不是本地转换任务")?;
    let dir = PathBuf::from(
        saved["session"]
            .as_str()
            .or(saved["preview"].as_str())
            .ok_or("转换任务位置缺失")?,
    );
    own(c, &dir)?;
    let root = dir.parent().ok_or("转换任务目录缺失")?;
    let preview = ReadOnlyFile::open(&dir.join("preview-receipt.json"))?;
    let p = preview.json()?;
    require(
        p["kind"] == "batch"
            && p["schema"] == "mixtape.guided-preview.v1"
            && p["session"] == json!(dir)
            && p["owned_workdir"] == json!(root),
        "转换预览所属任务已变化",
    )?;
    if saved["preview_sha256"].is_string() {
        require(
            preview.fact()["sha256"] == saved["preview_sha256"],
            "原转换预览已变化",
        )?;
    }
    let receipt = ReadOnlyFile::open(&dir.join("execution-receipt.json"))?;
    let e = receipt.json()?;
    require(
        e["kind"] == "batch" && e["preview_sha256"] == preview.fact()["sha256"],
        "转换执行与原预览关联已变化",
    )?;
    let ep = Path::new(text(&e, "result")?);
    require(ep == dir.join("execution.json"), "转换执行结果位置变化")?;
    own(c, ep)?;
    let execution = ReadOnlyFile::open(ep)?;
    require(
        execution.fact()["sha256"] == e["result_sha256"],
        "转换执行结果已变化",
    )?;
    let run = PathBuf::from(text(&e, "output")?);
    own(c, &run)?;
    let result = ReadOnlyFile::open(&run.join("batch-result.json"))?;
    if saved["batch_result"].is_object() {
        require(
            result.fact() == saved["batch_result"],
            "保存的批处理结果已变化",
        )?;
    }
    let batch = huaidj_batch_workflow::verify_run(&run, text(&result.fact(), "sha256")?)?;
    require(
        batch.result["plan_sha256"] == p["plan_sha256"] && batch.plan["output"] == json!(run),
        "执行结果不是原转换计划",
    )?;
    let plan = ReadOnlyFile::open(Path::new(text(&p, "plan")?))?;
    require(
        plan.fact()["sha256"] == p["plan_sha256"],
        "原转换计划内容已变化",
    )?;
    require(
        execution.json()?["result_sha256"] == result.fact()["sha256"]
            && execution.json()?["run"] == json!(run),
        "执行收据与批处理结果不一致",
    )?;
    let mut r = json!({"schema":"mixtape.guided-user-report.v1","adapter_task":"convert","session":dir,"run":run,"status":batch.result["status"],"execution_status":batch.result["status"],"adapter_exit_code":e["exit_code"],"result":batch.result,"result_sha256":result.fact()["sha256"],"batch_result":result.fact(),"conversion_items":batch.result["items"],"conversion_preset":batch.plan["request"]["preset"],"conversion_options":conversion_settings(&batch.plan["request"]),"source_write":false,"rb_write":false,"source_authenticity":"unknown"});
    let mut keys = json!({"key_file":null,"key_database":null});
    for field in ["key_file", "key_database"] {
        if batch.plan["request"][field].is_object() {
            let f = bound(&batch.plan["request"][field])?;
            keys[field] = f.fact();
            f.check()?;
        }
    }
    r["conversion_key_inputs"] = keys;
    let exports = root.join("output-export.json");
    if exports.is_file() {
        let f = ReadOnlyFile::open(&exports)?;
        let v = f.json()?;
        require(
            v["schema"] == "mixtape.dj-output-export.v1"
                && v["owned_workdir"] == json!(root)
                && v["batch_result"] == result.fact(),
            "导出与原转换结果关联已变化",
        )?;
        r["export_receipt"] = f.fact();
        r["outputs"] = v["outputs"].clone();
        verify_exports(&r)?;
        f.check()?;
    } else {
        r["outputs"] = json!([]);
    }
    if saved["conversion_chain"].is_object() {
        r["conversion_chain"] = saved["conversion_chain"].clone();
        r["outputs"] = saved["outputs"].clone();
        r["conversion_items"] = saved["conversion_items"].clone();
        r["conversion_preset"] = saved["conversion_preset"].clone();
        r["conversion_summary"] = saved["conversion_summary"].clone();
        verify_chain(&r)?;
    }
    for field in ["resumed_from_recent", "retry_cancelled_before_apply"] {
        if let Some(v) = saved.get(field) {
            r[field] = v.clone();
        }
    }
    normalize(&mut r)?;
    for f in [preview, receipt, execution, result, plan] {
        f.check()?;
    }
    Ok(Observed { report: r, batch })
}
pub(super) fn apply(
    c: &Controller,
    preview: &Value,
    root: &Path,
    emit: &dyn Fn(Value),
) -> Result<Value> {
    let dir = text(preview, "preview")?;
    let expected = text(preview, "preview_sha256")?;
    // Exit 3 remains a failed conversion. Only a verified real execution can
    // turn that CLI error into a saved UI report; a rejection is still an error.
    let response = c.call(
        "apply",
        root,
        &[
            "--preview".into(),
            dir.into(),
            "--preview-sha".into(),
            expected.into(),
        ],
        emit,
    );
    let mut saved = preview.clone();
    saved["adapter_task"] = json!("convert");
    let observed = match observe(c, &saved) {
        Ok(v) => v,
        Err(e) => return Err(response.err().unwrap_or(e)),
    };
    let mut report = observed.report;
    export_outputs(&mut report, root, &c.cancel)?;
    normalize(&mut report)?;
    Ok(report)
}
fn members(report: &Value) -> Result<Vec<Value>> {
    if report["conversion_chain"].is_object() {
        let f = bound(&report["conversion_chain"])?;
        let v = f.json()?;
        f.check()?;
        return Ok(v["members"]
            .as_array()
            .ok_or("恢复记录缺少尝试列表")?
            .clone());
    }
    Ok(vec![
        json!({"batch_result":report["batch_result"],"export_receipt":report.get("export_receipt"),"session":report["session"]}),
    ])
}
fn merged(members: &[Value]) -> Result<(Vec<Value>, Vec<Value>, bool)> {
    require(
        !members.is_empty() && members.len() <= 64,
        "恢复尝试过多，证据保留",
    )?;
    let mut items = BTreeMap::new();
    let mut outputs = vec![];
    let mut preset = None;
    let mut quality_pending = false;
    for (at, member) in members.iter().enumerate() {
        let result = bound(&member["batch_result"])?;
        let path = Path::new(text(&member["batch_result"], "path")?);
        let run = path.parent().ok_or("批处理位置缺失")?;
        require(
            path == run.join("batch-result.json"),
            "批处理记录位置不支持",
        )?;
        let batch =
            huaidj_batch_workflow::verify_run(run, text(&member["batch_result"], "sha256")?)?;
        if let Some(p) = &preset {
            require(
                *p == conversion_settings(&batch.plan["request"]),
                "恢复尝试的输出格式、设备或采样率不一致",
            )?;
        } else {
            preset = Some(conversion_settings(&batch.plan["request"]));
        }
        let rows = batch.result["items"]
            .as_array()
            .ok_or("转换结果没有逐曲记录")?;
        if rows.iter().any(|r| r["state"] == "success") && batch.result["health"]["exit_code"] != 0
        {
            quality_pending = true;
        }
        for row in rows {
            let key = source_key(&row["source"])?;
            if at > 0 {
                let old: &Value = items.get(&key).ok_or("恢复尝试新增了原任务之外的歌曲")?;
                require(
                    old["state"] != "success",
                    "已完成音乐被再次执行，请核实恢复证据",
                )?;
                require(old["source"] == row["source"], "恢复尝试的原音乐身份变化")?;
            }
            let mut v = row.clone();
            if let Some(old) = items.get(&key) {
                v["ordinal"] = old["ordinal"].clone();
            }
            items.insert(key, v);
        }
        if member["export_receipt"].is_object() {
            let e = bound(&member["export_receipt"])?;
            let document = e.json()?;
            require(
                document["batch_result"] == result.fact(),
                "导出引用了不同的转换结果",
            )?;
            let part =
                json!({"export_receipt":member["export_receipt"],"outputs":document["outputs"]});
            verify_exports(&part)?;
            for out in document["outputs"].as_array().ok_or("导出清单缺失")? {
                require(
                    rows.iter().any(|r| {
                        r["state"] == "success"
                            && r["source"] == out["source"]
                            && r["ready"] == out["core_output"]
                    }),
                    "导出音乐不属于成功结果",
                )?;
                outputs.push(out.clone());
            }
            e.check()?;
        }
        result.check()?;
    }
    let mut items: Vec<_> = items.into_values().collect();
    items.sort_by_key(|r| r["ordinal"].as_u64().unwrap_or(u64::MAX));
    Ok((items, outputs, quality_pending))
}
pub(super) fn verify_chain(report: &Value) -> Result<()> {
    let f = bound(&report["conversion_chain"])?;
    let v = f.json()?;
    let parent = Path::new(text(&report["conversion_chain"], "path")?)
        .parent()
        .ok_or("恢复记录位置缺失")?;
    require(
        v["schema"] == "mixtape.dj-conversion-chain.v1"
            && v["session"] == json!(parent)
            && v["source_write"] == false
            && v["rb_write"] == false,
        "恢复记录类型或范围不一致",
    )?;
    let (items, outputs, quality) = merged(v["members"].as_array().ok_or("恢复记录缺少尝试列表")?)?;
    require(
        json!(items) == v["items"]
            && json!(outputs) == v["outputs"]
            && v["items"] == report["conversion_items"]
            && v["outputs"] == report["outputs"]
            && v["quality_pending"] == quality,
        "恢复清单与保存的各次结果不一致",
    )?;
    let last = v["members"].as_array().unwrap().last().unwrap();
    require(
        last["batch_result"] == report["batch_result"],
        "恢复记录没有绑定当前尝试",
    )?;
    f.check()
}
fn normalize(r: &mut Value) -> Result<()> {
    let rows = r["conversion_items"]
        .as_array()
        .ok_or("转换结果没有逐曲记录")?;
    let mut s = huaidj_batch_workflow::summary(rows, r["execution_status"] == "cancelled");
    let pending = rows.iter().filter(|row| row["state"] != "success").count();
    let quality_pending = if r["conversion_chain"].is_object() {
        bound(&r["conversion_chain"])?.json()?["quality_pending"] == true
    } else {
        rows.iter().any(|row| row["state"] == "success") && r["result"]["health"]["exit_code"] != 0
    };
    if pending == 0 && quality_pending {
        s["status"] = json!("partial");
        s["exit_code"] = json!(4);
    }
    r["status"] = s["status"].clone();
    r["conversion_summary"] = s.clone();
    r["conversion_retryable"] = json!(pending > 0);
    r["conversion_remaining"] = json!(pending);
    r["quality_pending"] = json!(quality_pending);
    r["summary_text"] = json!(format!(
        "已完成 {} 首，{} 首转换未完成。{}原文件和已完成副本保留。",
        s["success"].as_u64().unwrap_or(0),
        pending,
        if quality_pending {
            "音质检查仍有未完成项，可单独检查副本。"
        } else {
            ""
        }
    ));
    Ok(())
}
pub(super) fn retry(
    c: &mut Controller,
    opened: &Value,
    id: &str,
    emit: &dyn Fn(Value),
) -> Result<()> {
    let observed = observe(c, opened)?;
    let old = &observed.report;
    let all = members(old)?;
    let request = &observed.batch.plan["request"];
    for field in ["edits", "roots", "playlists"] {
        require(
            request[field].as_array().is_some_and(Vec::is_empty),
            "这个转换包含额外编辑，请回到原任务重新审核",
        )?;
    }
    let rows = old["conversion_items"].as_array().ok_or("转换清单缺失")?;
    let pending: Vec<_> = rows.iter().filter(|r| r["state"] != "success").collect();
    require(!pending.is_empty(), "所有音乐已经完成，不需要再次转换")?;
    let (mut args, _keys) = provided_keys::args(c.provided_key.as_ref())?;
    args.extend(["--preset".into(), text(old, "conversion_preset")?.into()]);
    if let Some(device)=request["device"].as_str(){args.extend(["--device".into(),device.into()]);}
    if let Some(rate)=request["sample_rate"].as_u64(){args.extend(["--sample-rate".into(),rate.to_string()]);}
    let mut inputs = vec![];
    let mut unique = BTreeSet::new();
    for row in pending {
        require(
            unique.insert(source_key(&row["source"])?),
            "未完成音乐出现重复记录",
        )?;
        let f = bound(&row["source"])?;
        require(f.fact() == row["source"], "原音乐身份已变化，未开始重试")?;
        args.extend(["--source".into(), text(&row["source"], "path")?.into()]);
        inputs.push(f);
    }
    if c.cancel.load(Ordering::SeqCst) {
        return Err("已停止，尚未重试音乐".into());
    }
    let root = c.job(&c.output)?;
    emit(json!({"phase":"preparing","message":"只准备未完成的音乐，成功副本保持原样"}));
    let preview = c.call("prepare", &root, &args, emit)?;
    for f in &inputs {
        f.check()?;
    }
    if c.cancel.load(Ordering::SeqCst) {
        let mut held = old.clone();
        held["retry_cancelled_before_apply"] =
            json!({"preview":preview["preview"],"preview_sha256":preview["preview_sha256"]});
        held["resumed_from_recent"] = json!(id);
        held["summary_text"] = json!("已停止重试，尚未执行新预览；已完成音乐和旧证据保留。");
        c.last = Some(held);
        return Ok(());
    }
    let current = apply(c, &preview, &root, emit)?;
    let mut attempts = all;
    attempts.extend(members(&current)?);
    let (items, outputs, quality) = merged(&attempts)?;
    let session = PathBuf::from(text(&current, "session")?);
    let chain = session.join("conversion-chain.json");
    own(c, &chain)?;
    let doc = json!({"schema":"mixtape.dj-conversion-chain.v1","session":session,"owned_workdir":root,"members":attempts,"items":items,"outputs":outputs,"quality_pending":quality,"source_write":false,"rb_write":false});
    require(!chain.exists(), "恢复记录位置已被使用")?;
    huaidj_batch_workflow::save(&chain, &doc)?;
    let f = ReadOnlyFile::open(&chain)?;
    let mut result = current;
    result["conversion_chain"] = f.fact();
    result["conversion_items"] = doc["items"].clone();
    result["outputs"] = doc["outputs"].clone();
    result["resumed_from_recent"] = json!(id);
    normalize(&mut result)?;
    verify_chain(&result)?;
    f.check()?;
    c.last = Some(result);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn report(states: &[&str], health: Value) -> Value {
        json!({"conversion_items":states.iter().map(|state|json!({"state":state})).collect::<Vec<_>>(),"execution_status":"completed","result":{"health":health}})
    }
    #[test]
    fn failed_audio_is_reported_as_failed_and_can_be_retried() {
        let mut r = report(&["failed"], json!({"status":"not_run"}));
        normalize(&mut r).unwrap();
        assert_eq!(r["status"], "failed");
        assert_eq!(r["conversion_summary"]["exit_code"], 3);
        assert_eq!(r["conversion_summary"]["success"], 0);
        assert_eq!(r["conversion_remaining"], 1);
        assert_eq!(r["conversion_retryable"], true);
        assert_eq!(r["quality_pending"], false);
    }
    #[test]
    fn partial_audio_preserves_success_and_only_counts_unfinished_songs() {
        let mut r = report(&["success", "failed"], json!({"exit_code":0}));
        normalize(&mut r).unwrap();
        assert_eq!(r["status"], "partial");
        assert_eq!(r["conversion_summary"]["success"], 1);
        assert_eq!(r["conversion_remaining"], 1);
        assert_eq!(r["conversion_retryable"], true);
    }
    #[test]
    fn missing_quality_never_causes_successful_audio_to_be_reconverted() {
        for health in [json!({"status":"not_run"}), json!({"exit_code":4})] {
            let mut r = report(&["success"], health);
            normalize(&mut r).unwrap();
            assert_eq!(r["status"], "partial");
            assert_eq!(r["quality_pending"], true);
            assert_eq!(r["conversion_remaining"], 0);
            assert_eq!(r["conversion_retryable"], false);
        }
    }
    fn controller() -> Controller {
        let root = std::env::temp_dir().join(format!(
            "conversion-recovery-unit-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        Controller::new(Tool::Prepare, root.join("nonexecuted-backend.exe"), root).unwrap()
    }
    #[test]
    fn new_files_detach_the_view_but_keep_the_saved_unfinished_task() {
        let mut c = controller();
        let record = c.state.join("saved-evidence.json");
        fs::write(&record, b"saved task remains").unwrap();
        let source = c.state.join("new-generated.flac");
        fs::write(&source, b"nonexecuted synthetic input").unwrap();
        c.last = Some(json!({"adapter_task":"convert","conversion_retryable":true}));
        c.reopened_task = Some("old-task".into());
        let result = c
            .perform(
                Action::AddFiles {
                    paths: vec![source.clone()],
                },
                &|_| {},
            )
            .unwrap();
        assert!(result["report"].is_null());
        assert!(result["reopened_task"].is_null());
        assert_eq!(c.files, vec![source]);
        assert_eq!(fs::read(&record).unwrap(), b"saved task remains");
    }
    #[test]
    fn duplicate_or_invalid_addition_does_not_abandon_the_opened_task() {
        let mut c = controller();
        let old = c.state.join("old.flac");
        let new = c.state.join("new.flac");
        fs::write(&old, b"old fixture").unwrap();
        fs::write(&new, b"new fixture").unwrap();
        c.files = vec![old.clone()];
        c.last = Some(json!({"adapter_task":"convert","conversion_retryable":true}));
        c.reopened_task = Some("old-task".into());
        let before = c.snapshot();
        c.perform(Action::AddFiles { paths: vec![old] }, &|_| {})
            .unwrap();
        assert_eq!(c.snapshot(), before);
        assert!(c
            .perform(
                Action::AddFiles {
                    paths: vec![new, c.state.join("missing.flac")]
                },
                &|_| {}
            )
            .is_err());
        assert_eq!(c.snapshot(), before);
    }
}
