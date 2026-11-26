//! Bound artwork queue. Immutable query/duration plan and signed append-only events.
//! SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use huaidj_identity_cover::{
    online_cover as catalogue,
    public_source::{
        origin,
        transport::{PublicTransport, Route},
    },
};
use std::fs::OpenOptions;

const PLAN: &str = "online-cover-queue.json";
const MAX_ROWS: usize = 10_000;

fn origin_checked<T>(
    v: std::result::Result<T, huaidj_identity_cover::public_source::transport::Fault>,
) -> Result<T> {
    v.map_err(|e| format!("{}:{}", e.reason, e.stage))
}
fn signed_save(root: &Path, dir: &Path, filename: &str, mut value: Value) -> Result<()> {
    value["owned_workdir"] = json!(root);
    value["session"] = json!(dir);
    value["automatic_apply"] = json!(false);
    value["source_write"] = json!(false);
    value["rb_write"] = json!(false);
    if value["schema"] == "mixtape.history-cover-ledger.v1" {
        origin_checked(origin::seal_history_document(root, dir, &mut value))?;
    } else {
        origin_checked(origin::seal_online_queue(root, dir, &mut value))?;
    }
    save(&dir.join(filename), &value)
}
fn signed_read(root: &Path, dir: &Path, filename: &str) -> Result<Value> {
    huaidj_audio_prepare::validate_owned_output(root, dir)?;
    let value = read(&dir.join(filename))?;
    origin_checked(origin::verify_online_queue(root, dir, &value))?;
    Ok(value)
}
fn history_pin(dir: &Path) -> PathBuf {
    [
        "history-review.json",
        "history-source-log.json",
        "history-ledger.json",
    ]
    .iter()
    .map(|name| dir.join(name))
    .find(|p| p.is_file())
    .unwrap_or_else(|| dir.join("history-ledger.json"))
}
fn rows_plan(
    ledger: &Value,
    decisions: &[Value],
    skipped: &BTreeSet<String>,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let scoped = history::scoped_rows(ledger, "objects");
    require(scoped.len() <= MAX_ROWS, "online_queue_max_10000_objects")?;
    let mut seen = BTreeSet::new();
    let mut selected = vec![];
    let mut held = vec![];
    for row in scoped {
        let object_ref = text(&row, "object_ref")?;
        require(
            seen.insert(object_ref.to_owned()),
            "online_queue_ambiguous_object",
        )?;
        let reason = if row["history"]["excluded"] != false {
            Some("excluded")
        } else if ledger["worklist_scope"]["holds"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|h| {
                h["object_ref"] == object_ref && h["reason"] == "excluded_identity_or_path_alias"
            })
        {
            Some("excluded_identity_or_path_alias")
        } else if skipped.contains(object_ref) {
            Some("existing_candidate_or_saved_attempt")
        } else if decisions.iter().any(|d| d["object_ref"] == object_ref) {
            Some("saved_manual_review_preserved")
        } else if row["title"].as_str().map_or(true, |s| s.trim().is_empty())
            || row["artist"].as_str().map_or(true, |s| s.trim().is_empty())
        {
            Some("missing_title_or_artist")
        } else {
            None
        };
        if let Some(reason) = reason {
            held.push(json!({"object_ref":object_ref,"track_id":row["track_id"],"reason":reason}));
        } else {
            selected.push(json!({"object_ref":object_ref,"track_id":row["track_id"],"uuid":row["uuid"],"row_sha256":sha_value(&row)?,"metadata":online_cover::metadata(&row)}));
        }
    }
    require(
        skipped.iter().all(|r| seen.contains(r)),
        "online_queue_skip_outside_scope",
    )?;
    Ok((selected, held))
}
fn sha_value(value: &Value) -> Result<String> {
    use sha2::{Digest, Sha256};
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).map_err(|e| e.to_string())?)
    ))
}
fn planned_metadata_valid(row:&Value, item:&Value)->Result<()> {
    require(cover_query_metadata(row,&item["duration_observation"])? == item["metadata"],
        "online_queue_duration_or_metadata_changed")
}
struct QueueLock {
    _file: fs::File,
    #[cfg(not(windows))]
    path: PathBuf,
}
impl Drop for QueueLock {
    fn drop(&mut self) {
        #[cfg(not(windows))]
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}
fn lock(queue: &Path) -> Result<QueueLock> {
    let path = queue.join("writer.lock");
    huaidj_identity_cover::source_index::no_links(&path)?;
    let mut options = OpenOptions::new();
    options.write(true).read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.create(true).share_mode(0);
    }
    #[cfg(not(windows))]
    {
        options.create_new(true);
    }
    Ok(QueueLock {
        _file: options
            .open(&path)
            .map_err(|_| "online_queue_writer_busy")?,
        #[cfg(not(windows))]
        path,
    })
}
struct Saved {
    plan: Value,
    sequence: usize,
    previous: String,
    entries: BTreeMap<String, Value>,
    inflight: Option<Value>,
    run: Option<PathBuf>,
    status: String,
    network_requests: u64,
}
fn load(queue: &Path, root: &Path) -> Result<Saved> {
    let plan = signed_read(root, queue, PLAN)?;
    require(
        plan["schema"] == "mixtape.online-cover-queue.v1",
        "online_queue_schema",
    )?;
    let history_session = PathBuf::from(text(&plan, "history_session")?);
    require(
        sha(&history_pin(&history_session))? == plan["history_sha256"],
        "online_queue_history_changed",
    )?;
    let (ledger, _) = history::load(&history_session, root)?;
    require(
        plan["scope"] == ledger["worklist_scope"],
        "online_queue_scope_changed",
    )?;
    let current = history::scoped_rows(&ledger, "objects");
    let planned = rows(&plan, "rows")?;
    require(planned.len() <= MAX_ROWS, "online_queue_row_bound")?;
    for item in planned {
        let found = current
            .iter()
            .filter(|r| r["object_ref"] == item["object_ref"])
            .collect::<Vec<_>>();
        require(
            found.len() == 1
                && found[0]["history"]["excluded"] == false
                && sha_value(found[0])? == item["row_sha256"],
            "online_queue_identity_changed",
        )?;
        planned_metadata_valid(found[0], item)?;
    }
    let mut saved = Saved {
        plan,
        sequence: 0,
        previous: sha(&queue.join(PLAN))?,
        entries: BTreeMap::new(),
        inflight: None,
        run: None,
        status: "pending".into(),
        network_requests: 0,
    };
    let directory = queue.join("events");
    huaidj_identity_cover::source_index::no_links(&directory)?;
    let mut files = fs::read_dir(&directory)
        .map_err(|e| e.to_string())?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;
    files.retain(|p| p.extension().is_some_and(|e| e == "json"));
    files.sort();
    require(
        files.len() <= MAX_ROWS * 4 + 10_000,
        "online_queue_event_bound",
    )?;
    for path in files {
        let event = signed_read(
            root,
            &directory,
            path.file_name()
                .and_then(|p| p.to_str())
                .ok_or("online_queue_event_name")?,
        )?;
        require(
            path.file_stem().and_then(|p| p.to_str())
                == Some(format!("{:010}", saved.sequence).as_str())
                && event["sequence"] == saved.sequence
                && event["previous_sha256"] == saved.previous
                && event["queue"] == json!(queue),
            "online_queue_event_chain_changed",
        )?;
        apply_event(&mut saved, &event)?;
        saved.previous = sha(&path)?;
        saved.sequence += 1;
    }
    Ok(saved)
}
fn apply_event(saved: &mut Saved, event: &Value) -> Result<()> {
    match event["kind"].as_str() {
        Some("run") => {
            saved.run = Some(PathBuf::from(text(event, "run")?));
            saved.status = "running".into();
        }
        Some("inflight") => {
            require(saved.inflight.is_none(), "online_queue_two_inflight")?;
            saved.inflight = Some(event.clone());
        }
        Some("result") => {
            let object_ref = text(event, "object_ref")?.to_owned();
            require(
                saved
                    .inflight
                    .as_ref()
                    .is_some_and(|i| i["object_ref"] == object_ref),
                "online_queue_result_without_request",
            )?;
            saved.entries.insert(object_ref, event.clone());
            saved.inflight = None;
            saved.network_requests += event["network_requests"].as_u64().unwrap_or(0);
        }
        Some("held") => {
            let object_ref = text(event, "object_ref")?.to_owned();
            require(
                saved
                    .inflight
                    .as_ref()
                    .is_some_and(|i| i["object_ref"] == object_ref),
                "online_queue_hold_without_request",
            )?;
            saved.entries.insert(object_ref, event.clone());
            saved.inflight = None;
        }
        Some("end") => {
            saved.status = text(event, "status")?.into();
        }
        _ => return Err("online_queue_event_kind".into()),
    }
    Ok(())
}
fn append(queue: &Path, root: &Path, saved: &mut Saved, mut event: Value) -> Result<()> {
    let directory = queue.join("events");
    event["queue"] = json!(queue);
    event["sequence"] = json!(saved.sequence);
    event["previous_sha256"] = json!(saved.previous);
    event["schema"] = json!("mixtape.online-cover-event.v1");
    let temp = format!(
        "event-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    );
    signed_save(root, &directory, &temp, event.clone())?;
    let path = directory.join(format!("{:010}.json", saved.sequence));
    require(!path.exists(), "online_queue_event_already_exists")?;
    fs::rename(directory.join(&temp), &path).map_err(|e| e.to_string())?;
    // Use the published envelope both immediately and after a restart. Keeping
    // an unsigned in-memory variant made otherwise identical readbacks differ.
    let stored = signed_read(
        root,
        &directory,
        path.file_name()
            .and_then(|p| p.to_str())
            .ok_or("online_queue_event_name")?,
    )?;
    apply_event(saved, &stored)?;
    saved.previous = sha(&path)?;
    saved.sequence += 1;
    Ok(())
}
fn request_valid(item: &Value, request: &Value, history_session: &Value) -> bool {
    request["object_ref"] == item["object_ref"]
        && request["track_id"] == item["track_id"]
        && request["uuid"] == item["uuid"]
        && request["metadata"] == item["metadata"]
        && request["duration_observation"] == item["duration_observation"]
        && request["history_session"] == *history_session
}
fn result_event(saved: &Saved, inflight: &Value, root: &Path) -> Result<Value> {
    let item = rows(&saved.plan, "rows")?
        .iter()
        .find(|r| r["object_ref"] == inflight["object_ref"])
        .ok_or("online_queue_result_object")?;
    let session = PathBuf::from(text(inflight, "result_session")?);
    huaidj_audio_prepare::validate_owned_output(root, &session)?;
    require(
        sha(&session.join("online-request.json"))? == inflight["request_sha256"],
        "online_queue_request_changed",
    )?;
    let request = read(&session.join("online-request.json"))?;
    if request["duration_observation"].is_object() { origin_checked(origin::verify_online_queue(root,&session,&request))?; }
    require(
        request_valid(item, &request, &saved.plan["history_session"]),
        "online_queue_request_identity_changed",
    )?;
    let result = read(&session.join("online-result.json"))?;
    origin_checked(catalogue::verify_result(root, &session, &result))?;
    require(
        result["raw_metadata"] == item["metadata"]
            && result["acquisition_policy"] == "mixtape.cover-catalogue-identity.v2",
        "online_queue_result_metadata_changed",
    )?;
    let offline_miss = request["route"] == "offline"
        && result["ready_images"] == 0
        && result["providers"].as_array().is_some_and(|p| {
            !p.is_empty()
                && p.iter()
                    .all(|p| matches!(p["fault"]["reason"].as_str(), Some("cacheMiss" | "stale")))
        });
    let state = if offline_miss {
        json!("offline_cache_miss")
    } else if result["status"] == "cancelled" && result["ready_images"] == 0 {
        json!("cancelled_pending")
    } else {
        result["status"].clone()
    };
    let mut event=json!({"kind":"result","object_ref":item["object_ref"],"track_id":item["track_id"],"uuid":item["uuid"],"state":state,"result_session":session,"result_sha256":sha(&session.join("online-result.json"))?,"request_sha256":inflight["request_sha256"],"route":request["route"],"network_requests":result["network_requests"],"ready_images":result["ready_images"]});
    if item.get("duration_observation").is_some() {event["duration_observation"]=item["duration_observation"].clone();}
    Ok(event)
}
// Eligibility is derived from the complete product-signed result after exact
// request/result/plan checks, never from a journal state or a reported zero count.
fn transient_recovery_eligible(result: &Value) -> bool {
    if result["schema"]!="mixtape.online-cover-search.v1" || result["status"]!="no_confirmable_image"
        || result["ready_images"].as_u64()!=Some(0)
        || result["candidates"].as_array().is_none_or(|c|!c.is_empty()) {
        return false;
    }
    let Some(providers)=result["providers"].as_array().filter(|p|!p.is_empty() && p.len()<=3) else{return false};
    let mut seen=BTreeSet::new();
    providers.iter().all(|provider|{
        let Some(name)=provider["provider"].as_str() else{return false};
        if !matches!(name,"netease_public_web"|"qq_public_web"|"theaudiodb_free_development")
            || !seen.insert(name) || provider.get("returned").is_some() || provider["same_request_retry"]!=false {
            return false;
        }
        let Ok(f)=serde_json::from_value::<huaidj_identity_cover::public_source::transport::Fault>(provider["fault"].clone()) else{return false};
        f.redirect.is_none() && !f.stage.trim().is_empty() && match f.reason.as_str(){
            "timeout"|"unreachable"=>f.http_status.is_none(),
            "rateLimit"=>f.http_status==Some(429),
            "providerBusy"=>f.http_status.is_some_and(|s|(500..=599).contains(&s)),
            _=>false,
        }
    })
}
fn revalidated_result(saved: &Saved, entry: &Value, root: &Path) -> Result<Value> {
    require(entry["kind"]=="result","online_queue_saved_result_kind")?;
    let expected=result_event(saved,entry,root)?;
    for field in ["object_ref","track_id","uuid","state","result_session","request_sha256","result_sha256","network_requests","ready_images","route","duration_observation"] {
        require(entry[field]==expected[field],"online_queue_saved_event_changed")?;
    }
    let dir=PathBuf::from(text(entry,"result_session")?);
    require(sha(&dir.join("online-result.json"))?==entry["result_sha256"],"online_queue_saved_result_changed")?;
    let result=read(&dir.join("online-result.json"))?;
    origin_checked(catalogue::verify_result(root,&dir,&result))?;
    let row=rows(&saved.plan,"rows")?.iter().find(|r|r["object_ref"]==entry["object_ref"]).ok_or("online_queue_saved_result_object")?;
    require(result["raw_metadata"]==row["metadata"],"online_queue_saved_result_metadata")?;
    Ok(result)
}
fn cancelled_before_transport_recovery_eligible(entry:&Value,result:&Value,root:&Path)->Result<bool>{
    if entry["state"]!="cancelled_pending" || entry["route"]!="direct" || result["route"]!="direct" {return Ok(false);}
    let session=PathBuf::from(text(entry,"result_session")?);
    // Caller first revalidates the exact signed request/result/event/plan. The SDK
    // then reads every concrete outcome with this same owned cache and query.
    origin_checked(catalogue::verified_cancelled_before_transport(root,&session,&root.join("online-cover-cache"),result))
}
fn report(queue: &Path, root: &Path, saved: &Saved) -> Result<Value> {
    let mut items = vec![];
    let mut ready = 0;
    for row in rows(&saved.plan, "rows")? {
        let mut item=saved.entries.get(text(row,"object_ref")?).cloned().unwrap_or(json!({"object_ref":row["object_ref"],"track_id":row["track_id"],"uuid":row["uuid"],"state":"pending"}));
        item["transient_recovery_eligible"]=json!(false);
        item["cancelled_before_transport_recovery_eligible"]=json!(false);
        if item["kind"] == "result" {
            let result=revalidated_result(saved,&item,root)?;
            item["transient_recovery_eligible"]=json!(transient_recovery_eligible(&result));
            item["cancelled_before_transport_recovery_eligible"]=json!(cancelled_before_transport_recovery_eligible(&item,&result,root)?);
            let candidates = result["candidates"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| c["state"] == "review_required")
                .cloned()
                .collect::<Vec<_>>();
            ready += candidates.len();
            item["online_cover"] = json!({"status":result["status"],"ready_images":candidates.len(),"candidates":candidates,"providers":result["providers"]});
        }
        if item["kind"]=="result" && item["state"]=="cancelled_pending" && item["cancelled_before_transport_recovery_eligible"]!=true {
            // Keep legacy Offline behavior; only full typed proof permits Direct.
            item["direct_hold_reason"]=json!("saved_cancelled_pending_not_replayed_direct");
        }
        if row.get("duration_observation").is_some() { item["duration_observation"]=row["duration_observation"].clone(); }
        item["query_metadata"]=row["metadata"].clone();
        items.push(item);
    }
    let pending = items
        .iter()
        .filter(|i| {
            matches!(
                i["state"].as_str(),
                Some("pending" | "offline_cache_miss" | "cancelled_pending")
            )
        })
        .count();
    let recoverable_transient_failures=items.iter().filter(|i|i["transient_recovery_eligible"]==true).count();
    let direct_cancelled_held=items.iter().filter(|i|i["kind"]=="result" && i["state"]=="cancelled_pending" && i["cancelled_before_transport_recovery_eligible"]!=true).count();
    let direct_resume_available=items.iter().any(|i|
        saved.inflight.as_ref().is_none_or(|inflight|inflight["object_ref"]!=i["object_ref"])
            && (i["transient_recovery_eligible"]==true || i["cancelled_before_transport_recovery_eligible"]==true || (i["kind"]!="held" && matches!(i["state"].as_str(),Some("pending"|"offline_cache_miss")))));
    let held = items.iter().filter(|i| i["kind"] == "held").count();
    let known_network_count = held == 0 && saved.inflight.is_none();
    let audio_read_attempts=rows(&saved.plan,"rows")?.iter().map(|r|r["duration_observation"]["current_audio_read_attempts"].as_u64().or(r["duration_observation"]["audio_read_attempts"].as_u64()).unwrap_or(0)).sum::<u64>();
    let source_binding_revalidation_attempts=rows(&saved.plan,"rows")?.iter().map(|r|r["duration_observation"]["source_binding_revalidation_attempts"].as_u64().unwrap_or(0)).sum::<u64>();
    // Exit-code semantics for automation: only a fully completed run is 0. A
    // cancelled run is 5. Everything else that still has outstanding, held or
    // recoverable work (including a provider-stopped or never-finished run) is
    // 4 (partial / needs human). Hard errors keep the dispatcher's rejected
    // exit 2 in guided.rs; this command cannot report a 3 from a saved queue.
    let exit_code = if saved.status == "cancelled_saved" {
        5
    } else if saved.status == "completed_saved_candidates"
        && pending == 0
        && held == 0
        && recoverable_transient_failures == 0
    {
        0
    } else {
        4
    };
    Ok(
        json!({"status":saved.status,"exit_code":exit_code,"online_cover_queue":queue,"queue_plan_sha256":sha(&queue.join(PLAN))?,"history_session":saved.plan["history_session"],"scope":saved.plan["scope"],"items":items,"skipped":saved.plan["skipped"],"selected":rows(&saved.plan,"rows")?.len(),"processed":saved.entries.len(),"pending":pending,"held":held,"ready_images":ready,"network_requests":saved.network_requests,"network_requests_is_complete":known_network_count,"resume_available":pending>0 || saved.inflight.is_some() || recoverable_transient_failures>0,"direct_resume_available":direct_resume_available,"recoverable_transient_failures":recoverable_transient_failures,"direct_cancelled_held":direct_cancelled_held,"direct_cancelled_hold_reason":if direct_cancelled_held>0{Some("saved_cancelled_pending_not_replayed_direct")}else{None},"inflight":saved.inflight,"audio_read_attempts":audio_read_attempts,"audio_read_attempts_is_cumulative":true,"audio_read_attempts_scope":"current_observation_cost_cumulative_for_this_queue_plan","source_binding_revalidation_attempts":source_binding_revalidation_attempts,"audio_read_attempts_basis":"current_logical_probe_decode_attempts_excludes_separate_source_sha_revalidation","encrypted_original_required":false,"automatic_apply":false,"verified_identifier":false,"source_write":false,"rb_write":false,"summary_text":format!("封面查找已保存：{} 首已处理，{} 张图片待核对，{} 首尚未查找，{} 首中断或待核实。原音乐和曲库保持；已有结果保留，已确认的暂时网络问题可继续，取消或未知请求不盲目重发。",saved.entries.len(),ready,pending,held)}),
    )
}
pub(super) fn batch(a: &Args, root: &Path) -> Result<Value> {
    let inspect_duration=cover_duration::requested(a)?;
    let history_session = a.path("--run")?;
    let (ledger, decisions) = history::load(&history_session, root)?;
    let mut skipped = a
        .many("--skip-track-id")
        .into_iter()
        .collect::<BTreeSet<_>>();
    if let Some(p) = a.opt("--skip-manifest") {
        let p = PathBuf::from(p);
        huaidj_audio_prepare::validate_owned_output(root, &p)?;
        require(
            sha(&p)? == a.get("--skip-sha")?,
            "online_queue_skip_manifest_changed",
        )?;
        let document = read(&p)?;
        require(
            document["schema"] == "mixtape.online-cover-skip.v1",
            "online_queue_skip_schema",
        )?;
        for r in rows(&document, "objects")? {
            skipped.insert(r.as_str().ok_or("online_queue_skip_ref")?.into());
        }
    }
    let (mut selected, skipped) = rows_plan(&ledger, &decisions, &skipped)?;
    let queue = unique_dir(root, "online-cover-queue")?;
    fs::create_dir(queue.join("events")).map_err(|e| e.to_string())?;
    if inspect_duration {
        let marker=a.opt("--cancel-marker").map(PathBuf::from).unwrap_or_else(||queue.join("duration-cancel.json"));
        huaidj_audio_prepare::validate_owned_output(root,&marker)?;
        let scoped=history::scoped_rows(&ledger,"objects");
        let total=selected.len();
        for (index,item) in selected.iter_mut().enumerate() {
            note(marker.parent().ok_or("cover_duration_cancel_parent")?,&format!("正在核验封面时长：{} / {} 首；仅缺少时长时只读解码，原文件及曲库不改写",index+1,total))?;
            let found=scoped.iter().filter(|r|r["object_ref"]==item["object_ref"]).collect::<Vec<_>>();
            require(found.len()==1,"online_queue_duration_object_ambiguous")?;
            let dir=unique_dir(&queue,"duration-observation")?;
            let observation=cover_duration::cached_observe(found[0],root,&dir,&marker)?;
            item["metadata"]=cover_query_metadata(found[0],&observation)?;
            item["duration_observation"]=observation;
            save(&dir.join("duration-observation.json"),&json!({"schema":"mixtape.cover-duration-checkpoint.v1","object_ref":item["object_ref"],"row_sha256":item["row_sha256"],"metadata":item["metadata"],"duration_observation":item["duration_observation"],"source_write":false,"rb_write":false,"automatic_apply":false}))?;
        }
    }
    signed_save(
        root,
        &queue,
        PLAN,
        json!({"schema":"mixtape.online-cover-queue.v1","history_session":history_session,"history_sha256":sha(&history_pin(&history_session))?,"scope":ledger["worklist_scope"],"rows":selected,"skipped":skipped,"automatic_apply":false,"source_write":false,"rb_write":false}),
    )?;
    execute(a, root, &queue)
}
fn execute(a: &Args, root: &Path, queue: &Path) -> Result<Value> {
    let route = Route::parse(a.opt("--route").unwrap_or("direct"))?;
    huaidj_audio_prepare::validate_owned_output(root, queue)?;
    let header = signed_read(root, queue, PLAN)?;
    require(
        header["schema"] == "mixtape.online-cover-queue.v1",
        "online_queue_schema",
    )?;
    let _lock = lock(queue)?;
    let mut saved = load(queue, root)?;
    let run = unique_dir(root, "online-cover-run")?;
    let cancel = run.join("cancel.json");
    signed_save(
        root,
        &run,
        "online-cover-run.json",
        json!({"schema":"mixtape.online-cover-run.v1","queue":queue,"queue_plan_sha256":sha(&queue.join(PLAN))?,"cancel_marker":cancel,"route":route}),
    )?;
    if let Some(inflight) = saved.inflight.clone() {
        let result = PathBuf::from(text(&inflight, "result_session")?).join("online-result.json");
        if result.is_file()
            && serde_json::from_slice::<Value>(
                &ReadOnlyFile::open(&result)?.raw_limit(32 * 1024 * 1024)?,
            )
            .is_ok()
        {
            let recovered = result_event(&saved, &inflight, root)?;
            append(queue, root, &mut saved, recovered)?;
        } else {
            append(
                queue,
                root,
                &mut saved,
                json!({"kind":"held","object_ref":inflight["object_ref"],"state":"interrupted_request_held","reason":"network_outcome_unknown_not_replayed","result_session":inflight["result_session"]}),
            )?;
        }
    }
    append(
        queue,
        root,
        &mut saved,
        json!({"kind":"run","run":run,"route":route}),
    )?;
    note(&run,"正在查找缺失封面；每首单独保存，停止后可续查。使用已核验的曲库资料和时长；续查不重复读取音乐。")?;
    let items = rows(&saved.plan, "rows")?.clone();
    let mut state = "completed_saved_candidates";
    for item in items {
        if let Some(old) = saved.entries.get(text(&item, "object_ref")?) {
            if old["kind"]!="result" {continue;}
            let result=revalidated_result(&saved,old,root)?;
            let retry=match old["state"].as_str(){
                Some("offline_cache_miss")=>route!=Route::Offline,
                Some("cancelled_pending")=>route==Route::Offline || (route==Route::Direct && cancelled_before_transport_recovery_eligible(old,&result,root)?),
                _=>route==Route::Direct && transient_recovery_eligible(&result),
            };
            if !retry {continue;}
        }
        if cancel.exists() {
            state = "cancelled_saved";
            break;
        }
        let session = unique_dir(root, "online-cover")?;
        let mut request=json!({"schema":"mixtape.online-cover-request.v1","history_session":saved.plan["history_session"],"object_ref":item["object_ref"],"track_id":item["track_id"],"uuid":item["uuid"],"metadata":item["metadata"],"route":route});
        if item.get("duration_observation").is_some() {
            request["duration_observation"]=item["duration_observation"].clone();request["owned_workdir"]=json!(root);request["session"]=json!(&session);
            request["automatic_apply"]=json!(false);request["source_write"]=json!(false);request["rb_write"]=json!(false);
            origin_checked(origin::seal_online_queue(root,&session,&mut request))?;
        }
        save(&session.join("online-request.json"),&request)?;
        let event = json!({"kind":"inflight","object_ref":item["object_ref"],"result_session":session,"request_sha256":sha(&session.join("online-request.json"))?});
        append(queue, root, &mut saved, event.clone())?;
        note(
            &run,
            &format!(
                "正在查找第 {} / {} 首；此前结果已保存",
                saved.entries.len() + 1,
                rows(&saved.plan, "rows")?.len()
            ),
        )?;
        let metadata =
            serde_json::from_value(item["metadata"].clone()).map_err(|e| e.to_string())?;
        match catalogue::search(
            &metadata,
            &session,
            &root.join("online-cover-cache"),
            root,
            &cancel,
            route.clone(),
            &mut PublicTransport::new(route.clone()),
        ) {
            Ok(result) => {
                let entry = result_event(&saved, &event, root)?;
                append(queue, root, &mut saved, entry)?;
                if cancel.exists() || result["status"] == "cancelled" {
                    state = "cancelled_saved";
                    break;
                }
                let faults = result["providers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p["fault"]["reason"].as_str())
                    .collect::<Vec<_>>();
                if faults.iter().any(|f| {
                    matches!(
                        *f,
                        "held"
                            | "cacheTamper"
                            | "originUnproven"
                            | "rateLimit"
                            | "providerBusy"
                            | "refusal"
                    )
                }) || (!faults.is_empty()
                    && faults.len() == result["providers"].as_array().map_or(0, Vec::len)
                    && route != Route::Offline)
                {
                    state = "provider_stopped_saved";
                    break;
                }
            }
            Err(fault) => {
                append(
                    queue,
                    root,
                    &mut saved,
                    json!({"kind":"held","object_ref":item["object_ref"],"state":"search_held","reason":fault.reason,"stage":fault.stage,"result_session":session}),
                )?;
                state = "provider_stopped_saved";
                break;
            }
        }
    }
    if state == "completed_saved_candidates"
        && saved
            .entries
            .values()
            .any(|e| e["state"] == "offline_cache_miss")
    {
        state = "offline_saved";
    }
    append(
        queue,
        root,
        &mut saved,
        json!({"kind":"end","status":state}),
    )?;
    finish(&run, report(queue, root, &saved)?)
}
fn queue_from(a: &Args, root: &Path) -> Result<PathBuf> {
    let run = a.path("--run")?;
    if run.join(PLAN).is_file() {
        return Ok(run);
    }
    let header = signed_read(root, &run, "online-cover-run.json")?;
    require(
        header["schema"] == "mixtape.online-cover-run.v1",
        "online_queue_run_schema",
    )?;
    let queue = PathBuf::from(text(&header, "queue")?);
    require(
        sha(&queue.join(PLAN))? == header["queue_plan_sha256"],
        "online_queue_plan_changed",
    )?;
    Ok(queue)
}
pub(super) fn control(a: &Args, root: &Path, op: &str) -> Result<Value> {
    let queue = queue_from(a, root)?;
    if op == "resume" {
        return execute(a, root, &queue);
    }
    let saved = load(&queue, root)?;
    if op == "cancel" {
        let run = if a.path("--run")?.join("online-cover-run.json").is_file() {
            a.path("--run")?
        } else {
            saved.run.clone().ok_or("online_queue_no_active_run")?
        };
        let header = signed_read(root, &run, "online-cover-run.json")?;
        require(
            header["queue"] == json!(queue),
            "online_queue_cancel_scope_changed",
        )?;
        let marker = PathBuf::from(text(&header, "cancel_marker")?);
        huaidj_audio_prepare::validate_owned_output(root, &marker)?;
        require(
            marker == run.join("cancel.json"),
            "online_queue_cancel_marker_changed",
        )?;
        if marker.exists() {
            require(
                read(&marker)?["cancel_requested"] == true,
                "online_queue_cancel_marker_invalid",
            )?;
        } else {
            save(&marker, &json!({"cancel_requested":true}))?;
        }
        return Ok(
            json!({"status":"cancel_requested","marker":marker,"online_cover_queue":queue,"summary_text":"已请求停止封面查找；已完成候选和中断状态将保留。"}),
        );
    }
    require(op == "status", "online_queue_status_cancel_resume_only")?;
    let dir = unique_dir(root, "online-cover-status")?;
    finish(&dir, report(&queue, root, &saved)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use huaidj_identity_cover::public_source::transport::{fault, Fault, Reply, Transport};
    /// Loud-skip guard for tests that need an owned on-disk scratch root.
    /// Set `MIXTAPE_TEST_DATA_ROOT` to a directory this suite may write into
    /// (example: `D:/mixtape-tests`); unset -> prints a SKIPPED notice and
    /// returns None. `MIXTAPE_TEST_DATA_ROOT_REQUIRED=1` fails instead.
    fn owned_root(case: &str) -> Option<PathBuf> {
        if let Some(value) = std::env::var_os("MIXTAPE_TEST_DATA_ROOT") {
            if !value.is_empty() {
                return Some(PathBuf::from(value));
            }
        }
        if std::env::var_os("MIXTAPE_TEST_DATA_ROOT_REQUIRED").as_deref()
            == Some(std::ffi::OsStr::new("1"))
        {
            panic!(
                "missing MIXTAPE_TEST_DATA_ROOT for {case}: set it to the owned scratch root (example: D:\\mixtape-tests)"
            );
        }
        eprintln!(
            "SKIPPED {case}: MIXTAPE_TEST_DATA_ROOT is not set.\n  \
             Set it to the owned scratch root this suite may write into, e.g.\n    \
             cmd.exe:    set \"MIXTAPE_TEST_DATA_ROOT=D:\\mixtape-tests\"\n    \
             PowerShell: $env:MIXTAPE_TEST_DATA_ROOT = 'D:\\mixtape-tests'\n  \
             With it unset these file-writing tests skip by design; set \
             MIXTAPE_TEST_DATA_ROOT_REQUIRED=1 to fail instead."
        );
        None
    }

    struct QueueFaultTransport { reason:String, status:Option<u32>, calls:usize, candidate_mode:Option<&'static str> }
    impl Transport for QueueFaultTransport {
        fn get(&mut self,url:&str,_:usize,_:&Path)->std::result::Result<Reply,Fault>{
            self.calls+=1;
            if url.contains("/search/get/web?") && self.candidate_mode.is_some() {
                let title=if self.candidate_mode==Some("conflict"){"Song (Different Remix)"}else{"Song (DJ Remix)"};
                let body=serde_json::to_vec(&json!({"code":200,"result":{"songs":[{"id":1,"name":title,"artists":[{"name":"Artist"}],"album":{"name":"Album","picUrl":"https://p2.music.126.net/queue-fixture/1.jpg"},"duration":200000}]}})).unwrap();
                return Ok(Reply{status:200,content_type:"application/json".into(),redirects:vec![],final_url:url.into(),redirect_evidence:vec![],body});
            }
            let mut f=fault(&self.reason,"queue_mock_transport_entered");f.http_status=self.status;Err(f)
        }
    }
    fn produced_failure_queue(t:&mut impl Transport)->Option<(PathBuf,PathBuf,PathBuf,Vec<PathBuf>)>{
        produced_queue_with_end(t,"provider_stopped_saved")
    }
    fn produced_queue_with_end(t:&mut impl Transport,end:&str)->Option<(PathBuf,PathBuf,PathBuf,Vec<PathBuf>)>{
        let Some((root,history_dir))=fixture() else {return None;};let queue=planned_queue(&root,&history_dir);let mut saved=load(&queue,&root).unwrap();let mut sessions=vec![];
        for item in rows(&saved.plan,"rows").unwrap().clone(){
            let session=unique_dir(&root,"produced-failure").unwrap();
            // Product legacy metadata-only request: its exact bytes are bound by signed
            // inflight, followed by a catalogue::search signed result. No HTTPS claim.
            save(&session.join("online-request.json"),&json!({"schema":"mixtape.online-cover-request.v1","object_ref":item["object_ref"],"track_id":item["track_id"],"uuid":item["uuid"],"history_session":history_dir,"metadata":item["metadata"],"route":"direct"})).unwrap();
            let inflight=json!({"kind":"inflight","object_ref":item["object_ref"],"result_session":session,"request_sha256":sha(&session.join("online-request.json")).unwrap()});
            append(&queue,&root,&mut saved,inflight.clone()).unwrap();let metadata=serde_json::from_value(item["metadata"].clone()).unwrap();
            catalogue::search(&metadata,&session,&root.join("online-cover-cache"),&root,&session.join("cancel.json"),Route::Direct,t).unwrap();
            let event=result_event(&saved,&inflight,&root).unwrap();append(&queue,&root,&mut saved,event).unwrap();sessions.push(session);
        }
        append(&queue,&root,&mut saved,json!({"kind":"end","status":end})).unwrap();Some((root,history_dir,queue,sessions))
    }
    fn preserved_queue_bytes(root:&Path,history_dir:&Path,queue:&Path,sessions:&[PathBuf])->Vec<(PathBuf,Vec<u8>)>{
        let mut paths=vec![history_pin(history_dir),queue.join(PLAN)];for field in ["inventory","audit","catalog"]{paths.push(root.join(format!("{field}.json")));}
        for entry in fs::read_dir(queue.join("events")).unwrap(){let p=entry.unwrap().path();if p.extension().is_some_and(|e|e=="json"){paths.push(p);}}
        for session in sessions{paths.push(session.join("online-request.json"));paths.push(session.join("online-result.json"));}
        paths.into_iter().map(|p|{let b=fs::read(&p).unwrap();(p,b)}).collect()
    }
    fn assert_preserved_queue_bytes(pins:&[(PathBuf,Vec<u8>)]){for (path,bytes) in pins{assert_eq!(&fs::read(path).unwrap(),bytes,"old immutable bytes: {}",path.display());}}
    #[test]
    fn signed_transient_result_is_derived_recoverable_without_reinterpreting_old_event_state(){
        let mut t=QueueFaultTransport{reason:"timeout".into(),status:None,calls:0,candidate_mode:None};let Some((root,history_dir,queue,sessions))=produced_failure_queue(&mut t) else {return;};
        let saved=load(&queue,&root).unwrap();let old_entries=saved.entries.clone();let old_sequence=saved.sequence;let pins=preserved_queue_bytes(&root,&history_dir,&queue,&sessions);
        let result=report(&queue,&root,&saved).unwrap();assert_eq!(result["pending"],0);assert_eq!(result["processed"],2);assert_eq!(result["ready_images"],0);
        assert_eq!(result["exit_code"],4,"a provider-stopped queue with recoverable work is not success");
        assert_eq!(result["network_requests"],t.calls);assert_eq!(result["network_requests_is_complete"],true);assert_eq!(result["recoverable_transient_failures"],2);assert_eq!(result["resume_available"],true);
        for item in result["items"].as_array().unwrap(){let old=&old_entries[item["object_ref"].as_str().unwrap()];assert_eq!(item["state"],old["state"]);assert_eq!(item["result_session"],old["result_session"]);assert_eq!(item["transient_recovery_eligible"],true);assert_eq!(item["query_metadata"],saved.plan["rows"][0]["metadata"]);}
        let reopened=load(&queue,&root).unwrap();assert_eq!(reopened.sequence,old_sequence);assert_eq!(reopened.entries,old_entries);assert_eq!(report(&queue,&root,&reopened).unwrap(),result);assert_preserved_queue_bytes(&pins);
    }
    #[test]
    fn direct_resume_makes_new_legal_session_but_fresh_failure_backoff_performs_zero_new_gets(){
        let mut t=QueueFaultTransport{reason:"timeout".into(),status:None,calls:0,candidate_mode:None};let Some((root,history_dir,queue,sessions))=produced_failure_queue(&mut t) else {return;};
        let before=report(&queue,&root,&load(&queue,&root).unwrap()).unwrap();let old_gets=before["network_requests"].as_u64().unwrap();let pins=preserved_queue_bytes(&root,&history_dir,&queue,&sessions);
        // Identical signed metadata/root cache URLs were just populated by mock failures.
        // Their existing 300-second hold ensures this new Direct session issues zero GETs.
        let resumed=control(&args(&queue,"direct"),&root,"resume").unwrap();assert_eq!(resumed["network_requests"],old_gets);assert_eq!(resumed["network_requests_is_complete"],true);
        assert_ne!(resumed["items"][0]["result_session"],before["items"][0]["result_session"],"new legal request session required for verified transient recovery");
        let new_session=PathBuf::from(resumed["items"][0]["result_session"].as_str().unwrap());let request=read(&new_session.join("online-request.json")).unwrap();let result=read(&new_session.join("online-result.json")).unwrap();
        assert_eq!(request["route"],"direct");assert_eq!(request["metadata"],before["items"][0]["query_metadata"]);assert_eq!(result["network_requests"],0);catalogue::verify_result(&root,&new_session,&result).unwrap();
        assert_eq!(resumed["recoverable_transient_failures"],2);assert_eq!(resumed["resume_available"],true);assert_preserved_queue_bytes(&pins);
    }
    #[test]
    fn derived_recovery_accepts_only_confirmed_transient_fault_status_combinations(){
        for(reason,status)in[("timeout",None),("unreachable",None),("rateLimit",Some(429)),("providerBusy",Some(503))]{
            let mut t=QueueFaultTransport{reason:reason.into(),status,calls:0,candidate_mode:None};let Some((root,_,queue,_))=produced_failure_queue(&mut t) else {return;};let result=report(&queue,&root,&load(&queue,&root).unwrap()).unwrap();
            assert_eq!(result["recoverable_transient_failures"],2,"{reason} {status:?}");assert!(result["items"].as_array().unwrap().iter().all(|i|i["transient_recovery_eligible"]==true));
        }
        for(reason,status)in[("timeout",Some(408)),("rateLimit",None),("rateLimit",Some(403)),("providerBusy",None),("refusal",Some(403)),("held",None),("cancelled",None)]{
            let mut t=QueueFaultTransport{reason:reason.into(),status,calls:0,candidate_mode:None};let Some((root,_,queue,_))=produced_failure_queue(&mut t) else {return;};let result=report(&queue,&root,&load(&queue,&root).unwrap()).unwrap();
            assert_eq!(result["recoverable_transient_failures"].as_u64().unwrap_or(0),0,"{reason} {status:?}");assert!(result["items"].as_array().unwrap().iter().all(|i|!i["transient_recovery_eligible"].as_bool().unwrap_or(false)));
        }
    }
    #[test]
    fn signed_partial_and_metadata_conflict_candidates_are_preserved_and_not_recoverable(){
        for mode in["partial","conflict"]{
            let mut t=QueueFaultTransport{reason:"timeout".into(),status:None,calls:0,candidate_mode:Some(mode)};let Some((root,history_dir,queue,sessions))=produced_failure_queue(&mut t) else {return;};let pins=preserved_queue_bytes(&root,&history_dir,&queue,&sessions);
            let full=read(&sessions[0].join("online-result.json")).unwrap();catalogue::verify_result(&root,&sessions[0],&full).unwrap();assert_eq!(full["ready_images"],0);assert_eq!(full["candidates"].as_array().unwrap().len(),1);assert_eq!(full["candidates"][0]["state"],if mode=="partial"{"image_unavailable"}else{"rejected_metadata_conflict"});
            let result=report(&queue,&root,&load(&queue,&root).unwrap()).unwrap();assert_eq!(result["recoverable_transient_failures"].as_u64().unwrap_or(0),0);assert!(result["items"].as_array().unwrap().iter().all(|i|!i["transient_recovery_eligible"].as_bool().unwrap_or(false)));assert_preserved_queue_bytes(&pins);
        }
    }
    #[test]
    fn derived_recovery_does_not_convert_unknown_inflight_or_explicit_hold_into_an_attempt(){
        let Some((root,history_dir))=fixture() else {return;};let queue=planned_queue(&root,&history_dir);let mut saved=load(&queue,&root).unwrap();let incomplete=unique_dir(&root,"unknown-transport").unwrap();
        append(&queue,&root,&mut saved,json!({"kind":"inflight","object_ref":"a","result_session":incomplete,"request_sha256":"unknown"})).unwrap();let inflight=saved.inflight.clone();let sequence=saved.sequence;let view=report(&queue,&root,&saved).unwrap();assert_eq!(view["recoverable_transient_failures"].as_u64().unwrap_or(0),0);assert_eq!(saved.inflight,inflight);assert_eq!(saved.sequence,sequence);
        append(&queue,&root,&mut saved,json!({"kind":"held","object_ref":"a","state":"interrupted_request_held","reason":"network_outcome_unknown_not_replayed","result_session":incomplete})).unwrap();let view=report(&queue,&root,&saved).unwrap();assert_eq!(view["recoverable_transient_failures"].as_u64().unwrap_or(0),0);assert_eq!(view["items"][0]["state"],"interrupted_request_held");assert!(!view["items"][0]["transient_recovery_eligible"].as_bool().unwrap_or(false));assert_eq!(view["network_requests_is_complete"],false);
    }
    #[test]
    fn derived_recovery_rejects_missing_result_origin_and_changed_request_pin(){
        for damaged in["result_origin","request_pin"]{
            let mut t=QueueFaultTransport{reason:"timeout".into(),status:None,calls:0,candidate_mode:None};let Some((root,_,queue,sessions))=produced_failure_queue(&mut t) else {return;};let saved=load(&queue,&root).unwrap();let file=sessions[0].join(if damaged=="result_origin"{"online-result.json"}else{"online-request.json"});let mut changed=read(&file).unwrap();
            if damaged=="result_origin"{assert!(changed.as_object_mut().unwrap().remove("local_integrity").is_some(),"product result must have actual integrity proof");}else{changed["metadata"]["title"]=json!("Foreign remix");}
            // Intentional tamper of this freshly generated private test fixture.
            fs::write(&file,serde_json::to_vec_pretty(&changed).unwrap()).unwrap();let rejected=report(&queue,&root,&saved);assert!(rejected.is_err(),"{damaged}");
            assert_eq!(rejected.unwrap_err(),if damaged=="result_origin"{"originUnproven:saved_integrity_missing"}else{"online_queue_request_changed"});
        }
    }
    struct EnteredCancelTransport {calls:usize}
    impl Transport for EnteredCancelTransport {
        fn get(&mut self,_:&str,_:usize,cancel:&Path)->std::result::Result<Reply,Fault>{
            self.calls+=1;save(cancel,&json!({"cancel_requested":true})).unwrap();Err(fault("cancelled","queue_transport_entered_cancelled"))
        }
    }
    fn produced_cancelled_queue(transport_entered:bool)->Option<(PathBuf,PathBuf,PathBuf,Vec<PathBuf>)>{
        let Some((root,history_dir))=fixture() else {return None;};let queue=planned_queue(&root,&history_dir);let mut saved=load(&queue,&root).unwrap();let items=rows(&saved.plan,"rows").unwrap().clone();let mut sessions=vec![];
        for item in &items{
            let session=unique_dir(&root,"produced-cancelled").unwrap();let cancel=session.join("cancel.json");
            save(&session.join("online-request.json"),&json!({"schema":"mixtape.online-cover-request.v1","object_ref":item["object_ref"],"track_id":item["track_id"],"uuid":item["uuid"],"history_session":history_dir,"metadata":item["metadata"],"route":"direct"})).unwrap();
            let inflight=json!({"kind":"inflight","object_ref":item["object_ref"],"result_session":session,"request_sha256":sha(&session.join("online-request.json")).unwrap()});append(&queue,&root,&mut saved,inflight.clone()).unwrap();
            if !transport_entered{save(&cancel,&json!({"cancel_requested":true})).unwrap();}
            let metadata=serde_json::from_value(item["metadata"].clone()).unwrap();let mut t=EnteredCancelTransport{calls:0};
            let result=catalogue::search(&metadata,&session,&root.join("online-cover-cache"),&root,&cancel,Route::Direct,&mut t).unwrap();
            assert_eq!(result["status"],"cancelled");assert_eq!(result["network_requests"],usize::from(transport_entered));assert_eq!(t.calls,usize::from(transport_entered));
            assert!(result["observations"].as_array().unwrap().iter().all(|o|o.get("outcome_member").is_none()));
            let event=result_event(&saved,&inflight,&root).unwrap();assert_eq!(event["state"],"cancelled_pending");append(&queue,&root,&mut saved,event).unwrap();sessions.push(session);
        }
        append(&queue,&root,&mut saved,json!({"kind":"end","status":"cancelled_saved"})).unwrap();
        // Safety stopper: product-signed mock refusals on the exact same metadata/root
        // URLs ensure even the old buggy Direct replay cannot issue actual public GETs.
        let stopper=unique_dir(&root,"no-public-get-stopper").unwrap();let metadata=serde_json::from_value(items[0]["metadata"].clone()).unwrap();
        let mut refusals=QueueFaultTransport{reason:"refusal".into(),status:Some(403),calls:0,candidate_mode:None};
        catalogue::search(&metadata,&stopper,&root.join("online-cover-cache"),&root,&stopper.join("cancel.json"),Route::Direct,&mut refusals).unwrap();
        assert_eq!(refusals.calls,3);Some((root,history_dir,queue,sessions))
    }
    fn assert_direct_cancelled_queue_is_held(transport_entered:bool){
        let Some((root,history_dir,queue,sessions))=produced_cancelled_queue(transport_entered) else {return;};let before=load(&queue,&root).unwrap();let old_sequence=before.sequence;
        let old=report(&queue,&root,&before).unwrap();assert_eq!(old["pending"],2);assert_eq!(old["exit_code"],5,"a cancelled queue must not report success");let pins=preserved_queue_bytes(&root,&history_dir,&queue,&sessions);
        let resumed=control(&args(&queue,"direct"),&root,"resume").unwrap();
        for (index,session) in sessions.iter().enumerate(){assert_eq!(resumed["items"][index]["result_session"],json!(session),"Direct must not replay a cancelled object without exact typed before-Transport proof");assert_eq!(resumed["items"][index]["state"],"cancelled_pending");}
        assert_eq!(resumed["pending"],2);assert_eq!(resumed["network_requests"],old["network_requests"]);assert_eq!(resumed["direct_cancelled_held"],2);assert_eq!(resumed["direct_resume_available"],false);
        assert_eq!(resumed["resume_available"],true,"generic availability preserves old Offline consumer compatibility");
        assert!(resumed["items"].as_array().unwrap().iter().all(|i|i["direct_hold_reason"]=="saved_cancelled_pending_not_replayed_direct"));
        for n in old_sequence..load(&queue,&root).unwrap().sequence{let event=read(&queue.join("events").join(format!("{n:010}.json"))).unwrap();assert!(matches!(event["kind"].as_str(),Some("run"|"end")),"no new inflight/result for cancelled objects");}
        assert_preserved_queue_bytes(&pins);
    }
    #[test]
    fn report_exit_code_is_zero_only_for_a_completed_run_and_five_for_cancel(){
        // Completed: every object has a saved result with review candidates and
        // nothing outstanding, held or recoverable.
        let mut t=QueueFaultTransport{reason:"timeout".into(),status:None,calls:0,candidate_mode:Some("partial")};
        let Some((root,_,queue,_))=produced_queue_with_end(&mut t,"completed_saved_candidates") else {return;};
        let completed=report(&queue,&root,&load(&queue,&root).unwrap()).unwrap();
        assert_eq!(completed["status"],"completed_saved_candidates");
        assert_eq!(completed["pending"],0);assert_eq!(completed["held"],0);
        assert_eq!(completed["recoverable_transient_failures"],0);
        assert_eq!(completed["exit_code"],0);
        // Provider-stopped with recoverable transient failures: partial.
        let mut t=QueueFaultTransport{reason:"timeout".into(),status:None,calls:0,candidate_mode:None};
        let Some((root,_,queue,_))=produced_queue_with_end(&mut t,"provider_stopped_saved") else {return;};
        let partial=report(&queue,&root,&load(&queue,&root).unwrap()).unwrap();
        assert_eq!(partial["recoverable_transient_failures"],2);
        assert_eq!(partial["exit_code"],4);
        // Cancelled queue: cancel must stay visible to scripts.
        let Some((root,_,queue,_))=produced_cancelled_queue(false) else {return;};
        let cancelled=report(&queue,&root,&load(&queue,&root).unwrap()).unwrap();
        assert_eq!(cancelled["pending"],2);
        assert_eq!(cancelled["exit_code"],5);
    }
    #[test]
    fn direct_resume_holds_signed_cancelled_result_after_transport_entered_without_new_object_request(){assert_direct_cancelled_queue_is_held(true);}
    #[test]
    fn direct_resume_holds_legacy_zero_count_cancelled_result_without_typed_outcome_proof(){assert_direct_cancelled_queue_is_held(false);}
    struct MixedQueueTransport {mode:&'static str,calls:usize}
    impl Transport for MixedQueueTransport{
        fn get(&mut self,url:&str,_:usize,_:&Path)->std::result::Result<Reply,Fault>{
            self.calls+=1;
            if self.mode=="empty_success" && url.contains("client_search_cp?"){return Ok(Reply{status:200,content_type:"application/json".into(),redirects:vec![],final_url:url.into(),redirect_evidence:vec![],body:br#"{"code":0,"data":{"song":{"list":[]}}}"#.to_vec()});}
            let mut f=fault("timeout","mixed_mock_timeout");
            if self.mode=="refusal" && url.contains("client_search_cp?"){f.reason="refusal".into();f.http_status=Some(403);}
            if self.mode=="redirect"{f.redirect=Some(json!({"redirect_chain":"unknown","requested_url":url}));}
            Err(f)
        }
    }
    #[test]
    fn mixed_transient_with_success_refusal_or_redirect_never_becomes_derived_recoverable(){
        for mode in["empty_success","refusal","redirect"]{let mut t=MixedQueueTransport{mode,calls:0};let Some((root,history_dir,queue,sessions))=produced_failure_queue(&mut t) else {return;};let pins=preserved_queue_bytes(&root,&history_dir,&queue,&sessions);
            let result=report(&queue,&root,&load(&queue,&root).unwrap()).unwrap();assert_eq!(result["pending"],0);assert_eq!(result["recoverable_transient_failures"].as_u64().unwrap_or(0),0,"{mode}");assert!(result["items"].as_array().unwrap().iter().all(|i|!i["transient_recovery_eligible"].as_bool().unwrap_or(false)));assert_preserved_queue_bytes(&pins);
        }
    }
    #[test]
    fn direct_derived_availability_separates_legal_pending_from_only_unknown_held_objects(){
        let Some((root,history_dir))=fixture() else {return;};let queue=planned_queue(&root,&history_dir);let mut saved=load(&queue,&root).unwrap();let pending=report(&queue,&root,&saved).unwrap();assert_eq!(pending["direct_resume_available"],true);assert_eq!(pending["direct_cancelled_held"],0);assert_eq!(pending["exit_code"],4,"a planned queue that never ran is not success");
        for item in rows(&saved.plan,"rows").unwrap().clone(){let incomplete=unique_dir(&root,"unknown-get").unwrap();append(&queue,&root,&mut saved,json!({"kind":"inflight","object_ref":item["object_ref"],"result_session":incomplete,"request_sha256":"unknown"})).unwrap();append(&queue,&root,&mut saved,json!({"kind":"held","object_ref":item["object_ref"],"state":"interrupted_request_held","reason":"network_outcome_unknown_not_replayed","result_session":incomplete})).unwrap();}
        let held=report(&queue,&root,&saved).unwrap();assert_eq!(held["pending"],0);assert_eq!(held["direct_resume_available"],false);assert_eq!(held["direct_cancelled_held"],0);assert_eq!(held["network_requests_is_complete"],false);
    }
    #[cfg(windows)]
    #[test]
    #[ignore = "Same-root SDK product fixture bridge; explicit INPUT/SHA and fresh F OUTPUT required"]
    fn actual_typed_cancel_fixture_drives_signed_queue_report_and_safe_direct_resume(){
        let input=PathBuf::from(std::env::var("MIXTAPE_CANCEL_PROOF_FIXTURE_INPUT").expect("SDK fixture manifest INPUT required"));
        let expected=std::env::var("MIXTAPE_CANCEL_PROOF_FIXTURE_SHA256").expect("SDK fixture manifest SHA required");assert_eq!(sha(&input).unwrap(),expected);
        let fixture_doc=read(&input).unwrap();assert_eq!(fixture_doc["schema"],"mixtape.controlled-cancel-proof-fixture.v1");assert_eq!(fixture_doc["network"],"synthetic");assert_eq!(fixture_doc["SDK_transport_counts"]["typed_cancel_phase"],0);assert_eq!(fixture_doc["SDK_transport_counts"]["actual_public_gets"],0);assert_eq!(fixture_doc["cache_key_copied"],false);
        let root=PathBuf::from(text(&fixture_doc,"root").unwrap());let cache=PathBuf::from(text(&fixture_doc,"cache").unwrap());assert!(root.to_string_lossy().to_ascii_lowercase().starts_with("f:"));assert_eq!(cache,root.join("online-cover-cache"));
        huaidj_identity_cover::source_index::no_links(&root).unwrap();
        let immutable=rows(&fixture_doc,"immutable_files").unwrap().clone();assert!(immutable.len()<=80);
        let verify_immutable=||{for fact in &immutable{let path=PathBuf::from(text(fact,"path").unwrap());assert!(path.starts_with(&root));assert_eq!(path.extension().and_then(|s|s.to_str()),Some("json"));assert_eq!(sha(&path).unwrap(),fact["sha256"].as_str().unwrap());assert_eq!(fs::metadata(&path).unwrap().len(),fact["bytes"].as_u64().unwrap());}};
        verify_immutable();
        let output=PathBuf::from(std::env::var("MIXTAPE_CANCEL_PROOF_CLI_OUTPUT").expect("fresh F CLI output required"));assert!(output.to_string_lossy().to_ascii_lowercase().starts_with("f:"));huaidj_identity_cover::source_index::no_links(&output).unwrap();fs::create_dir(&output).expect("CLI output must be fresh");
        let sdk_rows=rows(&fixture_doc,"rows").unwrap();assert_eq!(sdk_rows.len(),2);
        let history_dir=unique_dir(&root,"controlled-cancel-history").unwrap();let mut objects=vec![];
        for sdk in sdk_rows{
            let m=&sdk["metadata"];let object_ref=text(sdk,"object_ref").unwrap();let session=PathBuf::from(text(sdk,"result_session").unwrap());assert!(session.starts_with(&root));huaidj_audio_prepare::validate_owned_output(&root,&session).unwrap();
            let result_path=PathBuf::from(text(&sdk["result_file"],"path").unwrap());assert_eq!(result_path,session.join("online-result.json"));assert_eq!(sha(&result_path).unwrap(),sdk["result_file"]["sha256"].as_str().unwrap());let result=read(&result_path).unwrap();catalogue::verify_result(&root,&session,&result).unwrap();assert_eq!(result["raw_metadata"],*m);assert_eq!(result["observations"],sdk["typed_observations"]);
            // SDK result/key/cache remain untouched. Unsigned metadata and root/cache
            // changes are read-only negative claims, never new product authorities.
            let mut changed=result.clone();changed["raw_metadata"]["title"]=json!("Wrong scoped song");assert!(catalogue::verify_result(&root,&session,&changed).is_err());assert!(!matches!(catalogue::verified_cancelled_before_transport(&root,&session,&cache,&changed),Ok(true)));
            assert!(!matches!(catalogue::verified_cancelled_before_transport(&output,&session,&cache,&result),Ok(true)));assert!(!matches!(catalogue::verified_cancelled_before_transport(&root,&session,&root.join("wrong-cache"),&result),Ok(true)));
            let row=json!({"object_ref":object_ref,"track_id":sdk["track_id"],"uuid":sdk["uuid"],"path":root.join(format!("synthetic-unavailable-{object_ref}.wav")),"title":m["title"],"artist":m["artists"][0],"album":m["album"],"version":{"observed":true,"value":m["version"]},"protected":{"rating":4,"comment":"synthetic fixture fields preserved"},"history":{"excluded":false,"raw_metadata":{"seconds":m["duration_ms"].as_u64().unwrap() as f64/1000.0,"duration_basis":"synthetic declared metadata, not an audio measurement"},"candidates":[]}});
            assert_eq!(serde_json::to_value(online_cover::metadata(&row)).unwrap(),*m);objects.push(row);
        }
        let mut ledger=json!({"schema":"mixtape.history-cover-ledger.v1","objects":objects,"worklist_scope":{"playlist_id":"controlled-sdk-cancel-proof","objects":sdk_rows.iter().map(|r|json!({"object_ref":r["object_ref"]})).collect::<Vec<_>>(),"holds":[]}});
        for field in["inventory","audit","catalog"]{let path=history_dir.join(format!("{field}.json"));save(&path,&json!({"synthetic":true,"not_music":true,"SDK_fixture_manifest_sha256":expected})).unwrap();ledger[field]=json!(path);ledger[format!("{field}_sha256")]=json!(sha(&path).unwrap());}
        signed_save(&root,&history_dir,"history-ledger.json",ledger).unwrap();let(ledger,decisions)=history::load(&history_dir,&root).unwrap();let(mut selected,skipped)=rows_plan(&ledger,&decisions,&BTreeSet::new()).unwrap();
        let queue=unique_dir(&root,"controlled-cancel-queue").unwrap();fs::create_dir(queue.join("events")).unwrap();
        let scoped=history::scoped_rows(&ledger,"objects");
        for item in &mut selected{let row=scoped.iter().find(|r|r["object_ref"]==item["object_ref"]).unwrap();let observation_dir=unique_dir(&queue,"known-duration").unwrap();let obs=cover_duration::cached_observe(row,&root,&observation_dir,&observation_dir.join("cancel.json")).unwrap();assert_eq!(obs["state"],"not_needed");assert_eq!(obs["audio_read_attempts"],0);assert_eq!(cover_query_metadata(row,&obs).unwrap(),item["metadata"]);item["duration_observation"]=obs;}
        signed_save(&root,&queue,PLAN,json!({"schema":"mixtape.online-cover-queue.v1","history_session":history_dir,"history_sha256":sha(&history_pin(&history_dir)).unwrap(),"scope":ledger["worklist_scope"],"rows":selected,"skipped":skipped})).unwrap();let mut saved=load(&queue,&root).unwrap();
        for item in rows(&saved.plan,"rows").unwrap().clone(){let sdk=sdk_rows.iter().find(|s|s["object_ref"]==item["object_ref"]).unwrap();let session=PathBuf::from(text(sdk,"result_session").unwrap());let mut request=json!({"schema":"mixtape.online-cover-request.v1","history_session":history_dir,"object_ref":item["object_ref"],"track_id":item["track_id"],"uuid":item["uuid"],"metadata":item["metadata"],"duration_observation":item["duration_observation"],"route":"direct","owned_workdir":root,"session":session,"automatic_apply":false,"source_write":false,"rb_write":false});
            origin::seal_online_queue(&root,&session,&mut request).unwrap();save(&session.join("online-request.json"),&request).unwrap();
            let inflight=json!({"kind":"inflight","object_ref":item["object_ref"],"result_session":session,"request_sha256":sha(&session.join("online-request.json")).unwrap()});append(&queue,&root,&mut saved,inflight.clone()).unwrap();let event=result_event(&saved,&inflight,&root).unwrap();assert_eq!(event["state"],"cancelled_pending");append(&queue,&root,&mut saved,event).unwrap();
        }
        append(&queue,&root,&mut saved,json!({"kind":"end","status":"cancelled_saved"})).unwrap();let source_sessions=sdk_rows.iter().map(|s|PathBuf::from(text(s,"result_session").unwrap())).collect::<Vec<_>>();let mut old_paths=vec![history_pin(&history_dir),queue.join(PLAN)];
        for field in["inventory","audit","catalog"]{old_paths.push(history_dir.join(format!("{field}.json")));}
        for entry in fs::read_dir(queue.join("events")).unwrap(){let path=entry.unwrap().path();if path.extension().is_some_and(|e|e=="json"){old_paths.push(path);}}
        for session in &source_sessions{old_paths.push(session.join("online-request.json"));old_paths.push(session.join("online-result.json"));}
        let old_bytes=old_paths.into_iter().map(|path|{let bytes=fs::read(&path).unwrap();(path,bytes)}).collect::<Vec<_>>();
        let before=report(&queue,&root,&saved).unwrap();save(&output.join("BEFORE_REPORT.json"),&before).unwrap();
        assert_eq!(before["pending"],2);assert_eq!(before["direct_resume_available"],true);assert_eq!(before["direct_cancelled_held"],0);assert_eq!(before["network_requests"],0);assert!(before["items"].as_array().unwrap().iter().all(|i|i["cancelled_before_transport_recovery_eligible"]==true));
        let resumed=control(&args(&queue,"direct"),&root,"resume").unwrap();save(&output.join("AFTER_REPORT.json"),&resumed).unwrap();
        assert_ne!(resumed["items"][0]["result_session"],before["items"][0]["result_session"]);assert_eq!(resumed["network_requests"],0);let fresh=PathBuf::from(resumed["items"][0]["result_session"].as_str().unwrap());let fresh_result=read(&fresh.join("online-result.json")).unwrap();assert_eq!(fresh_result["network_requests"],0);catalogue::verify_result(&root,&fresh,&fresh_result).unwrap();
        verify_immutable();assert_preserved_queue_bytes(&old_bytes);save(&output.join("WORKFLOW_PROOF.json"),&json!({"status":"PASS","SDK_manifest":input,"SDK_manifest_sha256":expected,"queue":queue,"actual_public_gets":0,"network":"synthetic fixture with product-signed mock403 cache stoppers","old_files_preserved":true,"cache_key_copied":false,"source_write":false,"rb_write":false,"native_GUI":"NOT_RUN"})).unwrap();
    }
    fn fixture() -> Option<(PathBuf, PathBuf)> {
        static FIXTURE_ID:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
        let base = owned_root("guided_online_cover_batch::fixture")?;
        let root = base.join("online-cover-queue-unit").join(format!(
            "{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            FIXTURE_ID.fetch_add(1,std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let dir = unique_dir(&root, "history").unwrap();
        let mut ledger = ledger();
        for field in ["inventory", "audit", "catalog"] {
            let p = root.join(format!("{field}.json"));
            save(&p, &json!({"synthetic":true,"not_music":true})).unwrap();
            ledger[field] = json!(p);
            ledger[format!("{field}_sha256")] = json!(sha(&p).unwrap());
        }
        signed_save(&root, &dir, "history-ledger.json", ledger).unwrap();
        Some((root, dir))
    }
    #[test]
    fn rapid_parallel_directories_remain_distinct_even_with_same_clock_tick() {
        let Some((root,_))=fixture() else {return;};
        let threads=(0..32).map(|_|{let root=root.clone();std::thread::spawn(move||unique_dir_at(&root,"same-tick",42).unwrap())}).collect::<Vec<_>>();
        let directories=threads.into_iter().map(|t|t.join().unwrap()).collect::<BTreeSet<_>>();
        assert_eq!(directories.len(),32);assert!(directories.iter().all(|p|p.is_dir()));
    }
    fn row(id: &str, excluded: bool) -> Value {
        json!({"object_ref":id,"track_id":format!("id-{id}"),"uuid":format!("uuid-{id}"),"path":format!("F:/no-encrypted-original/{id}.ncm"),"title":"Song (DJ Remix)","artist":"Artist","album":"Album","version":{"observed":true,"value":"DJ Remix"},"history":{"excluded":excluded,"raw_metadata":{"seconds":200.0},"candidates":[]}})
    }
    fn ledger() -> Value {
        json!({"schema":"mixtape.history-cover-ledger.v1","objects":[row("a",false),row("b",false),row("outside",false),row("excluded",true)],"worklist_scope":{"playlist_id":"selected-playlist","objects":[{"object_ref":"a"},{"object_ref":"b"},{"object_ref":"excluded"}],"holds":[]}})
    }
    fn args(run: &Path, route: &str) -> Args {
        let mut a = Args::default();
        a.0.insert("--run".into(), vec![run.to_string_lossy().into_owned()]);
        a.0.insert("--route".into(), vec![route.into()]);
        a
    }
    fn planned_queue(root: &Path, dir: &Path) -> PathBuf {
        let (v, d) = history::load(dir, root).unwrap();
        let (selected, skipped) = rows_plan(&v, &d, &BTreeSet::new()).unwrap();
        let queue = unique_dir(root, "queue").unwrap();
        fs::create_dir(queue.join("events")).unwrap();
        signed_save(root,&queue,PLAN,json!({"schema":"mixtape.online-cover-queue.v1","history_session":dir,"history_sha256":sha(&history_pin(dir)).unwrap(),"scope":v["worklist_scope"],"rows":selected,"skipped":skipped})).unwrap();
        queue
    }
    #[test]
    fn only_selected_playlist_and_unreviewed_unexcluded_missing_rows_are_planned() {
        let mut v = ledger();
        v["worklist_scope"]["holds"] =
            json!([{"object_ref":"b","reason":"excluded_identity_or_path_alias"}]);
        let (items, held) = rows_plan(&v, &[], &BTreeSet::new()).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["object_ref"], "a");
        assert_eq!(held.len(), 2);
        let (items, held) = rows_plan(
            &ledger(),
            &[json!({"object_ref":"a","decision":"correct"})],
            &BTreeSet::from(["b".into()]),
        )
        .unwrap();
        assert!(items.is_empty());
        assert_eq!(held.len(), 3);
        assert_eq!(
            rows_plan(&ledger(), &[], &BTreeSet::from(["outside".into()])).unwrap_err(),
            "online_queue_skip_outside_scope"
        );
    }
    #[test]
    fn offline_batch_without_original_music_saves_cache_misses_as_resumable() {
        let Some((root, dir))=fixture() else {return;};
        let first = batch(&args(&dir, "offline"), &root).unwrap();
        assert_eq!(first["selected"], 2);
        assert_eq!(first["pending"], 2);
        assert_eq!(first["exit_code"], 4, "saved cache misses are outstanding work, not success");
        assert_eq!(first["network_requests"], 0);
        assert_eq!(first["audio_read_attempts"], 0);
        assert_eq!(first["status"], "offline_saved");
        assert!(first["items"].as_array().unwrap().iter().all(|i|i.get("duration_observation").is_none()));
        let queue = PathBuf::from(first["online_cover_queue"].as_str().unwrap());
        let before = load(&queue, &root).unwrap().sequence;
        let second = control(&args(&queue, "offline"), &root, "resume").unwrap();
        assert_eq!(second["pending"], 2);
        assert_eq!(second["network_requests"], 0);
        assert_eq!(load(&queue, &root).unwrap().sequence, before + 2);
        assert!(!Path::new("F:/no-encrypted-original/a.ncm").exists());
    }
    #[test]
    fn known_signed_duration_needs_no_audio_and_new_requests_are_sealed() {
        let Some((root,dir))=fixture() else {return;};let mut a=args(&dir,"offline");a.0.insert("--inspect-duration".into(),vec!["yes".into()]);
        let first=batch(&a,&root).unwrap();assert_eq!(first["audio_read_attempts"],0);assert_eq!(first["selected"],2);
        for item in first["items"].as_array().unwrap() {
            assert_eq!(item["duration_observation"]["state"],"not_needed");assert_eq!(item["query_metadata"]["duration_ms"],200000);
            let session=PathBuf::from(item["result_session"].as_str().unwrap());let request=read(&session.join("online-request.json")).unwrap();
            assert_eq!(request["duration_observation"],item["duration_observation"]);origin::verify_online_queue(&root,&session,&request).unwrap();
            let mut changed=request.clone();changed["duration_observation"]["audio_read_attempts"]=json!(1);assert!(origin::verify_online_queue(&root,&session,&changed).is_err());
        }
        let queue=PathBuf::from(first["online_cover_queue"].as_str().unwrap());let resumed=control(&args(&queue,"offline"),&root,"resume").unwrap();
        assert_eq!(resumed["audio_read_attempts"],0);assert_eq!(resumed["items"][0]["duration_observation"],first["items"][0]["duration_observation"]);
    }
    #[test]
    fn even_resigned_queue_cannot_change_query_duration_or_invent_observation() {
        let Some((root,dir))=fixture() else {return;};let queue=planned_queue(&root,&dir);let before=read(&queue.join(PLAN)).unwrap();
        assert!(load(&queue,&root).is_ok()); // Older metadata-only plan remains valid.
        let mut changed=before.clone();changed["rows"][0]["metadata"]["duration_ms"]=json!(200001);
        fs::remove_file(queue.join(PLAN)).unwrap();signed_save(&root,&queue,PLAN,changed).unwrap();
        assert_eq!(load(&queue,&root).err().unwrap(),"online_queue_duration_or_metadata_changed");
        let mut changed=before;changed["rows"][0]["duration_observation"]=json!({"schema":"mixtape.cover-audio-duration.v1","state":"available","duration_ms":200000,"audio_read_attempts":2,"source_write":false,"rb_write":false});
        fs::remove_file(queue.join(PLAN)).unwrap();signed_save(&root,&queue,PLAN,changed).unwrap();
        assert_eq!(load(&queue,&root).err().unwrap(),"cover_duration_known_metadata_priority");
    }
    #[test]
    fn request_observation_must_match_plan_and_old_absent_fields_stay_compatible() {
        let item=json!({"object_ref":"a","track_id":"id-a","uuid":"uuid-a","metadata":{"duration_ms":200000}});
        let mut request=json!({"object_ref":"a","track_id":"id-a","uuid":"uuid-a","metadata":{"duration_ms":200000},"history_session":"history"});
        assert!(request_valid(&item,&request,&json!("history")));
        request["duration_observation"]=json!({"state":"available"});assert!(!request_valid(&item,&request,&json!("history")));
    }
    #[test]
    fn interrupted_request_is_held_while_remaining_objects_can_use_offline_cache() {
        let Some((root, dir))=fixture() else {return;};
        let queue = planned_queue(&root, &dir);
        let mut saved = load(&queue, &root).unwrap();
        let request_dir = unique_dir(&root, "interrupted").unwrap();
        append(&queue,&root,&mut saved,json!({"kind":"inflight","object_ref":"a","result_session":request_dir,"request_sha256":"not_completed"})).unwrap();
        fs::write(queue.join("events/unpublished.tmp"), b"{partial").unwrap();
        let result = control(&args(&queue, "offline"), &root, "resume").unwrap();
        assert_eq!(result["held"], 1);
        assert_eq!(result["pending"], 1);
        assert_eq!(result["network_requests"], 0);
        assert_eq!(result["items"][0]["state"], "interrupted_request_held");
        assert_eq!(result["network_requests_is_complete"], false);
        assert!(queue.join("events/unpublished.tmp").is_file());
    }
    #[test]
    fn complete_signed_result_after_crash_is_recovered_without_request_replay() {
        let Some((root, dir))=fixture() else {return;};
        let queue = planned_queue(&root, &dir);
        let mut saved = load(&queue, &root).unwrap();
        let item = saved.plan["rows"][0].clone();
        let request_dir = unique_dir(&root, "interrupted-result").unwrap();
        save(&request_dir.join("online-request.json"),&json!({"object_ref":item["object_ref"],"track_id":item["track_id"],"uuid":item["uuid"],"history_session":dir,"metadata":item["metadata"],"route":"offline"})).unwrap();
        append(&queue,&root,&mut saved,json!({"kind":"inflight","object_ref":"a","result_session":request_dir,"request_sha256":sha(&request_dir.join("online-request.json")).unwrap()})).unwrap();
        let metadata = serde_json::from_value(item["metadata"].clone()).unwrap();
        catalogue::search(
            &metadata,
            &request_dir,
            &root.join("online-cover-cache"),
            &root,
            &root.join("cancel.json"),
            Route::Offline,
            &mut PublicTransport::new(Route::Offline),
        )
        .unwrap();
        let result = control(&args(&queue, "offline"), &root, "resume").unwrap();
        assert_eq!(result["held"], 0);
        assert_eq!(result["network_requests"], 0);
        assert_eq!(result["items"][0]["result_session"], json!(request_dir));
    }
    #[test]
    fn changed_plan_and_broken_event_chain_are_rejected() {
        let Some((root, dir))=fixture() else {return;};
        let queue = planned_queue(&root, &dir);
        let mut saved = load(&queue, &root).unwrap();
        append(
            &queue,
            &root,
            &mut saved,
            json!({"kind":"end","status":"offline_saved"}),
        )
        .unwrap();
        signed_save(&root,&queue.join("events"),"0000000001.json",json!({"schema":"mixtape.online-cover-event.v1","kind":"end","sequence":1,"previous_sha256":"forged_chain","queue":queue,"status":"completed"})).unwrap();
        assert_eq!(
            load(&queue, &root).err().unwrap(),
            "online_queue_event_chain_changed"
        );
        let mut p = read(&queue.join(PLAN)).unwrap();
        p["scope"]["playlist_id"] = json!("another-playlist");
        fs::write(queue.join(PLAN), serde_json::to_vec(&p).unwrap()).unwrap();
        assert!(load(&queue, &root).is_err());
    }
    #[test]
    fn cancellation_marker_targets_the_active_run_and_preserves_old_marker_on_resume() {
        let Some((root, dir))=fixture() else {return;};
        let first = batch(&args(&dir, "offline"), &root).unwrap();
        let run = PathBuf::from(first["session"].as_str().unwrap());
        control(&args(&run, "offline"), &root, "cancel").unwrap();
        assert!(run.join("cancel.json").is_file());
        let resumed = control(&args(&run, "offline"), &root, "resume").unwrap();
        assert_ne!(resumed["session"], first["session"]);
        assert!(run.join("cancel.json").is_file());
        assert!(!PathBuf::from(resumed["session"].as_str().unwrap())
            .join("cancel.json")
            .exists());
    }
    #[test]
    fn cancelled_unfinished_result_can_continue_without_losing_saved_request_proof() {
        let Some((root, dir))=fixture() else {return;};
        let queue = planned_queue(&root, &dir);
        let mut saved = load(&queue, &root).unwrap();
        let item = saved.plan["rows"][0].clone();
        let result_dir = unique_dir(&root, "cancelled-result").unwrap();
        save(&result_dir.join("online-request.json"),&json!({"object_ref":item["object_ref"],"track_id":item["track_id"],"uuid":item["uuid"],"history_session":dir,"metadata":item["metadata"],"route":"offline"})).unwrap();
        let event = json!({"kind":"inflight","object_ref":"a","result_session":result_dir,"request_sha256":sha(&result_dir.join("online-request.json")).unwrap()});
        append(&queue, &root, &mut saved, event.clone()).unwrap();
        let cancel = result_dir.join("cancel.json");
        save(&cancel, &json!({"cancel_requested":true})).unwrap();
        let metadata = serde_json::from_value(item["metadata"].clone()).unwrap();
        catalogue::search(
            &metadata,
            &result_dir,
            &root.join("online-cover-cache"),
            &root,
            &cancel,
            Route::Offline,
            &mut PublicTransport::new(Route::Offline),
        )
        .unwrap();
        let result = result_event(&saved, &event, &root).unwrap();
        assert_eq!(result["state"], "cancelled_pending");
        append(&queue, &root, &mut saved, result).unwrap();
        let before = report(&queue, &root, &saved).unwrap();
        assert_eq!(before["pending"], 2);
        assert_eq!(before["resume_available"], true);
        let after = control(&args(&queue, "offline"), &root, "resume").unwrap();
        assert_eq!(after["items"][0]["state"], "offline_cache_miss");
        assert!(cancel.exists());
    }
    #[test]
    fn queue_signatures_cannot_be_used_as_history_or_provider_authority() {
        let Some((root, dir))=fixture() else {return;};
        let queue = planned_queue(&root, &dir);
        let plan = read(&queue.join(PLAN)).unwrap();
        assert!(origin::verify_history_document(&root, &queue, &plan).is_err());
        assert!(catalogue::verify_result(&root, &queue, &plan).is_err());
        let parsed = Args::parse(
            &[
                "cover-search-batch",
                "--run",
                "history",
                "--skip-track-id",
                "a",
                "--skip-track-id",
                "b",
                "--skip-manifest",
                "list.json",
                "--skip-sha",
                "pin",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(parsed.many("--skip-track-id"), vec!["a", "b"]);
        assert_eq!(parsed.get("--skip-sha").unwrap(), "pin");
    }
    #[cfg(windows)]
    #[test]
    fn exclusive_queue_handle_is_released_after_owner_exits_scope() {
        let Some((root, dir))=fixture() else {return;};
        let queue = planned_queue(&root, &dir);
        let first = lock(&queue).unwrap();
        assert!(lock(&queue).is_err());
        drop(first);
        assert!(lock(&queue).is_ok());
    }
}
