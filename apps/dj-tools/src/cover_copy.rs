//! A displayed, SHA-bound local image can prepare one reviewed audio copy.
//! Reuse the tag workflow; never authorize a rekordbox database writer.
use super::*;

fn require(ok: bool, message: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().ok_or_else(|| format!("封面处理资料缺失：{key}"))
}
fn one<'a>(v: &'a Value, key: &str, predicate: impl Fn(&Value) -> bool) -> Result<&'a Value> {
    let rows = v[key].as_array().ok_or("封面处理清单尚未完成")?;
    let found = rows.iter().filter(|r| predicate(r)).collect::<Vec<_>>();
    require(found.len() == 1, "曲目身份不唯一，请重新查找封面")?;
    Ok(found[0])
}

pub(super) fn retain_scope(next: &mut Value, report: &Value) {
    // Carry the reviewed read-only snapshot, never its writer permissions.
    for key in ["adapter_playlist_id", "adapter_playlist_ids", "worklist_scope", "adapter_database_sha256", "inventory", "rekordbox_origin_session"] {
        if let Some(value) = report.get(key) { next[key] = value.clone(); }
    }
}

pub(super) fn prepare(c: &Controller, image: &Value, emit: &dyn Fn(Value)) -> Result<Value> {
    prepare_with_actor(c,image,false,emit)
}
pub(super) fn prepare_auto(c:&Controller,image:&Value,emit:&dyn Fn(Value))->Result<Value> {
    let report=c.last.as_ref().ok_or("请先扫描封面")?;
    let chosen=cover_auto::selection(report,text(image,"object_ref")?)?;
    require(chosen["candidate"]==image["candidate"] && chosen["image_sha256"]==image["sha256"],"智能选择依据已变化，请重新扫描")?;
    prepare_with_actor(c,image,true,emit)
}
fn prepare_with_actor(c:&Controller,image:&Value,automatic:bool,emit:&dyn Fn(Value))->Result<Value> {
    require(matches!(c.tool,Tool::Prepare),"封面补全请使用音频准备工具")?;
    let report = c.last.as_ref().ok_or("请先查找本地封面")?;
    require(report["adapter_task"] == "cover", "当前任务已经变化，请重新查看图片")?;
    let object_ref = text(image,"object_ref")?;
    let row = one(report,"objects",|r| r["object_ref"] == object_ref)?;
    require(row["history"]["excluded"] == false,"这首音乐已排除，保留原件")?;
    require(!report["worklist_scope"]["holds"].as_array().is_some_and(|rows| rows.iter().any(|r|r["object_ref"]==object_ref && r["reason"]=="excluded_identity_or_path_alias")),"这首音乐的路径别名已排除，保留原件")?;
    let entry = one(&report["local_index"],"entries",|r|r["object_ref"]==object_ref)?;
    let candidate = entry["candidates"].as_array().and_then(|a|a.get(image["candidate"].as_u64()? as usize)).ok_or("封面候选已变化")?;
    require(candidate["state"] == "review_required" && candidate["image"]["sha256"] == image["sha256"],"确认图片与当前线索不一致")?;
    let online=candidate.get("online_source").is_some();
    let database=candidate.get("database_source").is_some();
    let current_file=candidate.get("file_source").is_some();
    require([online,database,current_file].iter().filter(|&&v|v).count()<=1,"图片来源不唯一，请重新查找")?;
    if database {database_covers::verify(c,row,candidate)?;}
    if current_file {cover_auto::verify_retained(c,row,candidate)?;}
    if online {
        let origin=&candidate["online_source"];
        require(origin["object_ref"]==object_ref,"联网图片的曲目关联已变化")?;
        let dir=Path::new(text(origin,"session")?);
        let root=Path::new(text(origin,"root")?);
        huaidj_audio_prepare::validate_owned_output(&c.state,dir)?;
        let result=huaidj_identity_cover::online_cover::verify_saved(root,dir,text(origin,"result_sha256")?).map_err(|e|format!("{}:{}",e.reason,e.stage))?;
        let request=huaidj_audio_prepare::ReadOnlyFile::open(&dir.join("online-request.json"))?;
        require(request.fact()["sha256"]==origin["request_sha256"],"联网查找记录已变化")?;
        let request_json:Value=serde_json::from_slice(&request.raw_limit(128*1024)?).map_err(|_|"联网查找记录无法读取")?;
        if request_json["duration_observation"].is_object() {
            huaidj_identity_cover::public_source::origin::verify_online_queue(root,dir,&request_json).map_err(|e|format!("{}:{}",e.reason,e.stage))?;
            require(request_json["duration_observation"]==origin["duration_observation"],"音频时长证明与查找记录不一致")?;
        } else {
            require(!origin["duration_observation"].is_object(),"音频时长证明缺少已签名查找记录")?;
        }
        let query=huaidj_prepare_cli::guided::cover_query_metadata(row,&request_json["duration_observation"])?;
        require(query==request_json["metadata"],"联网查找元数据或时长证明已变化")?;
        require(request_json["object_ref"]==object_ref && request_json["track_id"]==row["track_id"] && request_json["uuid"]==row["uuid"] && request_json["metadata"]==result["raw_metadata"],"联网查找与当前曲目不一致")?;
        require(result["candidates"].as_array().is_some_and(|a|a.iter().any(|v|v==&candidate["candidate"] && v["state"]=="review_required")),"联网候选不在已核验的结果中")?;
        request.check()?;
    } else if !database && !current_file {
        require(candidate["candidate"]["source_audio_sha256"].is_string() && candidate["candidate"]["source_audio_sha256"]==row["history"]["audio_snapshot_sha256"],"图片和音乐的历史关联待核对")?;
    }
    let art_path = Path::new(text(&candidate["image"],"path")?);
    huaidj_audio_prepare::validate_owned_output(&c.state,art_path)?;
    let art = huaidj_audio_prepare::ReadOnlyFile::open(art_path)?;
    require(art.fact()["sha256"]==image["sha256"],"图片内容已变化，请重新查看")?;
    require(huaidj_identity_cover::validate_image(&art.raw_limit(8*1024*1024)?).is_some(),"图片未通过格式检查")?;
    let audio_path=Path::new(text(row,"path")?);
    if online && std::fs::symlink_metadata(audio_path).err().is_some_and(|e|e.kind()==std::io::ErrorKind::NotFound) {
        if automatic {return Err("音乐文件不在，已保存候选封面；找回音乐后再创建副本".into());}
        if c.cancel.load(Ordering::SeqCst){return Err("已停止，尚未保存封面确认".into());}
        let root=c.job(&c.state.join("处理记录"))?;
        let association=json!({"schema":"mixtape.online-cover-manual-association.v1","object_ref":object_ref,"track_id":row["track_id"],"uuid":row["uuid"],"path":row["path"],"raw_metadata":row["history"]["raw_metadata"],"image":art.fact(),"online_source":candidate["online_source"],"candidate":candidate["candidate"],"manual_review_only":true,"verified_identifier":false,"source_write":false,"rb_write":false});
        huaidj_identity_cover::public_source::acquisition::save(&root.join("confirmed-artwork.json"),&association).map_err(|e|format!("{}:{}",e.reason,e.stage))?;
        art.check()?;
        let mut saved=report.clone();saved["cover_preparation"]=json!("artwork_saved");saved["confirmed_artwork"]=json!({"path":root.join("confirmed-artwork.json"),"sha256":huaidj_identity_cover::public_source::acquisition::hash(&std::fs::read(root.join("confirmed-artwork.json")).map_err(|e|e.to_string())?)});saved["summary_text"]=json!("已保存你确认的封面。音乐文件目前不在，封面可保留，待找回音乐后创建带封面的副本。");return Ok(saved);
    }
    let audio = huaidj_audio_prepare::ReadOnlyFile::open(audio_path)?;
    if online && candidate["online_source"]["duration_observation"]["state"]=="available" {
        require(audio.fact()["sha256"]==candidate["online_source"]["duration_observation"]["source"]["sha256"],"音乐在时长检查后已变化，请重新扫描")?;
    }
    if automatic {require(cover_auto::inspected(report,object_ref)?["source_sha256"]==audio.fact()["sha256"],"音乐在封面扫描后已变化，请重新扫描")?;}
    if (!online && !database && !current_file) || row["history"]["audio_snapshot_sha256"].is_string(){require(audio.fact()["sha256"]==row["history"]["audio_snapshot_sha256"],"音乐内容与封面关联记录不一致，请重新核对")?;}
    if c.cancel.load(Ordering::SeqCst) { return Err("已停止，尚未准备音乐副本".into()); }
    let root = c.job(&c.output)?;
    emit(json!({"phase":"cover_review","message":"正在核对所选音乐和图片，准备新副本预览"}));
    let audit = c.call("tag-audit",&root,&["--inventory".into(),text(report,"inventory")?.into(),"--track-id".into(),object_ref.into()],emit)?;
    let source = one(&audit,"objects",|r| r["library_identity"]["object_ref"]==object_ref)?;
    require(source["source_sha256"]==audio.fact()["sha256"] && source["library_identity"]["track_id"]==row["track_id"] && source["library_identity"]["uuid"]==row["uuid"],"实际音频与所选曲目不一致")?;
    let key = text(source,"key")?.to_owned();
    let review=if automatic{"用户点击自动补全；按已核验本地关联或多项元数据一致规则选择，仅创建新副本，未冒称人工逐图确认或录音认证"}else{"用户查看并确认图片，仅用于这首音乐的新副本；发行身份尚未验证"};
    let reviewed = c.call("tag-review",&root,&["--run".into(),text(&audit,"session")?.into(),"--session-sha".into(),text(&audit,"session_sha256")?.into(),"--track-id".into(),key.clone(),"--decision".into(),"repair".into(),"--artwork".into(),art_path.to_string_lossy().into_owned(),"--role".into(),"source_image".into(),"--review".into(),review.into()],emit)?;
    art.check()?; audio.check()?;
    if c.cancel.load(Ordering::SeqCst) { return Err("已停止，复核记录保留，尚未生成音乐副本".into()); }
    let mut preview = c.call("tag-preview",&root,&["--run".into(),text(&reviewed,"session")?.into(),"--session-sha".into(),text(&reviewed,"session_sha256")?.into(),"--track-id".into(),key,"--preset".into(),"Original".into()],emit)?;
    art.check()?; audio.check()?;
    preview["adapter_task"] = json!("cover");
    retain_scope(&mut preview, report);
    preview["cover_preparation"] = json!("preview");
    preview["selected_cover"] = json!({"object_ref":object_ref,"track_id":row["track_id"],"uuid":row["uuid"],"title":row["title"],"artist":row["artist"],"audio":audio.fact(),"image":art.fact(),"candidate":candidate["candidate"],"online_source":candidate["online_source"],"request_id":image["request_id"],"manual_review_only":true,"verified_identifier":false,"front_role_verified":false,"original_library_write":false});
    if automatic {preview["selected_cover"]["manual_review_only"]=json!(false);preview["selected_cover"]["selection_actor"]=json!("user_requested_smart_completion");preview["selected_cover"]["selection_policy"]=json!(cover_auto::POLICY);}
    if database {preview["selected_cover"]["database_source"]=candidate["database_source"].clone();preview["selected_cover"]["database_target"]=row.clone();}
    if current_file {preview["selected_cover"]["file_source"]=candidate["file_source"].clone();preview["selected_cover"]["file_candidate"]=candidate.clone();preview["selected_cover"]["file_target"]=row.clone();}
    preview["summary_text"] = json!("已准备 1 首带封面的新副本预览，保留原编码。确认后创建副本；原文件和曲库不会修改。");
    Ok(preview)
}

