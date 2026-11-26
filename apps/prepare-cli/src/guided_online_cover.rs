//! Signed, scoped history discovery with optional bound audio timeline evidence.
use super::*;
use huaidj_identity_cover::{Metadata,online_cover,public_source::{origin,transport::{PublicTransport,Route}}};
pub(super) fn metadata(row:&Value)->Metadata {
    // Title/artist/album/version come from the SHA-pinned inventory row,
    // rather than independently supplied audit display strings.
    let raw=&row["history"]["raw_metadata"];
    Metadata{title:row["title"].as_str().map(str::to_owned),artists:row["artist"].as_str().filter(|s|!s.trim().is_empty()).into_iter().map(str::to_owned).collect(),album:row["album"].as_str().map(str::to_owned),version:row["version"]["value"].as_str().map(str::to_owned),duration_ms:raw["seconds"].as_f64().filter(|s|s.is_finite()&&*s>0.&&*s<=86400.).map(|s|(s*1000.).round() as u64),..Default::default()}
}
pub(super) fn search(a:&Args,root:&Path)->Result<Value>{
    let inspect_duration=cover_duration::requested(a)?;
    let run=a.path("--run")?;
    let (ledger,_)=history::load(&run,root)?;
    let rows=history::scoped_rows(&ledger,"objects");
    let selected=rows.iter().filter(|r|r["object_ref"].as_str()==a.opt("--track-id")).collect::<Vec<_>>();
    require(selected.len()==1,"online_cover_one_scoped_object_required")?;
    let row=selected[0];
    require(row["history"]["excluded"]==false,"online_cover_excluded")?;
    require(!ledger["worklist_scope"]["holds"].as_array().is_some_and(|rows|rows.iter().any(|r|r["object_ref"]==row["object_ref"] && r["reason"]=="excluded_identity_or_path_alias")),"online_cover_excluded_path_alias")?;
    let route=Route::parse(a.opt("--route").unwrap_or("direct"))?;
    let dir=unique_dir(root,"online-cover")?;
    let marker=a.opt("--cancel-marker").map(PathBuf::from).unwrap_or_else(||dir.join("cancel.json"));
    huaidj_audio_prepare::validate_owned_output(root,&marker)?;
    let observation=if inspect_duration{cover_duration::cached_observe(row,root,&dir,&marker)?}else{Value::Null};
    let metadata=cover_query_metadata(row,&observation)?;
    let m:Metadata=serde_json::from_value(metadata.clone()).map_err(|e|e.to_string())?;
    note(marker.parent().ok_or("online_cancel_parent")?,"联网查找封面：发送曲库标题、艺人、专辑及核验时长；原文件只读，加密原文不作为查找条件")?;
    let mut request=json!({"schema":"mixtape.online-cover-request.v1","history_session":run,"object_ref":row["object_ref"],"track_id":row["track_id"],"uuid":row["uuid"],"metadata":metadata,"route":route});
    if inspect_duration {
        request["duration_observation"]=observation.clone();request["owned_workdir"]=json!(root);request["session"]=json!(&dir);
        request["automatic_apply"]=json!(false);request["source_write"]=json!(false);request["rb_write"]=json!(false);
        origin::seal_online_queue(root,&dir,&mut request).map_err(|e|format!("{}:{}",e.reason,e.stage))?;
    }
    save(&dir.join("online-request.json"),&request)?;
    let result=online_cover::search(&m,&dir,&root.join("online-cover-cache"),root,&marker,route.clone(),&mut PublicTransport::new(route)).map_err(|f|format!("{}:{}",f.reason,f.stage))?;
    // Authentic cache/result proof is required before a candidate can be used.
    online_cover::verify_result(root,&dir,&result).map_err(|f|format!("{}:{}",f.reason,f.stage))?;
    finish(&dir,json!({"status":result["status"],"online_cover":result,"online_request_sha256":sha(&dir.join("online-request.json"))?,"online_result_sha256":sha(&dir.join("online-result.json"))?,"object_ref":row["object_ref"],"history_session":run,"duration_observation":observation,"query_metadata":metadata,"audio_read_attempts":observation["current_audio_read_attempts"].as_u64().or(observation["audio_read_attempts"].as_u64()).unwrap_or(0),"source_binding_revalidation_attempts":observation["source_binding_revalidation_attempts"].as_u64().unwrap_or(0),"audio_read_attempts_basis":"current_logical_probe_decode_attempts_excludes_separate_source_sha_revalidation","source_write":false,"rb_write":false,"summary_text":format!("联网查找已保存：{} 张待核对图片。已核对标题、艺人、版本、专辑和可用时长；不能确认的结果保留原因。原音乐及曲库未改写。",result["ready_images"].as_u64().unwrap_or(0))}))
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn catalogue_query_uses_pinned_library_metadata_and_keeps_mix_version(){
        let r=json!({"title":"Song (DJ Remix)","artist":"Artist","album":"Album","version":{"observed":true,"value":"DJ Remix"},"history":{"raw_metadata":{"title":"Unrelated","artist":"Other","album":"Other album","seconds":123.456}}});
        let m=metadata(&r);assert_eq!(m.title.as_deref(),Some("Song (DJ Remix)"));assert_eq!(m.artists,vec!["Artist"]);assert_eq!(m.album.as_deref(),Some("Album"));assert_eq!(m.version.as_deref(),Some("DJ Remix"));assert_eq!(m.duration_ms,Some(123456));
    }
}
