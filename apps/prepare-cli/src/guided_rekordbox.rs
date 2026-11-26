//! Automatic read-only discovery; reuse the existing configured database exporter.
//! Playlist selection is metadata-only and never starts audio or database writes.
use super::*;

/// 读取阶段的人话进度：与 `@session|` 同一约定（`@progress|阶段|已完成|总数|标签|人话`），
/// 由桌面外壳逐行转发上屏（人话上屏，诊断只进技术详情由外壳负责）。
/// 数字来自已完成的真实工作项与已读到的计数，不用计时器；`total` 为 0 表示总数还不可预知。
fn progress(phase: &str, current: usize, total: usize, label: &str, message: &str) {
    eprintln!("@progress|{phase}|{current}|{total}|{label}|{message}");
}

pub(super) fn active_placements(catalog: &Value, i: &inv::Inventory) -> Result<Vec<inv::Placement>> {
    let active = rows(&catalog["tables"],"djmdPlaylist")?.iter().filter(|p|p["rb_local_deleted"].as_i64().unwrap_or(0)==0 && p["Attribute"]!=1).filter_map(|p|p["ID"].as_str()).collect::<BTreeSet<_>>();
    let refs = i.objects.iter().filter_map(|o|o.input.historical_track_id.as_deref().map(|id|(id,o.input.object_ref.as_str()))).collect::<BTreeMap<_,_>>();
    let mut out=vec![];
    for s in rows(&catalog["tables"],"djmdSongPlaylist")?.iter().filter(|s|s["rb_local_deleted"].as_i64().unwrap_or(0)==0) {
        let playlist=text(s,"PlaylistID")?;
        if !active.contains(playlist){continue;}
        let object_refs=refs.get(s["ContentID"].as_str().unwrap_or("")).map(|id|vec![(*id).to_owned()]).unwrap_or_default();
        let state=if object_refs.is_empty(){inv::PlacementState::Missing}else{inv::PlacementState::Present};
        out.push(inv::Placement{playlist_ref:playlist.into(),ordinal:s["TrackNo"].as_u64().ok_or("rekordbox_track_order")?,object_refs,exact_version:inv::Observation::unknown(),state});
    }
    out.sort_by(|a,b|a.playlist_ref.cmp(&b.playlist_ref).then(a.ordinal.cmp(&b.ordinal)));
    Ok(out)
}