pub(super) fn apply(c: &Controller, expected: &str, emit: &dyn Fn(Value)) -> Result<Value> {
    require(matches!(c.tool,Tool::Prepare),"封面补全请使用音频准备工具")?;
    let report = c.last.as_ref().ok_or("请先准备带封面副本预览")?;
    require(report["adapter_task"]=="cover" && report["cover_preparation"]=="preview" && report["preview_sha256"]==expected,"预览已变化或已经处理，请重新查看记录")?;
    let dir = Path::new(text(report,"preview")?);
    let root = dir.parent().ok_or("副本任务目录缺失")?;
    huaidj_audio_prepare::validate_owned_output(&c.output,dir)?;
    let art = huaidj_audio_prepare::ReadOnlyFile::open(Path::new(text(&report["selected_cover"]["image"],"path")?))?;
    let audio = huaidj_audio_prepare::ReadOnlyFile::open(Path::new(text(&report["selected_cover"]["audio"],"path")?))?;
    require(art.fact()["sha256"]==report["selected_cover"]["image"]["sha256"] && audio.fact()["sha256"]==report["selected_cover"]["audio"]["sha256"],"图片或音乐在预览后已变化，尚未生成副本")?;
    if report["selected_cover"]["database_source"].is_object(){database_covers::verify(c,&report["selected_cover"]["database_target"],&report["selected_cover"])?;}
    if report["selected_cover"]["file_source"].is_object(){cover_auto::verify_retained(c,&report["selected_cover"]["file_target"],&report["selected_cover"]["file_candidate"])?;}
    if c.cancel.load(Ordering::SeqCst) {
        let mut held=report.clone();held["cover_preparation"]=json!("cancelled_before_apply");held["status"]=json!("cancelled_before_apply");held["summary_text"]=json!("已停止，预览保留，尚未生成音乐副本。");return Ok(held);
    }
    emit(json!({"phase":"cover_apply","message":"正在写入带封面的新副本，并核对音频和最终音质"}));
    let mut result=c.call("apply",root,&["--preview".into(),dir.to_string_lossy().into_owned(),"--preview-sha".into(),expected.into()],emit)?;
    result["adapter_task"]=json!("cover");retain_scope(&mut result,report);result["selected_cover"]=report["selected_cover"].clone();result["cover_preparation"]=json!("finished");
    export_outputs(&mut result,root,&c.cancel)?;
    art.check()?;audio.check()?;
    Ok(result)
}
