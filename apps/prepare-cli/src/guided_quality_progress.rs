//! Progress is checkpoint observation, never audio CAS or mastering approval.
use super::*;
fn keys(v: &Value, field: &str) -> Result<BTreeSet<String>> {
    let paths = rows(v, field)?
        .iter()
        .map(|p| p.as_str().map(key).ok_or("quality_progress_path".into()))
        .collect::<Result<Vec<_>>>()?;
    let set = paths.iter().cloned().collect::<BTreeSet<_>>();
    require(paths.len() == set.len(), "quality_progress_duplicate_paths")?;
    Ok(set)
}
fn summarize(request: &Value, observed: Option<&Value>) -> Result<Value> {
    let paths = keys(request, "sources")?;
    let items = observed
        .and_then(|v| v["items"].as_array())
        .cloned()
        .unwrap_or_default();
    if let Some(v) = observed.filter(|v| v["requested_paths"].is_array()) {
        require(
            keys(v, "requested_paths")? == paths,
            "quality_progress_scope_changed",
        )?;
    }
    let mut seen = BTreeSet::new();
    let mut counts = BTreeMap::<String, usize>::new();
    let mut explained = vec![];
    for hold in ["cache_review_holds","source_access_holds"].iter().flat_map(|field| observed.and_then(|v|v[*field].as_array()).into_iter().flatten()) {
        let k=key(text(hold,"path")?);require(paths.contains(&k)&&seen.insert(k),"quality_progress_hold_scope_or_duplicate")?;*counts.entry("unmeasured".into()).or_default()+=1;
        explained.push(json!({"path":hold["path"],"state":"unmeasured","reason":hold["reason"],"quality":null,"audio_measurement":"not_run","source_authenticity":"unknown","quality_score":null}));
    }
    for item in &items {
        let path = text(&item["fact"], "path")?;
        let k = key(path);
        require(
            paths.contains(&k) && seen.insert(k),
            "quality_progress_item_scope_or_duplicate",
        )?;
        let (state, action) = classify(&item["scan"]);
        *counts.entry(state.into()).or_default() += 1;
        explained.push(json!({"path":path,"state":state,"action":action,"scan":item["scan"],"quality":item["quality"],"spectrum":item["spectrum"],"cache_reused":item["cache_reused"],"source_authenticity":"unknown","quality_score":null}));
    }
    let processed=seen.len();let pending = paths.len() - processed;
    Ok(
        json!({"requested_unique_paths":paths.len(),"processed_paths":processed,"pending_paths":pending,"processed_percent":if paths.is_empty(){100.0}else{100.0*processed as f64/paths.len()as f64},"counts":counts,"items":explained,"cache_reused":observed.map(|v|v["cache_reused"].clone()).unwrap_or(json!(0)),"fresh_scanner_batches":observed.map(|v|v["fresh_scanner_batches"].clone()).unwrap_or(Value::Null),"measurement_status":observed.map(|v|v["status"].clone()).unwrap_or(Value::Null),"error":observed.map(|v|v["error"].clone()).unwrap_or(Value::Null),"verified":false,"source_cas":"not_run_progress_metadata_only","overall_complete":false}),
    )
}
fn aggregate(p: &Path) -> Result<Value> {
    let file = ReadOnlyFile::open(p)?;
    let value = serde_json::from_slice(&file.scan_aggregate_bytes()?).map_err(|e| e.to_string())?;
    file.check()?;
    Ok(value)
}
pub(super) fn observe(q: &Value, dir: &Path) -> Result<Value> {
    let receipt_path = dir.join("scan-receipt.json");
    let mut state = if q["empty_scope_completed"] == true {
        "completed_no_eligible_audio"
    } else {
        "preparing_or_interrupted"
    };
    let mut result = json!({"requested_unique_paths":if q["empty_scope_completed"]==true{Some(0)}else{None},"processed_paths":0,"pending_paths":if q["empty_scope_completed"]==true{Some(0)}else{None},"processed_percent":if q["empty_scope_completed"]==true{Some(100.0)}else{None},"items":[],"verified":false,"source_cas":"not_run_progress_metadata_only","overall_complete":false});
    let mut read_error = Value::Null;
    let mut checkpoint = Value::Null;
    if receipt_path.is_file() {
        let receipt = read(&receipt_path)?;
        require(
            receipt["session"] == json!(dir) && receipt["owned_workdir"] == q["owned_workdir"],
            "quality_progress_receipt_scope",
        )?;
        let request_path = Path::new(text(&receipt, "request")?);
        huaidj_audio_prepare::validate_owned_output(
            Path::new(text(q, "owned_workdir")?),
            request_path,
        )?;
        require(
            sha(request_path)? == receipt["request_sha256"],
            "scan_request_changed",
        )?;
        let request = read(request_path)?;
        require(
            request["roots"] == json!([]),
            "quality_progress_explicit_paths_only",
        )?;
        let observed = scan_recovery_cache(dir)?;
        let value = if let Some(p) = observed {
            checkpoint = json!(p);
            match aggregate(&p) {
                Ok(v) => Some(v),
                Err(e) => {
                    read_error = json!(e);
                    None
                }
            }
        } else {
            None
        };
        result = summarize(&request, value.as_ref())?;
        if value.is_none() && q["cache_only"]==true && dir.join("scanned").is_dir(){
            let mut latest=None;
            for e in fs::read_dir(dir.join("scanned")).map_err(|e|e.to_string())?{let p=e.map_err(|e|e.to_string())?.path();if let Some(n)=p.file_name().and_then(|n|n.to_str()).and_then(|s|s.strip_prefix("cache-progress-")).and_then(|s|s.strip_suffix(".json")).and_then(|s|s.parse::<usize>().ok()){if latest.as_ref().map_or(true,|(old,_)|n>*old){latest=Some((n,p));}}}
            if let Some((_,p))=latest {let v=read(&p)?;let requested=keys(&request,"sources")?.len();let processed=v["processed"].as_u64().ok_or("cache_progress_processed")?;require(v["requested"].as_u64()==Some(requested as u64)&&processed<=requested as u64 && v["fresh_scanner_batches"]==0,"cache_progress_scope")?;result["requested_unique_paths"]=json!(requested);result["processed_paths"]=json!(processed);result["pending_paths"]=json!(requested as u64-processed);result["processed_percent"]=json!(100.0*processed as f64/requested.max(1)as f64);result["cache_review_holds"]=v["held"].clone();result["fresh_scanner_batches"]=json!(0);checkpoint=json!(p);}
        }
        state = "running_or_interrupted";
        let finish_path = dir.join("scan-finish.json");
        if finish_path.is_file() {
            let finish = read(&finish_path)?;
            let execution = dir.join("execution.json");
            require(
                sha(&execution)? == finish["execution_sha256"],
                "scan_execution_changed",
            )?;
            let execution = aggregate(&execution)?;
            if value.is_none() {
                result = summarize(&request, Some(&execution))?;
            }
            state = match execution["status"].as_str() {
                Some("completed") => "completed",
                Some("partial") => "partial",
                Some("cancelled") => "cancelled",
                _ => "failed",
            };
        }
    }
    result["status"] = json!("quality_progress");
    result["task_state"] = json!(state);
    result["quality_session"] = json!(dir);
    result["playlist_id"] = q["playlist_id"].clone();
    result["selected_records"] = json!(q["selected_ids"].as_array().map_or(0, Vec::len));
    result["checkpoint"] = checkpoint;
    result["snapshot_read_error"] = read_error;
    result["cancel_requested"] = json!(dir.join("cancel.json").is_file());
    result["audio_read_attempts"] = json!(0);
    result["network_requests"] = json!(0);
    result["summary_text"]=json!(format!("检查点状态 {}：已处理 {} / {} 个独立路径，未完成 {}；缓存复用 {}。仅读取任务元数据，不推断仍在运行或已验收；完成后用 status 校验内容，取消后用 resume 在新目录继续。",state,result["processed_paths"],result["requested_unique_paths"],result["pending_paths"],result["cache_reused"]));
    Ok(result)
}
pub(super) fn view(q:&Value,dir:&Path,root:&Path)->Result<Value> {
    let result=observe(q,dir)?;
    let out=unique_dir(root,"quality-progress")?;
    finish(&out,result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn small_checkpoint_uses_bounded_aggregate_reader() {
        let p = std::env::temp_dir().join(format!(
            "huaidj-progress-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&p, b"{\"items\":[]}").unwrap();
        let file = ReadOnlyFile::open(&p).unwrap();
        assert!(file.raw_limit(128 * 1024 * 1024).is_err());
        assert_eq!(aggregate(&p).unwrap(), json!({"items":[]}));
        drop(file);
        fs::remove_file(p).unwrap();
    }
    #[test]
    fn checkpoint_keeps_failures_pending_and_unknown_separate() {
        let r = json!({"sources":["C:/one.wav","C:/bad.bin","C:/pending.wav"]});
        let v = json!({"status":"checkpoint","requested_paths":["C:/one.wav","C:/bad.bin","C:/pending.wav"],"cache_reused":1,"items":[{"fact":{"path":"C:/one.wav"},"scan":{"status":"success"},"cache_reused":true},{"fact":{"path":"C:/bad.bin"},"scan":{"status":"unsupported","error":{"detail":"unsupported"}},"cache_reused":false}]});
        let p = summarize(&r, Some(&v)).unwrap();
        assert_eq!(p["processed_paths"], 2);
        assert_eq!(p["pending_paths"], 1);
        assert_eq!(p["cache_reused"], 1);
        assert_eq!(p["verified"], false);
        assert_eq!(p["overall_complete"], false);
        assert_eq!(p["items"][1]["quality_score"], Value::Null);
        let mut bad = v.clone();
        bad["items"][1]["fact"]["path"] = json!("C:/other.wav");
        assert!(summarize(&r, Some(&bad)).is_err());
        bad = v.clone();
        bad["requested_paths"] = json!(["C:/one.wav"]);
        assert!(summarize(&r, Some(&bad)).is_err());
        bad = v;
        bad["items"][1]["fact"]["path"] = json!("c:\\ONE.wav");
        assert!(summarize(&r, Some(&bad)).is_err());
    }
}
