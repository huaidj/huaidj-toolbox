//! Exact multi-playlist orchestration over the existing shared Rust services.
//! Merely changing scope never scans audio, contacts providers or writes the DB.
use super::*;
use std::collections::BTreeSet;

pub(super) fn ids(scope:&Value)->Vec<String> {
    scope["playlist_ids"].as_array().map(|a|a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_else(||scope["playlist_id"].as_str().map(str::to_owned).into_iter().collect())
}
pub(super) fn report_ids(report:&Value)->Vec<String> {
    report["adapter_playlist_ids"].as_array().map(|a|a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_else(||report["adapter_playlist_id"].as_str().map(str::to_owned).into_iter().collect())
}
fn validated(c:&Controller,requested:&[String])->Result<Vec<String>> {
    let q=c.library.as_ref().ok_or("尚未读取曲库，请先重新检测来源")?;
    let chosen=requested.iter().collect::<BTreeSet<_>>();
    if requested.len()>1024 || chosen.len()!=requested.len() || requested.iter().any(|id|id.trim().is_empty()) {return Err("歌单选择无效，请重新选择".into());}
    for id in requested {
        let found=q["playlists"].as_array().into_iter().flatten().filter(|p|p["id"]==*id).collect::<Vec<_>>();
        if found.len()!=1 {return Err("所选歌单已变化，请重新读取".into());}
        if found[0]["membership_state"]=="dynamic_members_not_evaluated" {return Err("此智能歌单的成员尚未解析，其他歌单可以正常处理".into());}
    }
    let mut ids=requested.to_vec();ids.sort();Ok(ids)
}
pub(super) fn params(args:&mut Vec<String>,ids:&[String]) {
    if ids.is_empty(){scope(args,None);}else{for id in ids {scope(args,Some(id));}}
}
fn annotate(result:&mut Value,ids:&[String],task:&str) {
    result["adapter_task"]=json!(task);
    result["adapter_playlist_id"]=if ids.len()==1 {json!(ids[0])}else{Value::Null};
    result["adapter_playlist_ids"]=json!(ids);
}
pub(super) fn view(c:&mut Controller,requested:&[String],emit:&dyn Fn(Value))->Result<()> {
    let ids=validated(c,requested)?;
    let root=c.job(&c.state.join("发现记录"))?;
    let mut args=c.library_binding()?;params(&mut args,&ids);
    let mut library=c.call("rekordbox-scope",&root,&args,emit)?;
    if self::ids(&library["worklist_scope"])!=ids {return Err("歌单范围回读不一致，未开始处理".into());}
    retain_saved_library_source(c.library.as_ref(),&mut library);
    c.library=Some(library);saved_library::remember(c)?;Ok(())
}
pub(super) fn cover(c:&mut Controller,requested:&[String],emit:&dyn Fn(Value))->Result<()> {
    if !matches!(c.tool,Tool::Prepare){return Err("封面补全请使用音频准备工具".into());}
    let ids=validated(c,requested)?;
    if self::ids(&c.library.as_ref().unwrap()["worklist_scope"])!=ids {view(c,&ids,emit)?;}
    if cover_queue::restore_playlists(c,&ids,emit)? {
        if !c.cancel.load(Ordering::SeqCst) && c.last.as_ref().is_some_and(|q|!q["database_artwork_index"].is_object()) {
            let mut report=c.last.clone().unwrap();database_covers::append(c,&mut report)?;c.last=Some(report);cover_queue::checkpoint(c)?;
        }
        return Ok(());
    }
    let root=c.job(&c.state.join("处理记录"))?;
    let mut args=c.library_binding()?;params(&mut args,&ids);
    let mut result=c.call("history-auto",&root,&args,emit)?;
    if self::ids(&result["worklist_scope"])!=ids {return Err("封面清单范围不一致，未写入音乐".into());}
    if !c.cancel.load(Ordering::SeqCst) {
        let run=result["history_session"].as_str().ok_or("封面清单未完成")?;
        result["local_index"]=c.call("history-local-index",&root,&["--run".into(),run.into()],emit)?;
    }
    annotate(&mut result,&ids,"cover");
    result["adapter_database_sha256"]=c.library.as_ref().unwrap()["database_sha256"].clone();
    if !c.cancel.load(Ordering::SeqCst){database_covers::append(c,&mut result)?;}
    c.last=Some(result);Ok(())
}
pub(super) fn scan(c:&mut Controller,requested:&[String],fresh:bool,emit:&dyn Fn(Value))->Result<()> {
    if !matches!(c.tool,Tool::Prepare|Tool::Health){return Err("请在音频准备或曲库体检中检查音质".into());}
    let ids=validated(c,requested)?;
    if self::ids(&c.library.as_ref().unwrap()["worklist_scope"])!=ids {view(c,&ids,emit)?;}
    let cache=if fresh{None}else{recent::quality_cache(c)?};
    let root=c.job(&c.state.join("处理记录"))?;
    let mut args=c.library_binding()?;params(&mut args,&ids);
    let q=c.call("quality-auto",&root,&args,emit)?;
    if self::ids(&q["worklist_scope"])!=ids {return Err("检测清单范围不一致，未打开音频".into());}
    let mut args=vec!["--run".into(),q["quality_session"].as_str().ok_or("检测清单未完成")?.into()];
    params(&mut args,&ids);
    // The user started this selected range. Reuse exact-content cache, measure misses.
    args.extend(["--fresh".into(),if fresh{"yes"}else{"no"}.into()]);
    if let Some(cache)=cache {args.extend(["--cache".into(),cache.to_string_lossy().into_owned()]);}
    let (keys,_pins)=provided_keys::args(c.provided_key.as_ref())?;args.extend(keys);
    let mut result=c.call("quality-scan",&root,&args,emit)?;
    user_scan_summary(&mut result);
    annotate(&mut result,&ids,if matches!(c.tool,Tool::Prepare){"localcheck"}else{"audit"});
    result["source_mode"]=json!("library");
    result["adapter_database_sha256"]=c.library.as_ref().unwrap()["database_sha256"].clone();
    result["rekordbox_origin_session"]=c.library.as_ref().unwrap()["rekordbox_session"].clone();
    c.last=Some(result);Ok(())
}
pub(super) fn resume_quality(c:&mut Controller,report:&Value,emit:&dyn Fn(Value))->Result<()> {
    let ids=report_ids(report);let library=c.library.as_ref().ok_or("保存的曲库范围尚未恢复")?;
    if self::ids(&library["worklist_scope"])!=ids||report["adapter_database_sha256"]!=library["database_sha256"] {return Err("曲库范围已变化，请打开原检测记录后继续".into());}
    let dir=Path::new(report["quality_session"].as_str().ok_or("检测会话缺失")?);
    huaidj_audio_prepare::validate_owned_output(&c.state,dir)?;
    let (keys,_pins)=provided_keys::args(c.provided_key.as_ref())?;let mut args=vec!["--run".into(),dir.to_string_lossy().into_owned()];args.extend(keys);
    let mut result=c.call("resume",dir.parent().ok_or("检测会话目录缺失")?,&args,emit)?;
    if self::ids(&result["worklist_scope"])!=ids {return Err("续测返回了不同歌单，原记录保留".into());}
    annotate(&mut result,&ids,report["adapter_task"].as_str().ok_or("检测任务类型缺失")?);
    for key in ["source_mode","adapter_database_sha256","rekordbox_origin_session"]{result[key]=report[key].clone();}
    user_scan_summary(&mut result);c.last=Some(result);Ok(())
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn plural_scope_does_not_collapse_to_whole_library_or_duplicate_flags() {
        let mut args=vec![];params(&mut args,&["a".into(),"b".into()]);
        assert_eq!(args,vec!["--playlist-id","a","--playlist-id","b"]);
        let mut r=json!({});annotate(&mut r,&["a".into(),"b".into()],"cover");
        assert_eq!(report_ids(&r),vec!["a","b"]);assert!(r["adapter_playlist_id"].is_null());
    }
    #[test] fn invalid_duplicate_and_unresolved_playlists_fail_before_work_or_backend_calls() {
        let c=Controller{tool:Tool::Prepare,backend:PathBuf::from("not-run"),state:PathBuf::from("not-created"),registry:PathBuf::from("not-created"),output:PathBuf::from("not-created"),files:vec![],provided_key:None,
            library:Some(json!({"playlists":[{"id":"a"},{"id":"smart","membership_state":"dynamic_members_not_evaluated"}]})),last:None,image_preview:None,recent:None,reopened_task:None,intake:None,plan:None,write_gate:None,source_discovery:None,agent_stop:None,rbimport:None,classify:None,about_info:None,update_status:None,browse:None,protocol:action_protocol::Protocol::new(),active:Arc::new(Mutex::new(None)),cancel:Arc::new(AtomicBool::new(false))};
        assert_eq!(validated(&c,&["a".into()]).unwrap(),vec!["a"]);
        assert!(validated(&c,&["a".into(),"a".into()]).is_err());assert!(validated(&c,&["unknown".into()]).is_err());assert!(validated(&c,&["smart".into()]).is_err());
    }
}
