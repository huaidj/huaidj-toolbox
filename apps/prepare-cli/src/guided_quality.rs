//! Thin orchestration over the shared inventory mapping and existing health scanner.
use super::*;
#[path="guided_quality_progress.rs"] mod progress;
fn reference(p: &Path) -> Result<Value> {
    Ok(json!({"path":p,"sha256":sha(p)?}))
}
fn pinned(r: &Value) -> Result<Value> {
    metadata::pinned(r).map(|(v,_)|v).map_err(|e| if e=="pinned_metadata_document_changed" {"quality_input_document_changed".into()}else{e})
}
pub(super) fn inputs(a: &Args) -> Result<Value> {
    let ip = a.path("--inventory")?;
    let ap = a.path("--coverage-audit")?;
    let hp = a.path("--cache")?;
    let i = inventory(&ip)?;
    let audit = read(&ap)?;
    let h = read(&hp)?;
    require(
        audit["summary"]["source_DB_sha256"] == i.source_assertions["database_sha256"]
            && !audit["summary"]["source_DB_sha256"].is_null(),
        "quality_inventory_audit_snapshot_changed",
    )?;
    require(
        audit["summary"]["catalog_rows"].as_u64() == Some(i.objects.len() as u64),
        "quality_audit_coverage_changed",
    )?;
    let mut seen = BTreeSet::new();
    let identities = i
        .objects
        .iter()
        .map(|o| (o.input.object_ref.as_str(), &o.input))
        .collect::<BTreeMap<_, _>>();
    for name in ["existing_references", "missing_references"] {
        for entry in rows(&audit, name)? {
            let object = text(entry, "object_ref")?;
            let input = identities
                .get(object)
                .ok_or("quality_audit_object_missing")?;
            require(
                seen.insert(object)
                    && entry["id"] == json!(input.historical_track_id)
                    && entry["uuid"] == json!(input.historical_uuid),
                "quality_audit_identity_changed_or_duplicate",
            )?;
        }
    }
    require(
        seen.len() == i.objects.len(),
        "quality_audit_not_complete_identity_coverage",
    )?;
    require(
        h["schema"] == "mixtape.health-scan-result.v1",
        "quality_health_schema",
    )?;
    Ok(json!({"inventory":reference(&ip)?,"audit":reference(&ap)?,"historical":reference(&hp)?}))
}
fn view(q: &Value, current: Option<&Value>) -> Result<Value> {
    let iv = pinned(&q["inputs"]["inventory"])?;
    let i = inv::read_inventory(&serde_json::to_vec(&iv).map_err(|e| e.to_string())?)?;
    let audit = pinned(&q["inputs"]["audit"])?;
    let h = pinned(&q["inputs"]["historical"])?;
    let rows = i.objects.iter().map(row).collect::<Vec<_>>();
    let mut v = inv::quality_coverage::build(&rows, &audit, &h, current)?;
    v["initial_library"] = json!(huaidj_identity_cover::history::initial_read_policy(&audit));
    v["placements"] = json!(i.placements);
    let (_,inventory_path)=metadata::pinned(&q["inputs"]["inventory"])?;
    let choices=worklist::playlists(&inventory_path,&i)?;
    v["playlists"]=json!(choices);
    v["worklist_scope"]=worklist::scope_many(&i,&choices,super::rows(&v,"objects")?,&worklist::saved_ids(q)?)?;
    let refs=super::rows(&v["worklist_scope"],"objects")?.iter().filter_map(|o|o["object_ref"].as_str()).collect::<BTreeSet<_>>();
    let mut scope_counts=BTreeMap::<String,usize>::new();let mut paths=BTreeSet::new();
    for o in super::rows(&v,"objects")?.iter().filter(|o|o["object_ref"].as_str().is_some_and(|r|refs.contains(r))) {
        *scope_counts.entry(text(o,"state")?.into()).or_default()+=1;paths.insert(key(text(o,"path")?));
    }
    let summary=json!({"records":refs.len(),"counts":scope_counts,"unique_paths":paths.len(),"eligible_records":v["worklist_scope"]["eligible_ids"].as_array().map_or(0,Vec::len),"held_records":v["worklist_scope"]["holds"].as_array().map_or(0,Vec::len)});
    v["library_summary"]=json!({"records":i.objects.len(),"counts":v["counts"],"unique_paths":v["unique_paths"]});v["scope_summary"]=summary;
    v["inventory"] = q["inputs"]["inventory"]["path"].clone();
    v["status"] = json!(if current.is_some() {
        "selected_quality_result"
    } else {
        "historical_quality_coverage"
    });
    v["quality_session"] = q["session"].clone();
    v["overall_complete"] = json!(false);
    v["full_library_rescan"]=json!(current.is_some() && q["cache_only"]!=true && q["entire_scope"]==true && worklist::saved_ids(q)?.is_empty());
    v["full_library_cache_review"]=json!(current.is_some() && q["cache_only"]==true && q["entire_scope"]==true && worklist::saved_ids(q)?.is_empty());
    v["selected_ids"]=q["selected_ids"].clone();
    v["scope_execution"]=json!({"playlist_id":q["playlist_id"],"playlist_ids":worklist::saved_ids(q)?,"entire_scope":q["entire_scope"],"selected_records":q["selected_ids"].as_array().map_or(0,Vec::len),"excluded_records":v["worklist_scope"]["holds"].as_array().map_or(0,Vec::len),"audio_started":current.is_some(),"whole_library_complete":false});
    v["production_accepted"] = json!(false);
    v["summary_text"]=json!(format!("当前范围 {} 条 ID/UUID，{} 个独立路径；全库 {} 条。范围状态 {:?}。个人星级/备注逐条保留；历史结果未重新扫描，所选范围经当前内容核验才可标记。编码、位深、解码与谱线分别展示；母带及听感未知。",v["scope_summary"]["records"],v["scope_summary"]["unique_paths"],i.objects.len(),v["scope_summary"]["counts"]));
    if v["initial_library"]==true && current.is_none() {
        v["summary_text"]=json!(format!("已准备检测清单：当前范围 {} 首，暂未检测。选择歌单或曲目后开始检测；已有排除记录保留，评分、备注和 Cue 点不变。",v["scope_summary"]["records"]));
    }
    Ok(v)
}
pub(super) fn open(a: &Args, root: &Path) -> Result<Value> {
    let refs = inputs(a)?;
    let dir = unique_dir(root, "quality")?;
    let mut q = json!({"schema":"mixtape.quality-session.v1","version":"quality.1","owned_workdir":root,"session":dir,"inputs":refs,"selected_ids":[],"resumed_from":null});
    worklist::set_selection(&mut q,&worklist::requested(a,&json!({}))?);
    save(&dir.join("quality-session.json"), &q)?;
    note(&dir, "按精确 ID/UUID 展示历史覆盖；不打开音频")?;
    finish(&dir, view(&q, None)?)
}
pub(super) fn scope_preview(a: &Args, root: &Path) -> Result<Value> {
    let prior=session(&a.path("--run")?)?;
    selection(a,&prior)?;
    let dir=unique_dir(root,"quality-scope")?;
    let ids=worklist::requested(a,&json!({}))?;
    let mut q=prior;q["session"]=json!(dir);q["owned_workdir"]=json!(root);worklist::set_selection(&mut q,&ids);q["selected_ids"]=json!([]);q["entire_scope"]=json!(false);q["empty_scope_completed"]=json!(false);
    let mut v=view(&q,None)?;
    v["status"]=json!("quality_scope_preview");v["audio_read_attempts"]=json!(0);v["fresh_scanner_batches"]=json!(0);
    save(&dir.join("quality-session.json"),&q)?;
    finish(&dir,v)
}
fn session(dir: &Path) -> Result<Value> {
    let q = read(&dir.join("quality-session.json"))?;
    require(
        q["schema"] == "mixtape.quality-session.v1"
            && q["version"] == "quality.1"
            && q["session"] == json!(dir),
        "quality_session_contract_changed",
    )?;
    let binding=dir.join("quality-selection-binding.json");
    if binding.is_file() {
        require(read(&binding)?["quality_session_sha256"]==json!(sha(&dir.join("quality-session.json"))?),"quality_session_selection_changed")?;
    }
    Ok(q)
}
fn selected_scope(q: &Value, ids: &[String]) -> Result<Vec<String>> {
    require(!ids.is_empty(), "quality_select_exact_track_ids")?;
    let v = view(q, None)?;
    let objects = rows(&v, "objects")?;
    let mut paths = BTreeMap::new();
    for id in ids {
        let found = objects
            .iter()
            .filter(|o| o["track_id"] == *id || o["object_ref"] == *id)
            .collect::<Vec<_>>();
        require(found.len() == 1, "quality_selected_identity_not_unique")?;
        require(
            found[0]["state"] != "excluded",
            "quality_selected_original_or_path_alias_excluded",
        )?;
        let path = text(found[0], "path")?;
        paths.entry(key(path)).or_insert_with(|| path.to_owned());
    }
    Ok(paths.into_values().collect())
}
fn run(
    old: &Value,
    ids: Vec<String>,
    root: &Path,
    cache: Option<&Path>,
    fresh: bool,
    resume: Option<&Path>,
    playlists: &[String],
    entire_scope: bool,
    cache_only: bool,
    key_file: Option<&str>,
    key_database: Option<&str>,
) -> Result<Value> {
    let mut scoped=old.clone();worklist::set_selection(&mut scoped,playlists);
    let scope=view(&scoped,None)?["worklist_scope"].clone();
    let ids=if entire_scope { rows(&scope,"eligible_ids")?.iter().map(|id|id.as_str().map(str::to_owned).ok_or("worklist_id".into())).collect::<Result<Vec<_>>>()? } else {
        if !playlists.is_empty() {require(ids.iter().all(|id|scope["eligible_ids"].as_array().is_some_and(|a|a.contains(&json!(id)))),"quality_selection_outside_playlist_or_excluded")?;} ids
    };
    let empty=entire_scope && ids.is_empty();
    let sources = if empty {vec![]}else{selected_scope(old, &ids)?};
    let dir = unique_dir(root, "quality-scan")?;
    let mut q = json!({"schema":"mixtape.quality-session.v1","version":"quality.1","owned_workdir":root,"session":dir,"inputs":old["inputs"],"selected_ids":ids,"resumed_from":resume,"entire_scope":entire_scope,"empty_scope_completed":empty,"cache_only":cache_only});
    worklist::set_selection(&mut q,playlists);
    save(&dir.join("quality-session.json"), &q)?;
    save(&dir.join("quality-selection-binding.json"),&json!({"quality_session_sha256":sha(&dir.join("quality-session.json"))?}))?;
    if empty {
        let mut v=view(&q,None)?;
        v["status"]=json!("quality_scope_empty");v["execution_status"]=json!("completed_no_eligible_audio");v["exit_code"]=json!(0);v["audio_read_attempts"]=json!(0);v["fresh_scanner_batches"]=json!(0);
        v["summary_text"]=json!("所选范围没有可检测曲目；未打开音频。空歌单及排除/缺曲/歧义原因保留，可回读或在新目录恢复。");
        return finish(&dir,v);
    }
    note(&dir, "仅所选 ID/UUID 的可读路径；原音频保持只读")?;
    let mut a = Args::default();
    a.0.insert("--source".into(), sources);
    for (flag,path) in [("--key-file",key_file),("--key-database",key_database)] {if let Some(path)=path {a.0.insert(flag.into(),vec![path.into()]);}}
    if cache_only {require(!fresh,"cache_only_and_fresh_conflict")?;a.0.insert("--cache-only".into(),vec!["yes".into()]);}
    if !fresh {
        if let Some(p) = cache {
            a.0.insert("--cache".into(), vec![p.to_string_lossy().into_owned()]);
        }
    }
    let scan = scan_into(&a, root, &dir)?;
    let mut v = view(
        &q,
        scan["result"]["items"]
            .is_array()
            .then_some(&scan["result"]),
    )?;
    v["execution_status"] = scan["status"].clone();
    v["exit_code"] = scan["exit_code"].clone();
    v["health_result"] = scan["health_result"].clone();
    v["cache_provenance"] = scan["cache_provenance"].clone();
    v["selected_ids"] = q["selected_ids"].clone();
    v["result"] = scan["result"].clone();
    finish(&dir, v)
}
pub(super) fn scan_selected(a: &Args, root: &Path) -> Result<Value> {
    require(a.opt("--cache-only").map_or(true,|v|matches!(v,"yes"|"no")),"cache_only_yes_or_no")?;
    require(!(a.opt("--cache-only")==Some("yes")&&a.opt("--fresh")==Some("yes")),"cache_only_and_fresh_conflict")?;
    let dir = a.path("--run")?;
    let q = session(&dir)?;
    let cache = a
        .opt("--cache")
        .map(Path::new)
        .or_else(|| q["inputs"]["historical"]["path"].as_str().map(Path::new));
    let (playlist,entire_scope)=selection(a,&q)?;
    run(
        &q,
        a.many("--track-id"),
        root,
        cache,
        a.opt("--fresh") == Some("yes"),
        None,
        &playlist,
        entire_scope,
        a.opt("--cache-only")==Some("yes"),
        a.opt("--key-file"),a.opt("--key-database"),
    )
}
fn selection(a:&Args,q:&Value)->Result<(Vec<String>,bool)> {
    require(a.opt("--scope").map_or(true,|s|s=="all"),"quality_scope_all_or_exact_ids")?;
    require(a.opt("--scope")!=Some("all") || a.many("--track-id").is_empty(),"quality_choose_entire_scope_or_exact_ids")?;
    require(a.opt("--scope")!=Some("all") || a.opt("--playlist-id").is_none(),"quality_choose_whole_library_or_playlist")?;
    let playlists=worklist::requested(a,q)?;
    let entire=(a.opt("--scope")==Some("all") || !playlists.is_empty()) && a.many("--track-id").is_empty();
    Ok((playlists,entire))
}
#[cfg(test)] mod selection_tests {
    use super::*;
    #[test] fn whole_library_overrides_saved_playlist() {
        let mut a=Args::default();a.0.insert("--scope".into(),vec!["all".into()]);
        assert_eq!(selection(&a,&json!({"playlist_id":"saved-playlist"})).unwrap(),(vec![],true));
    }
    #[test] fn whole_library_and_explicit_playlist_are_conflicting() {
        let mut a=Args::default();a.0.insert("--scope".into(),vec!["all".into()]);a.0.insert("--playlist-id".into(),vec!["p".into()]);
        assert_eq!(selection(&a,&json!({})).unwrap_err(),"quality_choose_whole_library_or_playlist");
    }
}
pub(super) fn progress_metadata(dir:&Path)->Result<Value> {
    let q=session(dir)?;
    huaidj_audio_prepare::validate_owned_output(Path::new(text(&q,"owned_workdir")?),dir)?;
    progress::observe(&q,dir)
}
pub(super) fn control(a: &Args, root: &Path, op: &str) -> Result<Value> {
    let dir = a.path("--run")?;
    let q = session(&dir)?;
    let saved_root=Path::new(text(&q,"owned_workdir")?);
    huaidj_audio_prepare::validate_owned_output(saved_root, &dir)?;
    if op == "cancel" {
        require(saved_root==root,"quality_read_only_old_job_cancel_current_owned_run_only")?;
        let marker=dir.join("cancel.json");
        if marker.is_file(){require(read(&marker)?["cancel_requested"]==true,"quality_cancel_marker_changed")?;}else{save(&marker,&json!({"cancel_requested":true}))?;}
        return Ok(
            json!({"status":"cancel_requested","summary_text":"取消已请求，已完成证据保留。"}),
        );
    }
    if op=="progress" {return progress::view(&q,&dir,root);}
    let measured = dir.join("scan-receipt.json").is_file();
    if op == "resume" {
        if q["empty_scope_completed"]==true {
            require(!measured && q["selected_ids"]==json!([]) && q["entire_scope"]==true && view(&q,None)?["worklist_scope"]["eligible_ids"]==json!([]),"quality_empty_scope_contract_changed")?;
            return run(&q,vec![],root,None,false,Some(&dir),&worklist::saved_ids(&q)?,true,q["cache_only"]==true,a.opt("--key-file"),a.opt("--key-database"));
        }
        require(
            measured,
            "quality_historical_view_select_tracks_before_resume",
        )?;
        let ids = rows(&q, "selected_ids")?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or("quality_selected_id".into())
            })
            .collect::<Result<Vec<_>>>()?;
        let receipt=read(&dir.join("scan-receipt.json"))?;
        let request_path=Path::new(text(&receipt,"request")?);
        huaidj_audio_prepare::validate_owned_output(saved_root,request_path)?;
        require(sha(request_path)?==receipt["request_sha256"],"scan_request_changed")?;
        let request=read(request_path)?;
        let original=rows(&request,"sources")?.iter().map(|p|p.as_str().map(key).ok_or("quality_requested_path".into())).collect::<Result<BTreeSet<_>>>()?;
        require(original==selected_scope(&q,&ids)?.iter().map(|p|key(p)).collect(),"quality_resume_saved_selection_changed")?;
        // Preserve the previous run; validation/reuse occurs inside the same shared scanner.
        let hp = scan_recovery_cache(&dir)?;
        require((q["cache_only"]==true)==(request["cache_only"]==true),"quality_resume_cache_mode_changed")?;
        let original_cache=if q["cache_only"]==true {let c=&request["cache"];let path=PathBuf::from(text(c,"path")?);require(sha(&path)?==c["sha256"],"quality_resume_original_cache_changed")?;Some(path)} else {None};
        let previous = original_cache.as_deref().or(hp.as_deref());
        return run(
            &q,
            ids,
            root,
            previous,
            a.opt("--fresh") == Some("yes"),
            Some(&dir),
            &worklist::saved_ids(&q)?,
            false,
            q["cache_only"]==true,
            a.opt("--key-file").or(request["key_file"].as_str()),a.opt("--key-database").or(request["key_database"].as_str()),
        );
    }
    require(op == "status", "quality_control_status_cancel_resume_only")?;
    let current = if measured {
        Some(scan_status(&dir)?)
    } else {
        None
    };
    // Recheck the selected scope against the frozen inventory/audit before any current promotion.
    if measured {
        let ids = rows(&q, "selected_ids")?
            .iter()
            .map(|v| v.as_str().unwrap_or("").to_owned())
            .collect::<Vec<_>>();
        let selected = selected_scope(&q, &ids)?;
        if let Some(h) = &current {
            let actual = rows(h, "requested_paths")?
                .iter()
                .map(|v| v.as_str().map(key).ok_or("quality_requested_path".into()))
                .collect::<Result<BTreeSet<_>>>()?;
            require(
                actual == selected.iter().map(|s| key(s)).collect(),
                "quality_measured_selection_changed",
            )?;
        }
    }
    let mut v = view(&q, current.as_ref())?;
    v["verified"] = json!(true);
    v["status"] = json!("verified");
    v["scan_status"] = current
        .as_ref()
        .map(|h| h["status"].clone())
        .unwrap_or(Value::Null);
    if measured {
        v["health_result"] = json!(dir.join("scanned/health-result.json"));
    }
    // Status writes only its own new report, never the saved input session.
    let out = unique_dir(root, "quality-status")?;
    finish(&out, v)
}
