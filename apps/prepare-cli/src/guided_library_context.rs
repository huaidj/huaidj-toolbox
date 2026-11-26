//! Append-only internal workflow context. Reuses saved shared-core inputs and
//! review sessions; discovering or opening it never scans audio.
use super::*;
#[path="guided_library_initialize.rs"]
mod initialize;

fn reference(p: &Path) -> Result<Value> { Ok(json!({"path":p,"sha256":sha(p)?})) }
fn pinned(r: &Value) -> Result<Value> {
    metadata::pinned(r).map(|(v,_)|v).map_err(|e| if e=="pinned_metadata_document_changed" {"rekordbox_internal_context_input_changed".into()}else{e})
}
fn auto_session(a: &Args, key: &str) -> Result<Value> {
    let dir=a.path(key)?;let pin=ReadOnlyFile::open(&dir.join("rekordbox-session.json"))?;
    require(pin.fact()["sha256"]==a.get("--session-sha")?,"rekordbox_saved_session_changed")?;
    let q=pin.json()?;
    require(q["schema"]=="mixtape.rekordbox-auto-session.v1" && q["session"]==json!(dir),"rekordbox_saved_session_contract")?;
    let i=pinned(&q["inventory"])?;let i=inv::read_inventory(&serde_json::to_vec(&i).map_err(|e|e.to_string())?)?;
    let cp=Path::new(text(&q["inventory"],"path")?).parent().ok_or("rekordbox_inventory_parent")?.join("catalog.json");
    require(sha(&cp)?==q["catalog_sha256"] && i.source_assertions["catalog_sha256"]==q["catalog_sha256"] && i.source_assertions["database_sha256"]==q["database_sha256"],"rekordbox_saved_snapshot_changed")?;
    pin.check()?;Ok(q)
}
fn state_directory(state: &Path, db_sha: &str) -> Result<PathBuf> {
    require(db_sha.len()==64 && db_sha.bytes().all(|b|b.is_ascii_hexdigit()),"rekordbox_context_database_sha")?;
    huaidj_conversion_outcome::validate_local_path(state)?;
    huaidj_identity_cover::source_index::no_links(state)?;
    require(state.is_dir(),"rekordbox_context_state_root_missing")?;
    let p=state.join("坏DJ工具箱-State").join("rekordbox").join(db_sha.to_lowercase());
    huaidj_identity_cover::source_index::no_links(&p)?;
    Ok(p)
}
fn latest(state: &Path, db_sha: &str) -> Result<Value> {
    let dir=state_directory(state,db_sha)?;
    require(dir.is_dir(),"rekordbox_internal_context_unavailable")?;
    let mut candidates=vec![];
    for e in fs::read_dir(&dir).map_err(|e|e.to_string())? {
        let e=e.map_err(|e|e.to_string())?;let name=e.file_name().to_string_lossy().into_owned();
        if name.starts_with("context-") && name.ends_with(".json") {
            require(e.file_type().map_err(|e|e.to_string())?.is_file(),"rekordbox_internal_context_not_regular")?;
            candidates.push(e.path());
        }
    }
    candidates.sort();
    let p=candidates.last().ok_or("rekordbox_internal_context_unavailable")?;
    let r=reference(p)?;let q=pinned(&r)?;
    require(q["schema"]=="mixtape.rekordbox-workflow-context.v1" && q["database_sha256"]==db_sha,"rekordbox_internal_context_contract")?;
    Ok(json!({"reference":r,"document":q}))
}
pub(super) fn discover(q: &mut Value) {
    let lookup=(||{let state=Path::new(text(q,"state_root")?);latest(state,text(q,"database_sha256")?)})();
    match lookup {Ok(v)=>{q["workflow_context"]=v["reference"].clone();q["workflow_context_state"]=json!("saved_context_not_yet_revalidated");},Err(e)=>{q["workflow_context"]=Value::Null;q["workflow_context_state"]=json!(e);}}
}
pub(super) fn prepare(q: &mut Value, root: &Path) -> Result<()> {
    if q["state_root"].as_str().is_none() { discover(q); return Ok(()); }
    let state=PathBuf::from(text(q,"state_root")?);
    let found=match latest(&state,text(q,"database_sha256")?) {
        Ok(v)=>v,
        Err(e) if e=="rekordbox_internal_context_unavailable" => initialize::create(q,root,&state)?,
        Err(e)=>return Err(e),
    };
    q["workflow_context"]=found["reference"].clone();
    q["workflow_context_state"]=json!(if found["document"]["initial_library"]==true{"metadata_only_initial_context"}else{"saved_context_not_yet_revalidated"});
    Ok(())
}
/// Reopen an older metadata snapshot in the same owned state, without asking
/// the user to manufacture audit/cache files. A pinned context is never reset.
pub(super) fn initialize_saved(a: &Args, root: &Path) -> Result<Value> {
    let mut q=auto_session(a,"--run")?;
    if let Some(state)=a.opt("--state-root") {
        require(q["state_root"].as_str().map_or(true,|old|Path::new(old)==Path::new(state)),"rekordbox_initial_state_root_changed")?;
        q["state_root"]=json!(state);
    }
    require(q["state_root"].is_string(),"rekordbox_initial_state_root_required")?;
    if q["workflow_context"].is_object() {pinned(&q["workflow_context"])?;} else {prepare(&mut q,root)?;}
    let dir=unique_dir(root,"rekordbox-initialized")?;
    q["session"]=json!(dir);q["owned_workdir"]=json!(root);
    save(&dir.join("rekordbox-session.json"),&q)?;
    let mut result=rekordbox::view_many(&q,&worklist::saved_ids(&q)?)?;
    result["rekordbox_session_sha256"]=json!(sha(&dir.join("rekordbox-session.json"))?);
    result["workflow_context_state"]=q["workflow_context_state"].clone();
    result["workflow_context"]=q["workflow_context"].clone();
    result["summary_text"]=json!("曲库检测与缺图清单已准备；尚未检测或修改音乐。已有排除策略保留，选择歌单后可继续。");
    finish(&dir,result)
}
pub(super) fn register(a: &Args, root: &Path) -> Result<Value> {
    let auto=auto_session(a,"--input")?;let ip=Path::new(text(&auto["inventory"],"path")?);
    let run=a.path("--run")?;let quality_path=run.join("quality-session.json");let quality_ref=reference(&quality_path)?;let q=pinned(&quality_ref)?;
    require(q["schema"]=="mixtape.quality-session.v1" && q["session"]==json!(run),"rekordbox_context_quality_session")?;
    for f in ["inventory","audit","historical"] {pinned(&q["inputs"][f])?;}
    rekordbox::compatible_inventory(&inventory(Path::new(text(&q["inputs"]["inventory"],"path")?))?,&inventory(ip)?)?;
    let mut params=Args::default();
    for (arg,f) in [("--inventory","inventory"),("--coverage-audit","audit"),("--cache","historical")] {params.0.insert(arg.into(),vec![if f=="inventory"{ip.to_string_lossy().into_owned()}else{text(&q["inputs"][f],"path")?.into()}]);}
    quality::inputs(&params)?;
    let history_saved=if let Some(p)=a.opt("--source-session") {
        let run=Path::new(p);let parent=run.parent().ok_or("rekordbox_context_history_root")?;
        let mut args=Args::default();args.0.insert("--run".into(),vec![p.into()]);
        let status=history::status(&args,parent)?;
        let ledger=read(&Path::new(text(&status,"history_ledger")?).join("history-ledger.json"))?;
        rekordbox::compatible_inventory(&inventory(Path::new(text(&ledger,"inventory")?))?,&inventory(ip)?)?;
        require(ledger["audit_sha256"]==q["inputs"]["audit"]["sha256"],"rekordbox_context_audit_disagreement")?;
        let name=if run.join("history-review.json").is_file(){"history-review.json"}else if run.join("history-source-log.json").is_file(){"history-source-log.json"}else{"history-ledger.json"};
        json!({"session":run,"owned_root":parent,"head":reference(&run.join(name))?})
    } else {Value::Null};
    let additional_history=if let Some(p)=a.opt("--history-session") {
        require(history_saved.is_object(),"rekordbox_context_primary_history_required")?;
        let run=Path::new(p);let parent=run.parent().ok_or("rekordbox_context_history_root")?;
        require(history_saved["owned_root"]==json!(parent),"rekordbox_context_history_roots_differ")?;
        let mut args=Args::default();args.0.insert("--run".into(),vec![p.into()]);let status=history::status(&args,parent)?;
        let ledger=read(&Path::new(text(&status,"history_ledger")?).join("history-ledger.json"))?;
        rekordbox::compatible_inventory(&inventory(Path::new(text(&ledger,"inventory")?))?,&inventory(ip)?)?;
        require(ledger["audit_sha256"]==q["inputs"]["audit"]["sha256"],"rekordbox_context_audit_disagreement")?;
        let name=if run.join("history-review.json").is_file(){"history-review.json"}else if run.join("history-source-log.json").is_file(){"history-source-log.json"}else{"history-ledger.json"};
        json!({"session":run,"head":reference(&run.join(name))?})
    } else {Value::Null};
    let dir=state_directory(&a.path("--state-root")?,text(&auto,"database_sha256")?)?;
    fs::create_dir_all(&dir).map_err(|e|e.to_string())?;
    let rev=unique_dir(root,"context")?;
    let name=rev.file_name().ok_or("rekordbox_context_revision")?.to_string_lossy();
    let p=dir.join(format!("{name}.json"));
    save(&p,&json!({"schema":"mixtape.rekordbox-workflow-context.v1","database":auto["database"],"database_sha256":auto["database_sha256"],"quality_session":quality_ref,"quality_inputs":q["inputs"],"history_saved":history_saved,"additional_history":additional_history,"automatic_scan":false,"original_library_write":false}))?;
    let mut bound=auto;bound["session"]=json!(rev);bound["owned_workdir"]=json!(root);bound["state_root"]=json!(a.path("--state-root")?);bound["workflow_context"]=reference(&p)?;
    save(&rev.join("rekordbox-session.json"),&bound)?;
    let mut result=rekordbox::view_many(&bound,&worklist::saved_ids(&bound)?)?;result["rekordbox_session_sha256"]=json!(sha(&rev.join("rekordbox-session.json"))?);result["workflow_context"]=bound["workflow_context"].clone();result["summary_text"]=json!("已保存当前曲库的内部检测与封面会话绑定；排除项和复核决定保留。未打开音频或修改资料库。");finish(&rev,result)
}
pub(super) fn open(a: &Args, root: &Path, cover: bool) -> Result<Value> {
    let auto=auto_session(a,"--run")?;
    let found=if auto["workflow_context"].is_object() {json!({"reference":auto["workflow_context"],"document":pinned(&auto["workflow_context"])?})} else {
        // Explicit CLI migration may select an existing registry. Native entry
        // always uses the context pinned into its immutable auto session.
        let state=a.opt("--state-root").ok_or("rekordbox_internal_context_unavailable")?;
        latest(Path::new(state),text(&auto,"database_sha256")?)?
    };
    let q=&found["document"];
    require(q["schema"]=="mixtape.rekordbox-workflow-context.v1" && q["database_sha256"]==auto["database_sha256"],"rekordbox_internal_context_contract")?;
    require(q["database"]==auto["database"],"rekordbox_internal_context_database_path_changed")?;
    let saved_quality=pinned(&q["quality_session"])?;
    require(saved_quality["inputs"]==q["quality_inputs"],"rekordbox_internal_context_quality_binding_changed")?;
    for f in ["inventory","audit","historical"] {pinned(&q["quality_inputs"][f])?;}
    let ip=Path::new(text(&auto["inventory"],"path")?);
    let old_inventory=pinned(&q["quality_inputs"]["inventory"])?;
    let old_inventory=inv::read_inventory(&serde_json::to_vec(&old_inventory).map_err(|e|e.to_string())?)?;
    rekordbox::compatible_inventory(&old_inventory,&inventory(ip)?)?;
    require(a.opt("--scope").map_or(true,|v|v=="all") && !(a.opt("--scope")==Some("all") && a.opt("--playlist-id").is_some()),"rekordbox_scope_all_or_playlist")?;
    let playlists=worklist::requested(a,&auto)?;
    let mut params=Args::default();params.0.insert("--inventory".into(),vec![ip.to_string_lossy().into_owned()]);
    if !playlists.is_empty() {params.0.insert("--playlist-id".into(),playlists);}
    let mut result=if cover {
        let h=&q["history_saved"];require(h.is_object(),"rekordbox_internal_cover_context_unavailable")?;
        pinned(&h["head"])?;params.0.insert("--run".into(),vec![text(h,"session")?.into()]);
        if q["additional_history"].is_object() {pinned(&q["additional_history"]["head"])?;params.0.insert("--source-session".into(),vec![text(&q["additional_history"],"session")?.into()]);}
        // This shared scope operation verifies the original signed session and
        // carries its exact decisions/attempts into a new immutable ledger.
        history::scope_into(&params,Path::new(text(h,"owned_root")?),root)?
    } else {
        for (arg,field) in [("--coverage-audit","audit"),("--cache","historical")] {
            let (_,path)=metadata::pinned(&q["quality_inputs"][field])?;
            params.0.insert(arg.into(),vec![path.to_string_lossy().into_owned()]);
        }
        quality::open(&params,root)?
    };
    pinned(&found["reference"])?;
    result["automatic_dependencies"]=json!({"state":"verified_saved_context","context":found["reference"],"manual_internal_file_selection":false});
    result["initial_library"]=q["initial_library"].clone();
    result["rekordbox_origin_session"]=auto["session"].clone();
    result["audio_read_attempts"]=json!(0);result["fresh_scanner_batches"]=json!(0);
    // Save the automatic-entry report separately without replacing the report
    // already written by the shared quality/history operation.
    finish(&unique_dir(root,"automatic-entry")?,result)
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn missing_changed_or_wrong_snapshot_context_never_falls_back_to_scan() {
        let root=std::env::temp_dir().join(format!("library-context-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));fs::create_dir(&root).unwrap();
        let hash="a".repeat(64);assert_eq!(latest(&root,&hash).unwrap_err(),"rekordbox_internal_context_unavailable");
        let dir=state_directory(&root,&hash).unwrap();fs::create_dir_all(&dir).unwrap();
        save(&dir.join("context-1.json"),&json!({"schema":"mixtape.rekordbox-workflow-context.v1","database_sha256":hash})).unwrap();
        let found=latest(&root,&hash).unwrap();fs::write(dir.join("context-1.json"),b"{}").unwrap();
        assert_eq!(pinned(&found["reference"]).unwrap_err(),"rekordbox_internal_context_input_changed");
        assert_eq!(latest(&root,&hash).unwrap_err(),"rekordbox_internal_context_contract");
        assert!(latest(&root,&"b".repeat(64)).is_err());assert!(state_directory(&root,"../other").is_err());
    }
}

