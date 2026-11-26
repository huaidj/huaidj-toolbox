// SPDX-License-Identifier: GPL-3.0-or-later
//! Signed metadata-only recovery. Saved views grant no scan or write authority.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_identity_cover::public_source::{acquisition,origin};

const LIMIT:usize=1024;
fn fault<T>(r:std::result::Result<T,huaidj_identity_cover::public_source::transport::Fault>)->Result<T>{r.map_err(|e|format!("保存的歌单核验未通过：{}:{}",e.reason,e.stage))}
fn text<'a>(v:&'a Value,k:&str)->Result<&'a str>{v[k].as_str().ok_or_else(||format!("保存的歌单资料缺少 {k}"))}
fn owned(c:&Controller,p:&Path)->Result<()> {
    data_directory(p)?;
    let base=if p.starts_with(&c.state)&&p!=c.state {&c.state}else{&c.output};
    huaidj_audio_prepare::validate_owned_output(base,p)
}
fn same_path(a:&Path,b:&Path)->bool {a.to_string_lossy().replace('/',"\\").eq_ignore_ascii_case(&b.to_string_lossy().replace('/',"\\"))}
fn records(c:&Controller)->Result<Vec<PathBuf>> {
    let base=c.state.join("保存的曲库资料");
    huaidj_identity_cover::source_index::no_links(&base)?;
    if !base.exists(){return Ok(vec![]);}
    let mut dirs=vec![];
    for e in fs::read_dir(&base).map_err(|e|e.to_string())? {
        let e=e.map_err(|e|e.to_string())?;
        if !e.file_name().to_string_lossy().starts_with("task-"){continue;}
        if !e.file_type().map_err(|e|e.to_string())?.is_dir(){return Err("保存的歌单目录已变化".into());}
        if e.path().join("record.json").is_file(){dirs.push(e.path());}
        if dirs.len()>LIMIT{return Err("保存的歌单资料过多，已有记录保留".into());}
    }
    dirs.sort();Ok(dirs)
}
/// 曲库会话/清单/快照是「受保护的大文档」：真实曲库实测 20 MiB 上下。
/// `ReadOnlyFile::json()` 走 audio-prepare 的 `bytes()`，上限只有 8 MiB
/// （crates/audio-prepare/src/lib.rs:211-221），会把读得好的曲库判成 document_limit。
/// 这里统一用同一把门、上限 128 MiB 的入口，小文档（保存记录）仍走 json()。
fn large_document(pin:&ReadOnlyFile)->Result<Value> {
    serde_json::from_slice(&pin.organization_document_bytes()?).map_err(|e|e.to_string())
}
fn document(c:&Controller,dir:&Path)->Result<(Value,ReadOnlyFile)> {
    owned(c,dir)?;let pin=ReadOnlyFile::open(&dir.join("record.json"))?;
    let v:Value=serde_json::from_slice(&pin.raw_limit(512*1024)?).map_err(|e|e.to_string())?;
    fault(origin::verify_recent_task(&c.state,dir,&v))?;
    if v["task"]!="library_metadata_only"||v["audio_read_attempts"]!=0||v["network_requests"]!=0 {return Err("保存记录不是只读歌单资料".into());}
    pin.check()?;Ok((v,pin))
}
fn metadata(c:&Controller,context:&Value)->Result<Vec<ReadOnlyFile>> {
    let run=Path::new(text(context,"run")?);owned(c,run)?;
    let session=ReadOnlyFile::open(&run.join("rekordbox-session.json"))?;let q=large_document(&session)?;
    if session.fact()["sha256"]!=context["session_sha256"]||q["schema"]!="mixtape.rekordbox-auto-session.v1"||q["session"]!=json!(run)
        ||q["database"]!=context["database"]||q["database_sha256"]!=context["database_sha256"]||q["inventory"]!=context["inventory"]
        ||library_workflows::ids(&q)!=library_workflows::ids(context) {return Err("保存的歌单会话或范围已变化".into());}
    let ip=Path::new(text(&q["inventory"],"path")?);owned(c,ip)?;
    let cp=ip.parent().ok_or("保存的曲库目录缺失")?.join("catalog.json");owned(c,&cp)?;
    let inventory=ReadOnlyFile::open(ip)?;let catalog=ReadOnlyFile::open(&cp)?;
    let i=large_document(&inventory)?;
    if inventory.fact()["sha256"]!=q["inventory"]["sha256"]||catalog.fact()["sha256"]!=q["catalog_sha256"]
        ||i["source_assertions"]["catalog_sha256"]!=q["catalog_sha256"]||i["source_assertions"]["database_sha256"]!=q["database_sha256"] {return Err("保存的曲库清单已变化".into());}
    for p in [&session,&inventory,&catalog]{p.check()?;}
    Ok(vec![session,inventory,catalog])
}
pub(super) fn remember(c:&Controller)->Result<()> {
    let Some(q)=c.library.as_ref() else{return Ok(());};
    let context=json!({"run":q["rekordbox_session"],"session_sha256":q["rekordbox_session_sha256"],"database":q["database"],"database_sha256":q["database_sha256"],"inventory":{"path":q["inventory"],"sha256":q["inventory_sha256"]},"playlist_ids":library_workflows::ids(&q["worklist_scope"])});
    let pins=metadata(c,&context)?;
    let previous=records(c)?;
    if let Some(last)=previous.last(){let (v,_pin)=document(c,last)?;if v["library_context"]==context{return Ok(());}}
    if previous.len()>=LIMIT{return Err("保存的歌单资料过多，已有记录保留".into());}
    let dir=c.job(&c.state.join("保存的曲库资料"))?;
    let mut v=json!({"schema":"mixtape.dj-recent-task.v1","owned_workdir":c.state,"session":dir,"task":"library_metadata_only","library_context":context,"saved_at":SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e|e.to_string())?.as_secs(),"automatic_apply":false,"source_write":false,"rb_write":false,"audio_read_attempts":0,"network_requests":0});
    fault(origin::seal_recent_task(&c.state,&dir,&mut v))?;
    fault(acquisition::save(&dir.join("record.tmp"),&v))?;
    for pin in &pins{pin.check()?;}
    fs::rename(dir.join("record.tmp"),dir.join("record.json")).map_err(|e|e.to_string())?;
    Ok(())
}
fn temporary(error:&str)->bool {
    ["rekordbox_running_current_state_unknown","rekordbox_named_process_running_current_state_unknown","rekordbox_agent_running_current_state_unknown","source_io","process_snapshot_failed","process_snapshot_empty_or_failed","process_snapshot_incomplete","process_snapshot_self_missing"].iter().any(|k|error==*k||error.starts_with(&format!("{k}:")))
}
fn validate_view(context:&Value,q:&Value)->Result<()> {
    if q["database"]!=context["database"]||q["database_sha256"]!=context["database_sha256"]||q["inventory"]!=context["inventory"]["path"]
        ||q["inventory_sha256"]!=context["inventory"]["sha256"]||library_workflows::ids(&q["worklist_scope"])!=library_workflows::ids(context)
        ||q["saved_snapshot_only"]!=true||q["audio_read_attempts"]!=0||q["automatic_scan"]!=false||q["original_library_write"]!=false||q["network_requests"]!=0 {return Err("保存歌单的回读范围或只读状态不一致".into());}
    Ok(())
}
fn restore_with(c:&Controller,database:&Path,error:&str,read:impl FnOnce(&Value)->Result<Value>)->Result<Option<Value>> {
    if !temporary(error)||c.cancel.load(Ordering::SeqCst){return Ok(None);}
    for dir in records(c)?.into_iter().rev() {
        let (v,record)=document(c,&dir)?;let context=&v["library_context"];
        if !same_path(Path::new(text(context,"database")?),database){continue;}
        let pins=metadata(c,context)?;
        let mut q=read(context)?;validate_view(context,&q)?;
        for pin in &pins{pin.check()?;}record.check()?;
        q["saved_library_context"]=json!(true);q["automatic_library_restore"]=json!(true);
        q["live_discovery_error"]=json!(error);q["library_saved_at"]=v["saved_at"].clone();
        q["source_notice"]=json!(if error=="rekordbox_running_current_state_unknown" {"rekordbox 正在使用曲库，已恢复上次保存的歌单资料。退出 rekordbox 后可重新读取当前库；尚未扫描或修改音乐。"}else{"当前曲库暂时无法读取，已恢复上次保存的歌单资料。可选择歌单继续；尚未扫描或修改音乐。"});
        return Ok(Some(q));
    }
    Ok(None)
}
fn reopen(c:&Controller,context:&Value,emit:&dyn Fn(Value))->Result<Value> {
    let root=c.job(&c.state.join("发现记录"))?;
    c.call("status",&root,&["--run".into(),text(context,"run")?.into(),"--session-sha".into(),text(context,"session_sha256")?.into()],emit)
}
pub(super) fn restore(c:&Controller,error:&str,emit:&dyn Fn(Value))->Result<Option<Value>> {
    if !temporary(error)||c.cancel.load(Ordering::SeqCst){return Ok(None);}
    if records(c)?.is_empty(){return Ok(None);}
    // Resolve the selected library through settings only, never the live DB.
    let database=huaidj_prepare_cli::guided::configured_library_location()?;
    let q=restore_with(c,&database,error,|ctx|reopen(c,ctx,emit))?;
    if q.is_some()&&!same_path(&database,&huaidj_prepare_cli::guided::configured_library_location()?) {return Err("当前选择的曲库已变化，保存资料保留".into());}
    Ok(q)
}

