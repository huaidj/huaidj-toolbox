// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded metadata-only queue bridge. A saved UI binding grants no DB writes.
use super::*;
use huaidj_identity_cover::public_source::origin;

fn checked<T>(
    r: std::result::Result<T, huaidj_identity_cover::public_source::transport::Fault>,
) -> Result<T> {
    r.map_err(|f| format!("{}:{}", f.reason, f.stage))
}
fn read(path: &Path) -> Result<Value> {
    let pin = huaidj_audio_prepare::ReadOnlyFile::open(path)?;
    let v = serde_json::from_slice(&pin.raw_limit(32 * 1024 * 1024)?).map_err(|e| e.to_string())?;
    pin.check()?;
    Ok(v)
}
fn hash(path: &Path) -> Result<Value> {
    Ok(huaidj_audio_prepare::ReadOnlyFile::open(path)?.fact()["sha256"].clone())
}
fn current(c: &Controller) -> Result<Value> {
    if !matches!(c.tool, Tool::Prepare) {
        return Err("联网封面在音频准备工具中查找".into());
    }
    let q = c.last.clone().ok_or("请先读取封面清单")?;
    if q["adapter_task"] != "cover"
        || q.get("outputs").is_some() && !q["automatic_cover"].is_object()
        || q["cover_preparation"] == "preview"
    {
        return Err("请先完成当前图片预览，再读取封面清单".into());
    }
    let library = c.library.as_ref().ok_or("请先读取曲库")?;
    if library_workflows::report_ids(&q) != library_workflows::ids(&library["worklist_scope"])
        || !q["adapter_database_sha256"].is_string()
        || q["adapter_database_sha256"] != library["database_sha256"]
    {
        return Err("歌单或曲库已变化，请先读取当前范围的封面清单".into());
    }
    Ok(q)
}
fn root(report: &Value) -> Result<PathBuf> {
    Path::new(
        report["history_session"]
            .as_str()
            .ok_or("封面清单尚未保存")?,
    )
    .parent()
    .map(Path::to_path_buf)
    .ok_or("封面任务目录缺失".into())
}
pub(super) fn checkpoint(c: &Controller) -> Result<()> {
    if !matches!(c.tool, Tool::Prepare) {
        return Ok(());
    }
    let Some(report) = &c.last else {
        return Ok(());
    };
    if !report["adapter_database_sha256"].is_string() {
        return Ok(());
    }
    let dir = c.job(&c.state.join("封面续查记录"))?;
    let mut doc = json!({"schema":"mixtape.online-cover-binding.v1","owned_workdir":c.state,"session":dir,"report":report,"automatic_apply":false,"source_write":false,"rb_write":false});
    checked(origin::seal_online_queue(&c.state, &dir, &mut doc))?;
    huaidj_identity_cover::public_source::acquisition::save(&dir.join("binding.tmp"), &doc)
        .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    fs::rename(dir.join("binding.tmp"), dir.join("binding.json")).map_err(|e| e.to_string())
}
fn latest(c: &Controller) -> Result<Option<Value>> {
    let folder = c.state.join("封面续查记录");
    if !folder.exists() {
        return Ok(None);
    }
    huaidj_audio_prepare::validate_owned_output(&c.state, &folder)?;
    let mut dirs = fs::read_dir(&folder)
        .map_err(|e| e.to_string())?
        .map(|r| r.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;
    if dirs.len() > 10_000 {
        return Err("封面续查记录过多，请核实保存记录".into());
    }
    dirs.sort();
    for dir in dirs.into_iter().rev() {
        let path = dir.join("binding.json");
        // An interrupted, unpublished binding is retained without hiding the
        // previous complete one. Complete but altered bindings stop recovery.
        if !path.is_file() {
            continue;
        }
        let doc = read(&path)?;
        checked(origin::verify_online_queue(&c.state, &dir, &doc))?;
        if doc["schema"] != "mixtape.online-cover-binding.v1" {
            return Err("封面续查记录类型不一致".into());
        }
        return Ok(Some(doc["report"].clone()));
    }
    Ok(None)
}
fn locate(report: &Value, c: &Controller) -> Result<Option<PathBuf>> {
    let base = root(report)?;
    huaidj_audio_prepare::validate_owned_output(&c.state, &base)?;
    if let Some(queue) = report["online_batch"]["online_cover_queue"].as_str() {
        let queue = PathBuf::from(queue);
        huaidj_audio_prepare::validate_owned_output(&base, &queue)?;
        if hash(&queue.join("online-cover-queue.json"))?
            != report["online_batch"]["queue_plan_sha256"]
        {
            return Err("封面队列已变化".into());
        }
        return Ok(Some(queue));
    }
    let mut queues = vec![];
    let mut count = 0;
    for e in fs::read_dir(&base).map_err(|e| e.to_string())? {
        count += 1;
        if count > 20_000 {
            return Err("封面任务记录过多，请核实记录".into());
        }
        let dir = e.map_err(|e| e.to_string())?.path();
        if !dir
            .file_name()
            .is_some_and(|s| s.to_string_lossy().starts_with("online-cover-queue-"))
        {
            continue;
        }
        let file = dir.join("online-cover-queue.json");
        if !file.is_file() {
            continue;
        }
        let plan = read(&file)?;
        checked(origin::verify_online_queue(&base, &dir, &plan))?;
        if plan["history_session"] == report["history_session"] {
            queues.push(dir);
        }
    }
    if queues.len() > 1 {
        return Err("找到多个封面队列，保留结果，请核实处理记录".into());
    }
    Ok(queues.pop())
}
// Include a signed queue published before a UI checkpoint. A missing UI queue
// pointer must never turn an interrupted query into a fresh request.
pub(super) fn has_queue(c: &Controller, report: &Value) -> Result<bool> {
    Ok(locate(report, c)?.is_some())
}
pub(super) fn merge(report: &mut Value, batch: Value, base: &Path) -> Result<()> {
    if batch["history_session"] != report["history_session"]
        || batch["scope"] != report["worklist_scope"]
    {
        return Err("封面队列与所选歌单不一致".into());
    }
    for item in batch["items"].as_array().ok_or("封面队列结果缺失")? {
        let entry = report["local_index"]["entries"]
            .as_array_mut()
            .and_then(|rows| {
                rows.iter_mut()
                    .find(|r| r["object_ref"] == item["object_ref"])
            })
            .ok_or("联网结果不在当前封面范围")?;
        if item["kind"] == "result" && item["state"] != "offline_cache_miss" {
            let candidates = entry["candidates"]
                .as_array_mut()
                .ok_or("封面候选清单缺失")?;
            candidates.retain(|c| c.get("online_source").is_none());
            for candidate in item["online_cover"]["candidates"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| c["state"] == "review_required")
            {
                candidates.push(json!({"state":"review_required","image":candidate["image"],"candidate":candidate,"online_source":{"root":base,"session":item["result_session"],"result_sha256":item["result_sha256"],"request_sha256":item["request_sha256"],"object_ref":item["object_ref"],"duration_observation":item["duration_observation"]},"verified_identifier":false,"eligible":false}));
            }
        }
        entry["online_status"] = item["state"].clone();
        entry["online_providers"] = item["online_cover"]["providers"].clone();
    }
    report["local_index"]["ready_images"] = json!(report["local_index"]["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|e| e["candidates"].as_array().into_iter().flatten())
        .filter(|c| c["state"] == "review_required")
        .count());
    report["summary_text"] = batch["summary_text"].clone();
    report["online_batch"] = batch;
    Ok(())
}
fn observe(c: &Controller, mut report: Value, emit: &dyn Fn(Value)) -> Result<Value> {
    if let Some(queue) = locate(&report, c)? {
        let base = root(&report)?;
        let batch = c.call(
            "status",
            &base,
            &["--run".into(), queue.to_string_lossy().into_owned()],
            emit,
        )?;
        merge(&mut report, batch, &base)?;
    }
    Ok(report)
}
pub(super) fn refresh(c: &mut Controller, emit: &dyn Fn(Value)) -> Result<()> {
    c.last = Some(observe(c, current(c)?, emit)?);
    checkpoint(c)
}
pub(super) fn restore_scope(
    c: &mut Controller,
    playlist: Option<&str>,
    emit: &dyn Fn(Value),
) -> Result<bool> {
    restore_playlists(c,&playlist.map(str::to_owned).into_iter().collect::<Vec<_>>(),emit)
}
pub(super) fn restore_playlists(c:&mut Controller,playlists:&[String],emit:&dyn Fn(Value))->Result<bool> {
    let Some(saved) = latest(c)? else {
        return Ok(false);
    };
    let Some(lib) = &c.library else {
        return Ok(false);
    };
    if saved["adapter_database_sha256"] != lib["database_sha256"]
        || library_workflows::report_ids(&saved) != playlists
        || !saved["local_index"].is_object()
    {
        return Ok(false);
    }
    c.last = Some(observe(c, saved, emit)?);
    Ok(true)
}
pub(super) fn restore(c: &mut Controller, emit: &dyn Fn(Value)) -> Result<()> {
    if !matches!(c.tool, Tool::Prepare) {
        return Ok(());
    }
    let Some(saved) = latest(c)? else {
        return Ok(());
    };
    if saved["adapter_database_sha256"]
        != c.library
            .as_ref()
            .map(|q| q["database_sha256"].clone())
            .unwrap_or(Value::Null)
    {
        return Ok(());
    }
    let ids=library_workflows::report_ids(&saved);
    if c.library.as_ref().is_some_and(|q|library_workflows::ids(&q["worklist_scope"])!=ids) {
        library_workflows::view(c,&ids,emit)?;
    }
    c.last = Some(observe(c, saved, emit)?);
    Ok(())
}
pub(super) fn search(c: &mut Controller, resume: bool, emit: &dyn Fn(Value)) -> Result<()> {
    let mut report = current(c)?;
    let base = root(&report)?;
    huaidj_audio_prepare::validate_owned_output(&c.state, &base)?;
    let prior = locate(&report, c)?;
    if resume && prior.is_none() {
        return Err("没有可继续的封面队列，请先查找缺失封面".into());
    }
    if !resume && prior.is_some() {
        return Err("已有封面队列，请继续查找；已保存结果会保留".into());
    }
    // Persist before the first GET, so a hard process interruption can recover
    // the signed queue through this exact history session on the next launch.
    checkpoint(c)?;
    let mut args = vec!["--route".into(), "direct".into(), "--inspect-duration".into(), "yes".into()];
    let op = if let Some(queue) = prior {
        args.extend(["--run".into(), queue.to_string_lossy().into_owned()]);
        "resume"
    } else {
        let skipped = report["local_index"]["entries"]
            .as_array()
            .ok_or("封面清单未取得")?
            .iter()
            .filter(|r| {
                report["file_cover_inspection"]["items"].as_array().is_some_and(|items|items.iter().any(|i|i["object_ref"]==r["object_ref"]&&i["state"]=="already_present"))
                    || r["online_status"].is_string()
                    || r["candidates"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|r| r["state"] == "review_required"))
            })
            .map(|r| r["object_ref"].clone())
            .collect::<Vec<_>>();
        let manifest = c.job(&base)?.join("skip.json");
        huaidj_identity_cover::public_source::acquisition::save(
            &manifest,
            &json!({"schema":"mixtape.online-cover-skip.v1","objects":skipped}),
        )
        .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
        args.extend([
            "--run".into(),
            report["history_session"]
                .as_str()
                .ok_or("封面清单未保存")?
                .into(),
            "--skip-manifest".into(),
            manifest.to_string_lossy().into_owned(),
            "--skip-sha".into(),
            hash(&manifest)?.as_str().ok_or("缺少清单校验")?.into(),
        ]);
        "cover-search-batch"
    };
    emit(
        json!({"phase":"running","message":"正在联网查找缺失封面；已找到的线索和人工确认会保留，可随时暂停。"}),
    );
    let result = c.call(op, &base, &args, emit)?;
    merge(&mut report, result, &base)?;
    c.last = Some(report);
    checkpoint(c)
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn fixture() -> Option<Controller> {
        let base = owned_root("cover_queue::tests")?;
        let state = base.join("cover-queue-ui-unit").join(format!(
            "{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut c = Controller::new(
            Tool::Prepare,
            PathBuf::from("F:/missing-test-backend.exe"),
            state,
        )
        .unwrap();
        let owned = c.job(&c.state).unwrap();
        let history = c.job(&owned).unwrap();
        c.library =
            Some(json!({"database_sha256":"unchanged-db","worklist_scope":{"playlist_id":null}}));
        c.last = Some(
            json!({"adapter_task":"cover","adapter_playlist_id":null,"adapter_database_sha256":"unchanged-db","history_session":history,"worklist_scope":{"playlist_id":null},"local_index":{"ready_images":1,"entries":[{"object_ref":"selected","candidates":[{"state":"review_required","image":{"path":"local.jpg"}}]}]}}),
        );
        Some(c)
    }
    #[test]
    fn saved_binding_can_recover_after_controller_restart_without_network() {
        let Some(c) = fixture() else { return; };
        checkpoint(&c).unwrap();
        let expected = c.last.clone();
        let mut restarted =
            Controller::new(Tool::Prepare, c.backend.clone(), c.state.clone()).unwrap();
        restarted.library = c.library.clone();
        restore(&mut restarted, &|_| {
            panic!("no backend or network expected")
        })
        .unwrap();
        assert_eq!(restarted.last, expected);
    }
    #[test]
    fn different_database_or_playlist_never_resumes_a_saved_queue() {
        let Some(mut c) = fixture() else { return; };
        checkpoint(&c).unwrap();
        c.library.as_mut().unwrap()["database_sha256"] = json!("changed-db");
        c.last = None;
        restore(&mut c, &|_| panic!("no backend expected")).unwrap();
        assert!(c.last.is_none());
        c.library.as_mut().unwrap()["database_sha256"] = json!("unchanged-db");
        assert!(!restore_scope(&mut c, Some("other-playlist"), &|_| panic!(
            "no backend expected"
        ))
        .unwrap());
    }
    #[test]
    fn tampered_binding_is_rejected_and_unpublished_binding_is_retained() {
        let Some(c) = fixture() else { return; };
        checkpoint(&c).unwrap();
        let folder = c.state.join("封面续查记录");
        let dir = fs::read_dir(&folder)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let file = dir.join("binding.json");
        let mut doc = read(&file).unwrap();
        doc["report"]["adapter_database_sha256"] = json!("changed");
        fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
        assert!(latest(&c).is_err());
        fs::remove_file(file).unwrap();
        fs::write(dir.join("binding.tmp"), b"{partial").unwrap();
        assert!(latest(&c).unwrap().is_none());
        assert!(dir.join("binding.tmp").exists());
    }
    #[test]
    fn online_merge_keeps_local_candidate_and_does_not_grant_write_authority() {
        let Some(c) = fixture() else { return; };
        let mut report = c.last.unwrap();
        let scope = report["worklist_scope"].clone();
        let session = report["history_session"].clone();
        let batch = json!({"history_session":session,"scope":scope,"items":[{"object_ref":"selected","kind":"result","state":"review_required","result_session":"result","result_sha256":"result-hash","request_sha256":"request-hash","online_cover":{"candidates":[{"state":"review_required","image":{"path":"online.jpg"}}]}}]});
        merge(&mut report, batch, Path::new("F:/owned")).unwrap();
        assert_eq!(report["local_index"]["ready_images"], 2);
        assert!(report["local_index"]["entries"][0]["candidates"][0]
            .get("online_source")
            .is_none());
        assert_eq!(
            report["local_index"]["entries"][0]["candidates"][1]["eligible"],
            false
        );
        assert!(merge(
            &mut report,
            json!({"history_session":"other-history","scope":scope,"items":[]}),
            Path::new("F:/owned")
        )
        .is_err());
    }
    #[test]
    fn changed_ui_scope_stops_before_creating_network_requests() {
        let Some(mut c) = fixture() else { return; };
        c.library.as_mut().unwrap()["worklist_scope"]["playlist_id"] = json!("other");
        assert!(search(&mut c, false, &|_| panic!("no backend expected")).is_err());
        assert!(!c.state.join("封面续查记录").exists());
    }
}