pub(super) fn playlist_choices(catalog: &Value, i: &inv::Inventory) -> Result<Vec<Value>> {
    let raw = rows(&catalog["tables"], "djmdPlaylist")?;
    let mut indexed = BTreeMap::new();
    for p in raw.iter().filter(|p|p["rb_local_deleted"].as_i64().unwrap_or(0)==0) {
        require(indexed.insert(text(p,"ID")?,p).is_none(),"rekordbox_duplicate_playlist_id")?;
    }
    let mut counts = BTreeMap::<String,usize>::new();
    for p in &i.placements { *counts.entry(p.playlist_ref.clone()).or_default() += 1; }
    let mut choices = vec![];
    for p in indexed.values().copied().filter(|p|p["Attribute"]!=1) {
        let id = text(p,"ID")?;
        let mut path = vec![text(p,"Name")?.to_owned()];
        let mut seen = BTreeSet::from([id]);
        let mut parent = p["ParentID"].as_str();
        let mut hierarchy = "complete";
        while let Some(next) = parent.filter(|id|!id.is_empty() && *id!="root" && *id!="0") {
            require(seen.insert(next),"rekordbox_playlist_parent_cycle")?;
            let Some(node) = indexed.get(next) else { hierarchy="parent_unavailable"; break; };
            path.push(text(node,"Name")?.to_owned()); parent=node["ParentID"].as_str();
        }
        path.reverse();
        let smart=p["Attribute"]==4 || p["SmartList"].as_str().is_some_and(|s|!s.is_empty());
        let count=counts.get(id).copied().unwrap_or(0);
        choices.push(json!({"id":id,"name":p["Name"],"display_name":path.join(" / "),"parent_id":p["ParentID"],"hierarchy":hierarchy,"entries":if smart && count==0{Value::Null}else{json!(count)},"is_smart":smart,"membership_state":if smart && count==0{"dynamic_members_not_evaluated"}else{"stored_playlist_positions"}}));
    }
    choices.sort_by(|a,b|a["display_name"].as_str().cmp(&b["display_name"].as_str()).then(a["id"].as_str().cmp(&b["id"].as_str())));
    Ok(choices)
}
pub(super) fn view_many(q:&Value, playlist_ids:&[String])->Result<Value> {
    let ip = Path::new(text(&q["inventory"],"path")?);
    let cp = ip.parent().ok_or("rekordbox_inventory_parent")?.join("catalog.json");
    require(sha(ip)?==q["inventory"]["sha256"] && sha(&cp)?==q["catalog_sha256"],"rekordbox_saved_snapshot_changed")?;
    let i = inventory(ip)?;
    require(i.source_assertions["catalog_sha256"]==q["catalog_sha256"],"rekordbox_inventory_catalog_binding")?;
    let catalog = read(&cp)?;
    let objects = i.objects.iter().map(row).collect::<Vec<_>>();
    let playlists = playlist_choices(&catalog,&i)?;
    let scope = worklist::scope_many(&i,&playlists,&objects,playlist_ids)?;
    let wanted = rows(&scope,"objects")?.iter().filter_map(|o|o["object_ref"].as_str()).collect::<BTreeSet<_>>();
    let selected = objects.iter().filter(|o|o["object_ref"].as_str().is_some_and(|r|wanted.contains(r))).cloned().collect::<Vec<_>>();
    Ok(json!({"status":"rekordbox_readonly_ready","rekordbox_session":q["session"],"inventory":ip,"inventory_sha256":q["inventory"]["sha256"],"database":q["database"],"database_sha256":q["database_sha256"],"discovery":"rekordbox_masterDbDirectory","objects":selected,"playlists":playlists,"placements":i.placements,"worklist_scope":scope,"library_summary":{"records":i.objects.len(),"playlists":playlists.len(),"positions":i.placements.len()},"audio_read_attempts":0,"fresh_scanner_batches":0,"network_requests":0,"automatic_scan":false,"original_library_write":false,"production_accepted":false,"summary_text":format!("已自动读取 rekordbox：{} 首音乐、{} 个歌单。当前范围 {} 首 / {} 个歌单位置；未检测或修改音乐。选择歌单即可查看，原有评分、备注与 Cue 点保留。",i.objects.len(),playlists.len(),selected.len(),scope["positions"].as_array().map_or(0,Vec::len))}))
}
pub(super) fn compatible_inventory(old: &inv::Inventory, new: &inv::Inventory) -> Result<()> {
    require(!new.source_assertions["database_sha256"].is_null() && old.source_assertions["database_sha256"]==new.source_assertions["database_sha256"] && old.objects.len()==new.objects.len(),"rekordbox_context_snapshot_changed")?;
    let before=old.objects.iter().map(|o|(o.input.object_ref.as_str(),&o.input)).collect::<BTreeMap<_,_>>();
    for o in &new.objects {
        let previous=before.get(o.input.object_ref.as_str()).ok_or("rekordbox_context_identity_changed")?;
        require(previous.historical_track_id==o.input.historical_track_id && previous.historical_uuid==o.input.historical_uuid && previous.canonical_file_path==o.input.canonical_file_path && previous.expected_before==o.input.expected_before && previous.library_protected==o.input.library_protected && previous.source_assertions["original_row"]["ImagePath"]==o.input.source_assertions["original_row"]["ImagePath"],"rekordbox_context_identity_or_protected_fields_changed")?;
    }
    Ok(())
}
pub(super) fn open(a: &Args, root: &Path) -> Result<Value> {
    require(a.opt("--input").is_none() && a.opt("--inventory").is_none(),"rekordbox_uses_configured_database")?;
    progress("library_open",0,1,"打开曲库","正在打开 rekordbox 曲库…");
    let db = huaidj_rekordbox_scope::configured::configured_snapshot_database().map_err(|e|e.to_string())?;
    progress("library_open",1,1,"打开曲库","已找到曲库，正在只读核对…");
    progress("library_playlists",0,0,"读取歌单","正在读取曲库里的歌单与曲目…");
    let dir = unique_dir(root,"rekordbox")?;
    note(&dir,"自动读取配置中的曲库和歌单；不打开音频，不改原库")?;
    let mut load = Args::default(); load.0.insert("--input".into(),vec![db.to_string_lossy().into_owned()]);
    let (ip,i) = load_library(&load,root,&dir)?;
    let catalog = read(&ip.parent().ok_or("rekordbox_inventory_parent")?.join("catalog.json"))?;
    // Keep the raw export unchanged; active membership is a separate sealed
    // inventory. Tombstones never reappear as selectable music or song positions.
    let snapshot=ip.parent().ok_or("rekordbox_inventory_parent")?.join("active-membership-input.json");
    save(&snapshot,&serde_json::to_value(inv::SnapshotInput{schema:"mixtape.inventory-input.v1".into(),source_kind:inv::SourceKind::HistoricalExport,observed_at:i.sources.first().and_then(|s|s.observed_at.clone()),version:Some("rekordbox_active_membership.1".into()),objects:i.objects.iter().map(|o|o.input.clone()).collect(),placements:active_placements(&catalog,&i)?,source_assertions:i.source_assertions.clone()}).map_err(|e|e.to_string())?)?;
    let active=inv::parse_snapshot(&fs::read(&snapshot).map_err(|e|e.to_string())?,&sha(&snapshot)?,inv::SourceKind::HistoricalExport)?;
    let ip=ip.parent().ok_or("rekordbox_inventory_parent")?.join("inventory-active.json");
    save(&ip,&serde_json::to_value(active).map_err(|e|e.to_string())?)?;
    progress("library_snapshot",0,0,"生成清单","正在生成清单与快照…");
    progress("library_snapshot",1,3,"生成清单","清单快照已生成，正在建立只读检查记录…");
    let q = json!({"schema":"mixtape.rekordbox-auto-session.v1","session":dir,"owned_workdir":root,"database":db,"database_sha256":catalog["database_sha256"],"inventory":{"path":ip,"sha256":sha(&ip)?},"catalog_sha256":sha(&ip.parent().ok_or("rekordbox_inventory_parent")?.join("catalog.json"))?,"playlist_id":a.opt("--playlist-id")});
    let mut q=q;q["state_root"]=json!(a.opt("--state-root"));
    library_context::prepare(&mut q,root)?;
    progress("library_snapshot",2,3,"生成清单","只读检查记录已建立，正在生成本次清单…");
    let ids=worklist::requested(a,&json!({}))?;worklist::set_selection(&mut q,&ids);
    let mut result = view_many(&q,&ids)?;
    progress("library_snapshot",3,3,"生成清单","清单已生成，正在收尾…");
    // Report which Rekordbox-named processes were present when the library was
    // read, so the UI can explain the read-only snapshot honestly.
    let process_state = huaidj_rekordbox_scope::closed::classify()
        .unwrap_or(huaidj_rekordbox_scope::closed::State::UnknownProcess);
    result["rekordbox_process_state"]=json!(process_state.as_str());
    if let Some(notice)=huaidj_rekordbox_scope::closed::notice(process_state) {
        result["source_notice"]=json!(notice);
    }
    save(&dir.join("rekordbox-session.json"),&q)?;
    result["rekordbox_session_sha256"]=json!(sha(&dir.join("rekordbox-session.json"))?);
    result["workflow_context_state"]=q["workflow_context_state"].clone();
    finish(&dir,result)
}
pub(super) fn scope(a: &Args, root: &Path) -> Result<Value> {
    require(a.opt("--scope").map_or(true,|s|s=="all") && !(a.opt("--scope")==Some("all") && a.opt("--playlist-id").is_some()),"rekordbox_scope_all_or_playlist")?;
    let prior = a.path("--run")?;
    let pin = ReadOnlyFile::open(&prior.join("rekordbox-session.json"))?;
    require(pin.fact()["sha256"]==a.get("--session-sha")?,"rekordbox_saved_session_changed")?;
    let mut q = pin.json()?;
    require(q["schema"]=="mixtape.rekordbox-auto-session.v1" && q["session"]==json!(prior),"rekordbox_saved_session_contract")?;
    let dir = unique_dir(root,"rekordbox-scope")?;
    let ids=worklist::requested(a,&json!({}))?;
    q["session"]=json!(dir); q["owned_workdir"]=json!(root);worklist::set_selection(&mut q,&ids);
    let mut result = view_many(&q,&ids)?;
    pin.check()?;
    save(&dir.join("rekordbox-session.json"),&q)?;
    result["rekordbox_session_sha256"]=json!(sha(&dir.join("rekordbox-session.json"))?);
    finish(&dir,result)
}