#[cfg(test)] mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize,Ordering};
    fn fixture()->Controller {
        let root=std::env::temp_dir().join(format!("saved-library-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let mut c=Controller::new(Tool::Prepare,root.join("not-executed.exe"),root.clone()).unwrap();
        let lib=root.join("snapshot");fs::create_dir(&lib).unwrap();let ip=lib.join("inventory.json");let cp=lib.join("catalog.json");
        fs::write(&cp,b"{}").unwrap();let ch=ReadOnlyFile::open(&cp).unwrap().fact()["sha256"].clone();
        fs::write(&ip,serde_json::to_vec(&json!({"source_assertions":{"database_sha256":"saved-db-sha","catalog_sha256":ch}})).unwrap()).unwrap();
        let iv=json!({"path":ip,"sha256":ReadOnlyFile::open(&ip).unwrap().fact()["sha256"]});
        fs::write(lib.join("rekordbox-session.json"),serde_json::to_vec(&json!({"schema":"mixtape.rekordbox-auto-session.v1","session":lib,"owned_workdir":root,"database":root.join("never-opened/master.db"),"database_sha256":"saved-db-sha","inventory":iv,"catalog_sha256":ch,"playlist_ids":["a","b"]})).unwrap()).unwrap();
        c.library=Some(json!({"rekordbox_session":lib,"rekordbox_session_sha256":ReadOnlyFile::open(&lib.join("rekordbox-session.json")).unwrap().fact()["sha256"],"database":root.join("never-opened/master.db"),"database_sha256":"saved-db-sha","inventory":ip,"inventory_sha256":iv["sha256"],"worklist_scope":{"playlist_ids":["a","b"]}}));remember(&c).unwrap();c
    }
    fn view(ctx:&Value)->Value {json!({"database":ctx["database"],"database_sha256":ctx["database_sha256"],"inventory":ctx["inventory"]["path"],"inventory_sha256":ctx["inventory"]["sha256"],"worklist_scope":{"playlist_ids":ctx["playlist_ids"]},"saved_snapshot_only":true,"audio_read_attempts":0,"network_requests":0,"automatic_scan":false,"original_library_write":false})}
    fn db(c:&Controller)->PathBuf {PathBuf::from(c.library.as_ref().unwrap()["database"].as_str().unwrap())}
    #[test] fn cold_metadata_recovery_keeps_exact_multiple_playlists_without_touching_sources() {
        let c=fixture();let db=db(&c);assert!(!db.exists());let calls=AtomicUsize::new(0);
        let cold=Controller::new(Tool::Prepare,c.backend.clone(),c.state.clone()).unwrap();
        let q=restore_with(&cold,&db,"rekordbox_running_current_state_unknown",|ctx|{calls.fetch_add(1,Ordering::SeqCst);Ok(view(ctx))}).unwrap().unwrap();
        assert_eq!(calls.load(Ordering::SeqCst),1);assert_eq!(q["worklist_scope"]["playlist_ids"],json!(["a","b"]));assert_eq!(q["automatic_library_restore"],true);assert_eq!(q["audio_read_attempts"],0);assert!(!db.exists());
        remember(&c).unwrap();assert_eq!(records(&c).unwrap().len(),1);
    }
    #[test] fn missing_record_other_database_cancel_and_integrity_errors_do_not_reopen() {
        let c=fixture();let db=db(&c);
        assert!(restore_with(&c,&c.state.join("another/master.db"),"source_io",|_|panic!("wrong profile")).unwrap().is_none());
        for e in ["source_changed","backend_changed","rekordbox_saved_snapshot_changed","reparse_source","source_io_with_other_error"]{assert!(restore_with(&c,&db,e,|_|panic!("integrity error")).unwrap().is_none());}
        c.cancel.store(true,Ordering::SeqCst);assert!(restore_with(&c,&db,"source_io",|_|panic!("cancelled")).unwrap().is_none());
    }
    #[test] fn tampered_signed_record_and_changed_snapshot_are_refused_before_backend() {
        for kind in ["record","snapshot"] {
            let c=fixture();let db=db(&c);
            let p=if kind=="record" {records(&c).unwrap()[0].join("record.json")} else {c.state.join("snapshot/inventory.json")};
            let mut v:Value=serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();v["changed"]=json!(true);fs::write(&p,serde_json::to_vec(&v).unwrap()).unwrap();
            assert!(restore_with(&c,&db,"source_io",|_|panic!("tampered metadata cannot reach backend")).is_err());
        }
    }
    #[test] fn source_scope_and_read_only_flags_cannot_be_promoted_by_a_backend_view() {
        for field in ["database","database_sha256","inventory","inventory_sha256","worklist_scope","saved_snapshot_only","audio_read_attempts","network_requests","automatic_scan","original_library_write"] {
            let c=fixture();let db=db(&c);
            assert!(restore_with(&c,&db,"source_io",|ctx|{let mut q=view(ctx);q[field]=Value::Null;Ok(q)}).is_err(),"{field}");
        }
    }
    #[test]
    #[ignore="requires pinned current backend and immutable generated multi-playlist fixture on F"]
    fn actual_cli_cold_saved_library_readback_only_reads_bound_metadata() {
        let fixture=PathBuf::from(std::env::var("MIXTAPE_SAVED_LIBRARY_FIXTURE_ROOT").unwrap());
        let root=PathBuf::from(std::env::var("MIXTAPE_TEST_DATA_ROOT").unwrap()).join(format!("saved-library-cli-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let backend=PathBuf::from(std::env::var("MIXTAPE_TEST_BACKEND").unwrap());assert_eq!(ReadOnlyFile::open(&backend).unwrap().fact()["sha256"],std::env::var("MIXTAPE_TEST_BACKEND_SHA").unwrap());
        let mut c=Controller::new(Tool::Prepare,backend.clone(),root.clone()).unwrap();c.output=fixture.clone();
        let run=fixture.join("state/initial");let runs=fs::read_dir(&run).unwrap().map(|e|e.unwrap().path()).filter(|p|p.join("rekordbox-session.json").is_file()).collect::<Vec<_>>();assert_eq!(runs.len(),1);
        let session=ReadOnlyFile::open(&runs[0].join("rekordbox-session.json")).unwrap();
        // Preserve the exact saved path spelling: Windows accepts both separators,
        // while the session contract intentionally binds the serialized path.
        let saved_run=PathBuf::from(session.json().unwrap()["session"].as_str().unwrap());
        assert_eq!(fs::canonicalize(&saved_run).unwrap(),fs::canonicalize(&runs[0]).unwrap());
        let session_sha=session.fact()["sha256"].as_str().unwrap().to_owned();session.check().unwrap();
        c.perform(Action::BindLibrary{run:saved_run,session_sha},&|_|{}).unwrap();
        c.perform(Action::ViewPlaylists{playlists:vec!["p2".into(),"p1".into()]},&|_|{}).unwrap();let original=c.library.clone().unwrap();let db=db(&c);drop(c);
        let mut cold=Controller::new(Tool::Prepare,backend,root.clone()).unwrap();cold.output=fixture;
        let q=restore_with(&cold,&db,"rekordbox_running_current_state_unknown",|ctx|reopen(&cold,ctx,&|_|{})).unwrap().unwrap();
        assert_eq!(q["worklist_scope"],original["worklist_scope"]);assert_eq!(q["objects"],original["objects"]);assert_eq!(q["audio_read_attempts"],0);assert_eq!(q["network_requests"],0);assert_eq!(q["fresh_scanner_batches"],0);assert_eq!(q["original_library_write"],false);
        cold.library=Some(q);cold.perform(Action::ViewPlaylists{playlists:vec!["p1".into()]},&|_|{}).unwrap();
        let changed=restore_with(&cold,&db,"source_io",|ctx|reopen(&cold,ctx,&|_|{})).unwrap().unwrap();
        assert_eq!(library_workflows::ids(&changed["worklist_scope"]),vec!["p1"]);assert_eq!(changed["objects"].as_array().unwrap().len(),2);
        let proof=json!({"schema":"mixtape.saved-library-cli-proof.v1","status":"PASS","multi_playlist_ids":["p1","p2"],"objects":original["objects"].as_array().unwrap().len(),"changed_selection_persisted":["p1"],"audio_read_attempts":0,"network_requests":0,"original_library_write":false,"cold_reopen":true,"live_busy_error":"injected; no native application affected","native_GUI":"NOT_RUN","actual_live_discovery_fallback":"NOT_RUN"});
        fs::write(root.join("WORKFLOW_PROOF.json"),serde_json::to_vec_pretty(&proof).unwrap()).unwrap();println!("SAVED_LIBRARY_PROOF={}",root.join("WORKFLOW_PROOF.json").display());
    }
}
