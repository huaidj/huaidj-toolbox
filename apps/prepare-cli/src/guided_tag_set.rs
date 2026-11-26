//! Replay the saved playlist/preparation authority before the existing SET core.
use super::*;
fn reference(p: &Path) -> Result<Value> {
    Ok(json!({"path":p,"sha256":sha(p)?}))
}
fn source(receipt: &Value, fresh: bool) -> Result<(Value, Value)> {
    let doc = &receipt["tag_session"];
    let p = Path::new(text(doc, "path")?);
    let q = tags::load(
        p.parent().ok_or("tag_set_source_parent")?,
        Some(text(doc, "sha256")?),
    )?;
    require(
        !q["playlist_input"].is_null(),
        "tag_set_requires_saved_playlist_selection",
    )?;
    if fresh {
        tags::current_preview(&q)?;
    }
    let mut a = Args::default();
    a.0.insert(
        "--run".into(),
        vec![p.parent().unwrap().to_string_lossy().into_owned()],
    );
    let v = tags::control(&a, Path::new(text(&q, "owned_workdir")?), "status")?;
    require(
        v["status"] == "verified",
        "tag_set_requires_executed_preparation",
    )?;
    Ok((q, v))
}
fn request(receipt: &Value, v: &Value) -> Result<(Value, Value)> {
    let ordered = playlist::ordered(rows(v, "playlist_positions")?)?;
    let run = PathBuf::from(text(v, "run")?);
    let mut batches = BTreeMap::<PathBuf, String>::new();
    batches.insert(run.clone(), text(v, "result_sha256")?.into());
    let mut outputs = BTreeSet::new();
    for i in rows(v, "items")? {
        if i["row"]["state"] == "success" {
            outputs.insert(PathBuf::from(text(&i["row"]["ready"], "path")?));
            let d = &i["batch_evidence"];
            let p = Path::new(text(d, "path")?);
            require(
                p.file_name().is_some_and(|n| n == "batch-result.json"),
                "tag_set_batch_evidence",
            )?;
            let parent = p.parent().ok_or("tag_set_batch_parent")?.to_path_buf();
            let hash = text(d, "sha256")?.to_owned();
            if let Some(previous) = batches.insert(parent, hash.clone()) {
                require(previous == hash, "tag_set_batch_disagreement")?;
            }
        }
    }
    let additional: Vec<_> = batches
        .into_iter()
        .filter(|(p, _)| *p != run)
        .map(|(p, s)| json!({"run":p,"result_sha256":s}))
        .collect();
    let doc = Path::new(text(receipt, "session")?).join("ordered-prepared-playlists.json");
    // Hash is computed from the saved replayed document, never an inferred file identity.
    let mut q = json!({"schema":"mixtape.owned-output-organize-request.v1","batch_run":run,"batch_result_sha256":v["result_sha256"],"additional_batches":additional,"selected_outputs":outputs,"owned_workdir":receipt["owned_workdir"],"output":receipt["output"],"folder_mode":"flat","cancel_marker":receipt["cancel_marker"],"ordered_playlists":reference(&doc)?});
    if rows(&q, "additional_batches")?.is_empty() {
        q.as_object_mut()
            .ok_or("tag_set_request")?
            .remove("additional_batches");
    }
    Ok((q, ordered))
}
fn replay(dir: &Path, r: &Value, fresh: bool) -> Result<Value> {
    require(
        r["kind"] == "tag_playlist_set" && r["session"] == json!(dir),
        "tag_set_session_binding",
    )?;
    let root = Path::new(text(r, "owned_workdir")?);
    huaidj_audio_prepare::validate_owned_output(root, dir)?;
    let (_, v) = source(r, fresh)?;
    let (q, ordered) = request(r, &v)?;
    require(
        read(&dir.join("ordered-prepared-playlists.json"))? == ordered,
        "tag_set_saved_positions_changed",
    )?;
    let plan = Path::new(text(r, "plan")?);
    require(
        plan == dir.join("preview/organize-plan.json") && sha(plan)? == r["plan_sha256"],
        "tag_set_saved_plan_changed",
    )?;
    require(read(plan)?["request"] == q, "tag_set_saved_request_changed")?;
    Ok(v)
}
pub(super) fn preview(a: &Args, root: &Path) -> Result<Value> {
    let src = a.path("--run")?;
    let expected = a.get("--session-sha")?;
    let dir = unique_dir(root, "playlist-set")?;
    let mut r = json!({"schema":"mixtape.guided-preview.v1","kind":"tag_playlist_set","owned_workdir":root,"session":dir,"output":dir.join("SET"),"cancel_marker":dir.join("cancel.json"),"tag_session":{"path":src.join("tag-session.json"),"sha256":expected}});
    let (_, v) = source(&r, true)?;
    let ordered = playlist::ordered(rows(&v, "playlist_positions")?)?;
    save(&dir.join("ordered-prepared-playlists.json"), &ordered)?;
    let (q, _) = request(&r, &v)?;
    let qp = dir.join("organize-request.json");
    save(&qp, &q)?;
    let core = checked(huaidj_library_organize::owned_outputs::cli(&strings(&[
        "library",
        "owned",
        "plan",
        &qp.to_string_lossy(),
        &sha(&qp)?,
        &dir.join("preview").to_string_lossy(),
        "--json",
    ])))?;
    let pp = dir.join("preview/organize-plan.json");
    r["plan"] = json!(pp);
    r["plan_sha256"] = json!(sha(&pp)?);
    save(&dir.join("preview-receipt.json"), &r)?;
    replay(&dir, &r, true)?;
    finish(
        &dir,
        json!({"status":"preview","preview":dir,"preview_sha256":sha(&dir.join("preview-receipt.json"))?,"core_preview":core,"playlist_positions":v["playlist_positions"],"summary_text":"歌单 SET 预览：按保存的原始位置输出相对路径；重复位置共用已验证副本，缺曲和 held 保留在交付清单。","source_write":false,"rb_write":false}),
    )
}
pub(super) fn apply(dir: &Path, r: &Value) -> Result<(i32, Value)> {
    replay(dir, r, true)?;
    Ok(huaidj_library_organize::owned_outputs::cli(&strings(&[
        "library",
        "owned",
        "apply",
        text(r, "plan")?,
        text(r, "plan_sha256")?,
        "--json",
    ])))
}
pub(super) fn control(a: &Args, root: &Path, op: &str) -> Result<Value> {
    let dir = a.path("--run")?;
    let rp = dir.join("preview-receipt.json");
    let r = read(&rp)?;
    require(
        op == "resume" || r["owned_workdir"] == json!(root),
        "tag_set_owner_scope",
    )?;
    let source = replay(&dir, &r, false)?;
    if op == "cancel" {
        let marker = Path::new(text(&r, "cancel_marker")?);
        require(marker == dir.join("cancel.json"), "tag_set_cancel_scope")?;
        if !marker.exists() {
            save(marker, &json!({"requested":true}))?;
        }
        return Ok(
            json!({"status":"cancel_requested","session":dir,"source_write":false,"rb_write":false}),
        );
    }
    let ep = dir.join("execution.json");
    if !ep.exists() {
        require(op == "status", "tag_set_execute_saved_preview_first")?;
        return Ok(
            json!({"status":"preview","session":dir,"preview":dir,"preview_sha256":sha(&rp)?,"playlist_positions":source["playlist_positions"],"cancel_requested":dir.join("cancel.json").exists(),"source_write":false,"rb_write":false}),
        );
    }
    let er = read(&dir.join("execution-receipt.json"))?;
    require(
        er["kind"] == "tag_playlist_set"
            && er["result_sha256"] == sha(&ep)?
            && er["preview_sha256"] == sha(&rp)?
            && er["output"] == r["output"],
        "tag_set_execution_binding",
    )?;
    let e = read(&ep)?;
    require(e["run"] == r["output"], "tag_set_execution_run_changed")?;
    let run = Path::new(text(&r, "output")?);
    let manifest = text(&e, "manifest_sha256")?;
    let core = checked(huaidj_library_organize::owned_outputs::cli(&strings(&[
        "library",
        "owned",
        "status",
        &run.to_string_lossy(),
        manifest,
        "--json",
    ])))?;
    if op == "resume" {
        require(
            core["execution_status"] != "completed",
            "tag_set_copy_completed_review_unresolved_positions",
        )?;
        // Preserve the old copy attempt and build a fresh source-bound SET plan.
        let mut next = Args::default();
        let doc = &r["tag_session"];
        next.0.insert(
            "--run".into(),
            vec![Path::new(text(doc, "path")?)
                .parent()
                .ok_or("tag_set_source_parent")?
                .to_string_lossy()
                .into_owned()],
        );
        next.0
            .insert("--session-sha".into(), vec![text(doc, "sha256")?.into()]);
        let p = preview(&next, root)?;
        let mut execute = Args::default();
        execute
            .0
            .insert("--preview".into(), vec![text(&p, "preview")?.into()]);
        execute.0.insert(
            "--preview-sha".into(),
            vec![text(&p, "preview_sha256")?.into()],
        );
        let mut v = super::apply(&execute, root)?;
        v["recovery_of"] = json!(dir);
        v["copy_recovery_strategy"] = json!("fresh_directory_recopy_verified_prepared_files");
        return Ok(v);
    }
    require(op == "status", "tag_set_control_operation")?;
    let delivered = read(&run.join("playlists.json"))?;
    let mut positions = Vec::new();
    for list in rows(&delivered, "playlists")? {
        positions.extend(rows(list, "entries")?.clone());
    }
    let summary = playlist::summary(&positions, text(&core, "execution_status")?);
    Ok(
        json!({"status":"verified","session":dir,"run":run,"manifest_sha256":manifest,"copy_status":core["execution_status"],"playlist_status":summary["status"],"playlist_exit_code":summary["exit_code"],"playlist_available_positions":summary["available"],"playlist_positions":positions,"result":core,"summary_text":format!("SET 已回读：可用 {}/{} 个原始位置；复制状态 {}，歌单状态 {}。重复位置共用输出，缺曲和 held 已保留。",summary["available"],summary["positions"],core["execution_status"],summary["status"]),"source_write":false,"rb_write":false}),
    )
}