pub(super) fn status(a: &Args, root: &Path) -> Result<Value> {
    let prior = a.path("--run")?;
    let pin = ReadOnlyFile::open(&prior.join("rekordbox-session.json"))?;
    if let Some(expected) = a.opt("--session-sha") {
        require(pin.fact()["sha256"]==expected,"rekordbox_saved_session_changed")?;
    }
    let q = pin.json()?;
    require(q["schema"]=="mixtape.rekordbox-auto-session.v1" && q["session"]==json!(prior),"rekordbox_saved_session_contract")?;
    let mut result = view_many(&q,&worklist::saved_ids(&q)?)?;
    pin.check()?;
    result["rekordbox_session_sha256"]=pin.fact()["sha256"].clone();
    result["session_original"]=json!(prior);
    result["saved_snapshot_only"]=json!(true);
    result["summary_text"]=json!(format!("已重新打开保存的曲库快照：{} 首音乐、{} 个歌单。未重新读取当前数据库或音频；可切换歌单，刷新曲库时点击当前库只读快照。",result["library_summary"]["records"],result["library_summary"]["playlists"]));
    finish(&unique_dir(root,"rekordbox-status")?,result)
}

#[cfg(test)] mod tests {
    use super::*;
    fn empty_inventory() -> inv::Inventory {
        inv::Inventory {schema:"mixtape.inventory.v1".into(),module_version:"test".into(),inventory_sha256:String::new(),sources:vec![],objects:vec![],placements:vec![],source_assertions:json!({}),can_write:false}
    }
    #[test] fn playlist_hierarchy_keeps_same_names_and_empty_playlists() {
        let c=json!({"tables":{"djmdPlaylist":[{"ID":"f","Name":"演出","Attribute":1,"ParentID":"root"},{"ID":"p","Name":"暖场","Attribute":0,"ParentID":"f"},{"ID":"q","Name":"暖场","Attribute":0,"ParentID":"root"}]}});
        let out=playlist_choices(&c,&empty_inventory()).unwrap();
        assert_eq!(out.len(),2); assert!(out.iter().any(|p|p["display_name"]=="演出 / 暖场")); assert!(out.iter().any(|p|p["display_name"]=="暖场")); assert_eq!(out[0]["entries"],0); assert_ne!(out[0]["id"],out[1]["id"]);
        assert_eq!(worklist::scope(&empty_inventory(),&out,&[],Some("p")).unwrap()["positions"],json!([]));
    }
    #[test] fn duplicate_or_cyclic_playlist_ids_never_pick_a_candidate() {
        let duplicate=json!({"tables":{"djmdPlaylist":[{"ID":"p","Name":"A","Attribute":0},{"ID":"p","Name":"B","Attribute":0}]}});
        assert!(playlist_choices(&duplicate,&empty_inventory()).unwrap_err().contains("duplicate"));
        let cycle=json!({"tables":{"djmdPlaylist":[{"ID":"p","Name":"A","Attribute":0,"ParentID":"f"},{"ID":"f","Name":"B","Attribute":1,"ParentID":"p"}]}});
        assert!(playlist_choices(&cycle,&empty_inventory()).unwrap_err().contains("cycle"));
    }
    #[test] fn deleted_and_smart_playlists_do_not_become_active_empty_playlists() {
        let c=json!({"tables":{"djmdPlaylist":[{"ID":"p","Name":"已删除","Attribute":0,"rb_local_deleted":1},{"ID":"smart","Name":"动态歌单","Attribute":4,"SmartList":"rule"}]}});
        let out=playlist_choices(&c,&empty_inventory()).unwrap();assert_eq!(out.len(),1);assert_eq!(out[0]["id"],"smart");assert!(out[0]["entries"].is_null());assert_eq!(out[0]["membership_state"],"dynamic_members_not_evaluated");
    }
    #[test] fn active_membership_keeps_missing_and_duplicate_positions_and_drops_tombstones() {
        let c=json!({"tables":{"djmdPlaylist":[{"ID":"p","Attribute":0},{"ID":"deleted","Attribute":0,"rb_local_deleted":1}],"djmdSongPlaylist":[{"PlaylistID":"p","ContentID":"missing","TrackNo":7},{"PlaylistID":"p","ContentID":"missing","TrackNo":2},{"PlaylistID":"p","ContentID":"removed","TrackNo":3,"rb_local_deleted":1},{"PlaylistID":"deleted","ContentID":"other","TrackNo":1}]}});
        let out=active_placements(&c,&empty_inventory()).unwrap();assert_eq!(out.len(),2);assert_eq!(out[0].ordinal,2);assert_eq!(out[1].ordinal,7);assert_eq!(out[0].state,inv::PlacementState::Missing);assert!(out[0].object_refs.is_empty());
    }
    #[test] fn reopening_saved_playlist_preserves_evidence_and_never_refreshes_database_or_audio() {
        let root=std::env::temp_dir().join(format!("rekordbox-reopen-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let prior=unique_dir(&root,"saved").unwrap();let library=prior.join("library");fs::create_dir(&library).unwrap();
        let catalog=library.join("catalog.json");save(&catalog,&json!({"tables":{"djmdPlaylist":[{"ID":"p","Name":"演出歌单","Attribute":0,"ParentID":"root"}]}})).unwrap();
        let mut protected=inv::Protected::unknown();protected.manual_rating=inv::Observation::known(json!(4));protected.notes=inv::Observation::known(json!("保留手工备注"));
        let input=inv::SnapshotInput{schema:"mixtape.inventory-input.v1".into(),source_kind:inv::SourceKind::HistoricalExport,observed_at:None,version:None,objects:vec![inv::ObjectInput{object_ref:"track".into(),source_namespace:"saved".into(),canonical_file_path:"C:/not-opened/owned.mp3".into(),expected_before:inv::ExpectedBefore{size:None,mtime_ns:None,full_sha256:None,file_identity:None},historical_track_id:Some("1".into()),historical_uuid:Some("u".into()),file_tags:inv::Observation::unknown(),library_protected:protected,source_assertions:json!({}),quality_observation:inv::Observation::unknown(),scanner_report_sha256:None,uncertainty:vec![]}],placements:vec![inv::Placement{playlist_ref:"p".into(),ordinal:1,object_refs:vec!["track".into()],exact_version:inv::Observation::unknown(),state:inv::PlacementState::Present},inv::Placement{playlist_ref:"p".into(),ordinal:2,object_refs:vec!["track".into()],exact_version:inv::Observation::unknown(),state:inv::PlacementState::Present},inv::Placement{playlist_ref:"p".into(),ordinal:3,object_refs:vec![],exact_version:inv::Observation::unknown(),state:inv::PlacementState::Missing}],source_assertions:json!({"catalog_sha256":sha(&catalog).unwrap()})};
        let raw=serde_json::to_vec(&input).unwrap();let i=inv::parse_snapshot(&raw,&inv::hash(&raw),inv::SourceKind::HistoricalExport).unwrap();let ip=library.join("inventory-active.json");save(&ip,&serde_json::to_value(i).unwrap()).unwrap();
        let qp=prior.join("rekordbox-session.json");save(&qp,&json!({"schema":"mixtape.rekordbox-auto-session.v1","session":prior,"owned_workdir":root,"database":"C:/not-opened/master.db","database_sha256":"saved","inventory":{"path":ip,"sha256":sha(&ip).unwrap()},"catalog_sha256":sha(&catalog).unwrap(),"playlist_id":"p"})).unwrap();
        let original=fs::read(&qp).unwrap();let original_ip=fs::read(&ip).unwrap();let mut a=Args::default();a.0.insert("--run".into(),vec![prior.to_string_lossy().into_owned()]);a.0.insert("--session-sha".into(),vec![sha(&qp).unwrap()]);
        let result=super::super::control(&a,&root,"status").unwrap();assert_eq!(result["rekordbox_session"],json!(prior));assert_eq!(result["saved_snapshot_only"],true);assert_eq!(result["worklist_scope"]["positions"].as_array().unwrap().len(),3);assert_eq!(result["objects"].as_array().unwrap().len(),1);assert_eq!(result["objects"][0]["manual_rating"],4);assert_eq!(result["objects"][0]["notes"],"保留手工备注");assert_eq!(result["audio_read_attempts"],0);assert_eq!(result["automatic_scan"],false);assert_eq!(result["rb_write"],false);assert_eq!(fs::read(&qp).unwrap(),original);assert_eq!(fs::read(&ip).unwrap(),original_ip);
        for op in ["resume","restore","cancel"] {assert_eq!(super::super::control(&a,&root,op).unwrap_err(),"rekordbox_snapshot_read_only_use_scope_or_refresh");}assert!(!prior.join("cancel.json").exists());
        fs::write(&qp,[original.as_slice(),b" "].concat()).unwrap();assert_eq!(status(&a,&root).unwrap_err(),"rekordbox_saved_session_changed");fs::write(&qp,&original).unwrap();
        fs::write(&ip,[original_ip.as_slice(),b" "].concat()).unwrap();assert_eq!(status(&a,&root).unwrap_err(),"rekordbox_saved_snapshot_changed");fs::write(&ip,&original_ip).unwrap();assert!(status(&a,&root).is_ok());
    }
}
