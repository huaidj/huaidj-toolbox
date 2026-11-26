// SPDX-License-Identifier: GPL-3.0-or-later
//! Metadata-only adapter for the exact bundled Curator 0.3.4 source cursor.
//! Its frozen source recipe is v4; newer unpublished work is not its contract.
//! Optional features/tags stay empty. CLAP scores remain in the original report.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_identity_cover::{Metadata,online_cover,public_source::transport::{PublicTransport,Route}};
use std::{collections::{BTreeMap,BTreeSet},io::Write};
const RECIPE:&str="release-identity-v4-recording-scope";
const PAGES:u64=6;
struct CancelMonitor {done:Arc<AtomicBool>,thread:Option<std::thread::JoinHandle<()>>}
impl CancelMonitor {
    fn start(cancel:Arc<AtomicBool>,marker:PathBuf)->Self{let done=Arc::new(AtomicBool::new(false));let finished=done.clone();let thread=std::thread::spawn(move||{while !finished.load(Ordering::SeqCst){if cancel.load(Ordering::SeqCst){if let Ok(mut f)=fs::OpenOptions::new().write(true).create_new(true).open(&marker){let _=f.write_all(b"cancel");}break;}std::thread::sleep(std::time::Duration::from_millis(100));}});Self{done,thread:Some(thread)}}
}
impl Drop for CancelMonitor {fn drop(&mut self){self.done.store(true,Ordering::SeqCst);if let Some(thread)=self.thread.take(){let _=thread.join();}}}
fn save(p:&Path,v:&Value)->Result<()> {let mut f=fs::OpenOptions::new().write(true).create_new(true).open(p).map_err(|e|e.to_string())?;f.write_all(&serde_json::to_vec_pretty(v).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;f.sync_all().map_err(|e|e.to_string())}
fn read(c:&Controller,f:&Value)->Result<Value>{
    let p=Path::new(f["path"].as_str().ok_or("来源依据位置缺失")?);huaidj_audio_prepare::validate_owned_output(&c.state,p)?;
    let pin=ReadOnlyFile::open(p)?;if pin.fact()!=*f{return Err("来源依据已变化，原记录保留。".into());}
    let value=serde_json::from_slice(&pin.organization_document_bytes()?).map_err(|_|"来源依据无法读取")?;pin.check()?;Ok(value)
}
fn metadata(row:&Value)->Metadata {Metadata{title:row["title"].as_str().map(str::to_owned),artists:row["artist"].as_str().filter(|s|!s.trim().is_empty()).into_iter().map(str::to_owned).collect(),album:row["album"].as_str().filter(|s|!s.trim().is_empty()).map(str::to_owned),duration_ms:row["duration_seconds"].as_f64().filter(|s|s.is_finite()&&*s>0.&&*s<=86400.).map(|s|(s*1000.).round()as u64),..Default::default()}}
fn source_key(row:&Value)->Result<String>{curation::canonical(&json!({"recipe":RECIPE,"audio":row["audio"]["sha256"],"title":row["title"].as_str().unwrap_or(""),"artist":row["artist"].as_str().unwrap_or(""),"duration":row["duration_seconds"],"requests":[],"bandcamp_search":true}))}
fn snapshot_binding(s:&Value)->Result<Value>{if let Some(v)=s.get("snapshot_binding"){Ok(v.clone())}else if let Some(clock)=s.get("selection_time_local"){Ok(json!(curation::canonical(&json!({"database_sha256":s["database_sha256"],"selection_time_local":clock}))?))}else{Ok(s["database_sha256"].clone())}}
fn seed(r:&Value,snapshot:&Value,ffmpeg:&Path,cache:&Path)->Result<(Value,Value,Value)> {
    if r["remaining_count"].as_u64()!=Some(0){return Err("本次风格分析尚未结束；已保存部分结果保留，来源核实稍后继续。".into());}
    let ids=r["selected_ids"].as_array().ok_or("来源核实范围缺失")?;
    let items=r["items"].as_array().ok_or("分类结果缺失")?;
    if items.iter().map(|r|r["id"].clone()).collect::<Vec<_>>()!=*ids{return Err("来源请求不能隐藏、重排或添加原歌单曲目".into());}
    let selection=json!({"all":false,"track_ids":ids,"playlist_ids":[],"playlist_names":[],"folder_ids":[]});
    let tool=ReadOnlyFile::open(ffmpeg)?.fact()["sha256"].clone();
    let rows:BTreeMap<_,_>=snapshot["tables"]["djmdContent"].as_array().ok_or("来源快照曲目缺失")?.iter().map(|r|(r["ID"].as_str().unwrap_or(""),r)).collect();
    let mut basis=vec![];let mut evidence=vec![];let mut held=vec![];
    for item in r["items"].as_array().ok_or("分类结果缺失")? {
        let id=item["id"].as_str().ok_or("来源曲目身份缺失")?;
        let row=rows.get(id).ok_or("来源快照缺少本次曲目")?;
        if !ids.contains(&item["id"]) || row["UUID"]!=item["uuid"] || row["FolderPath"]!=item["path"] || row["rb_local_deleted"].as_i64().unwrap_or(0)!=0 {return Err("来源核实的曲目身份或歌单已变化。".into());}
        if item["state"]!="suggested"{held.push(json!({"id":item["id"],"uuid":item["uuid"],"reason":"audio_not_ready_for_source_binding"}));continue;}
        let duration=row["Length"].as_f64().filter(|s|s.is_finite()&&*s>0.&&*s<=86400.);
        let basis_row=json!({"id":item["id"],"uuid":item["uuid"],"path":item["path"],"audio":item["audio"],"title":item["title"],"artist":item["artist"],"album":item["album"],"duration_seconds":duration,"duration_basis":"rekordbox_metadata_not_new_audio_measurement"});
        let model=json!({"duration_seconds":duration,"bridge":"B1_metadata_only_no_model_scores","style_analysis":r["analysis"]});
        evidence.push(json!({"id":item["id"],"uuid":item["uuid"],"audio_sha256":item["audio"]["sha256"],"features":null,"model_tags":[],"release_tags":[],"styles":[],"release_verified":false,"state":"release_pending_budget","provenance":{"tool_sha256":tool,"asset_sha256":null,"model":model,"source_pending":true,"source_cache_key":source_key(&basis_row)?}}));basis.push(basis_row);
    }
    let pending:Vec<_>=basis.iter().map(|r|r["id"].clone()).collect();
    let q=json!({"snapshot":snapshot,"selection":selection,"reference_all":false,"ffmpeg":ffmpeg,"assets":null,"cache":cache,"release_matches":{},"search_bandcamp":true,"network_max_pages":PAGES});
    let previous=json!({"schema":"mixtape.curation-analysis.v1","status":"partial","snapshot_sha256":snapshot_binding(snapshot)?,"selection":selection,"reference_all":false,"source_options_sha256":curation::canonical(&json!({"search_bandcamp":true,"release_matches":{}}))?,"source_pending_ids":pending,"audio_complete":true,"evidence":evidence,"held":held,"cache_hits":0,"network_pages":0,"private_audio_upload":false,"production_accepted":false,"bridge":"Metadata-only source cursor; optional audio features and model tags are not fabricated"});
    Ok((q,previous,json!(basis)))
}
fn validate_result(q:&Value,basis:&Value,v:&Value)->Result<()> {
    if v["schema"]!="mixtape.curation-analysis.v1" || v["selection"]!=q["selection"] || v["snapshot_sha256"]!=snapshot_binding(&q["snapshot"])? || v["reference_all"]!=false || v["source_options_sha256"]!=curation::canonical(&json!({"search_bandcamp":true,"release_matches":{}}))? || v["private_audio_upload"]!=false {return Err("来源续查范围或保护状态不一致".into());}
    if v["audio_redecoded"]==true || v["model_reinferred"]==true || v["model_session_loaded"]==true{return Err("来源续查不应重新解码或运行模型".into());}
    let expected=basis.as_array().ok_or("来源绑定缺失")?;let evidence=v["evidence"].as_array().ok_or("来源结果缺失")?;
    if expected.len()!=evidence.len(){return Err("来源结果不能隐藏或添加曲目".into());}
    let tool=ReadOnlyFile::open(Path::new(q["ffmpeg"].as_str().ok_or("来源工具缺失")?))?.fact()["sha256"].clone();
    for (row,e) in expected.iter().zip(evidence) {
        if e["id"]!=row["id"] || e["uuid"]!=row["uuid"] || e["audio_sha256"]!=row["audio"]["sha256"] || e["features"]!=Value::Null || e["model_tags"]!=json!([]) || e["provenance"]["asset_sha256"]!=Value::Null || e["provenance"]["tool_sha256"]!=tool || e["provenance"]["model"]["duration_seconds"]!=row["duration_seconds"] || e["provenance"]["source_cache_key"]!=source_key(row)? {return Err("来源结果的音频、模型或请求绑定已变化".into());}
    }
    let pending=v["source_pending_ids"].as_array().ok_or("来源续查位置缺失")?;let unique:BTreeSet<_>=pending.iter().filter_map(Value::as_str).collect();
    let exact_pending:Vec<_>=evidence.iter().filter(|e|e["provenance"]["source_pending"]==true).map(|e|e["id"].clone()).collect();
    if unique.len()!=pending.len() || pending.iter().any(|id|!expected.iter().any(|r|r["id"]==*id)) || *pending!=exact_pending {return Err("来源续查曲目范围无效".into());}Ok(())
}
fn matched(e:&Value)->bool {e["provenance"]["releases"].as_array().into_iter().flatten().any(|r|r["identity_verified"]==true && r["verified"]==true && r["state"]=="automatic_exact_recording_metadata")}
pub(super) fn verify_saved(c:&Controller,r:&Value)->Result<()> {
    if !r["source_resolution"].is_object(){return Ok(());}
    let info=&r["source_resolution"];let q=read(c,&info["request"])?;let combined=read(c,&info["result"])?;
    if combined["schema"]!="mixtape.dj-source-resolution.v1" || combined["analysis"]!=r["analysis"] || combined["database"]!=r["database"] || combined["selected_ids"]!=r["selected_ids"] || combined["metadata_rows"]!=info["metadata_rows"] || combined["native_analysis"]!=read(c,&info["native_analysis"])? {return Err("来源核实与原分类记录不一致".into());}
    if q["selection"]["track_ids"]!=r["selected_ids"] || q["snapshot"]["database_sha256"]!=r["database"]["sha256"] || info["metadata_matched_count"]!=combined["metadata_matched_count"] || info["remaining_count"]!=combined["remaining_count"] || info["network_pages"]!=combined["native_analysis"]["network_pages"] || info["source_cache_hits"]!=combined["native_analysis"]["source_cache_hits"] || info["audio_redecoded"]!=false || info["model_reinferred"]!=false || info["source_authenticity"]!="unknown" || combined["source_write"]!=false || combined["rb_write"]!=false {return Err("来源展示与受保护的请求、结果不一致".into());}
    validate_result(&q,&combined["metadata_rows"],&combined["native_analysis"])?;
    if combined["native_analysis"]["evidence"].as_array().unwrap().iter().any(|e|e["provenance"]["model"]["style_analysis"]!=r["analysis"]){return Err("来源续查与原模型记录的关联已变化".into());}
    for item in combined["metadata_rows"].as_array().unwrap(){let original=r["items"].as_array().ok_or("原分类曲目缺失")?.iter().find(|v|v["id"]==item["id"]).ok_or("来源范围超过原分类")?;for k in ["id","uuid","path","audio","title","artist","album"]{if original[k]!=item[k]{return Err("来源元数据与原曲目不一致".into());}}}
    let mut domestic_ids=BTreeSet::new();let mut presented=vec![];
    for entry in combined["domestic"].as_array().ok_or("目录查询结果缺失")? {
        let id=entry["id"].as_str().ok_or("目录曲目身份缺失")?;
        if !domestic_ids.insert(id)||!combined["metadata_rows"].as_array().unwrap().iter().any(|row|row["id"]==id&&*row==entry["metadata"]){return Err("国内目录结果与原曲目绑定不一致".into());}
        let pin=&entry["file"];let value=read(c,pin)?;let out=Path::new(pin["path"].as_str().unwrap()).parent().ok_or("目录记录位置缺失")?;
        online_cover::verify_metadata(&c.state,out,&value).map_err(|f|format!("目录核验失败：{}:{}",f.reason,f.stage))?;
        if value["raw_metadata"]!=serde_json::to_value(metadata(&entry["metadata"])).map_err(|e|e.to_string())? || value["audio_read_attempts"]!=0 || value["image_downloads"]!=0 || value["automatic_apply"]!=false || value["verified_identifier"]!=false{return Err("目录结果的身份或只读状态无效".into());}
        presented.push(json!({"id":entry["id"],"status":value["status"],"providers":value["providers"],"candidates":value["candidates"]}));
    }
    if info["domestic"]!=json!(presented){return Err("国内目录展示与签名证据不一致".into());}Ok(())
}
pub(super) fn continue_sources(c:&Controller,sha:&str,emit:&dyn Fn(Value))->Result<Value> {
    let r=c.last.as_ref().ok_or("请先分析所选音乐的风格")?;style::verify_basis(c,r)?;
    if r["analysis"]["sha256"]!=sha || !r["organization_stage"].is_null(){return Err("请在保存风格选择前核实本次来源；已有选择和曲库保留。".into());}
    let library=c.library.as_ref().ok_or("请先读取 rekordbox 曲库")?;
    if library["database"]!=r["database"]["path"] || library["database_sha256"]!=r["database"]["sha256"] || library["worklist_scope"]["eligible_ids"]!=r["selected_ids"] || library["worklist_scope"]["playlist_id"]!=r["adapter_playlist_id"] {return Err("资料库或歌单范围已变化，请重新读取后核实来源。".into());}
    let db=ReadOnlyFile::open(Path::new(r["database"]["path"].as_str().ok_or("来源资料库缺失")?))?;if db.fact()!=r["database"]{return Err("资料库已有后续变化，来源记录保留。".into());}
    let root=c.job(&c.state.join("处理记录"))?;let marker=root.join("cancel.json");
    let cache=c.state.join("来源缓存");huaidj_audio_prepare::validate_owned_output(&c.state,&cache)?;
    let ffmpeg=c.backend.parent().ok_or("来源工具位置缺失")?.join("tools/scan/ffmpeg.exe");
    let (q,mut previous,basis,mut domestic)=if r["source_resolution"].is_object(){let info=&r["source_resolution"];let combined=read(c,&info["result"])?;(read(c,&info["request"])?,combined["native_analysis"].clone(),combined["metadata_rows"].clone(),combined["domestic"].as_array().ok_or("目录查询缺失")?.clone())}else{
        let snapshot_file=root.join("source-snapshot.json");let snapshot=curation::source_snapshot(c,Path::new(r["database"]["path"].as_str().unwrap()),&snapshot_file,emit)?;
        if snapshot["database_sha256"]!=r["database"]["sha256"]{return Err("来源快照与原分类不一致".into());}
        let (q,seed,basis)=seed(r,&snapshot,&ffmpeg,&cache)?;(q,seed,basis,vec![])
    };
    for row in basis.as_array().unwrap(){let pin=ReadOnlyFile::open(Path::new(row["path"].as_str().ok_or("来源音频位置缺失")?))?;if pin.fact()!=row["audio"]{return Err("音乐内容或位置已变化，请重新分析后核实来源。".into());}pin.check()?;}
    // Failed metadata can be revisited later; the native immutable TTL cache
    // prevents same-request retries while its successful/error generation lives.
    let pending:Vec<_>=previous["evidence"].as_array().ok_or("来源候选缺失")?.iter().filter(|e|!matched(e)).map(|e|e["id"].clone()).collect();
    previous["source_pending_ids"]=json!(pending);
    for e in previous["evidence"].as_array_mut().unwrap(){e["provenance"]["source_pending"]=json!(pending.contains(&e["id"]));}
    let request_file=root.join("source-request.json");let seed_file=root.join("source-seed.json");save(&request_file,&q)?;save(&seed_file,&previous)?;
    emit(json!({"phase":"sources","message":"正在核实发行页及国内目录；仅查询元数据，模型结果和原曲库保留。"}));
    let native_file=root.join("source-analysis.json");let native=if pending.is_empty(){previous["network_pages"]=json!(0);previous["source_cache_hits"]=json!(0);save(&native_file,&previous)?;previous}else{curation::source_continue(c,&request_file,&seed_file,&native_file,&marker,emit)?};
    validate_result(&q,&basis,&native)?;
    let _cancel_monitor=CancelMonitor::start(c.cancel.clone(),marker.clone());
    let mut attempted=0;
    for row in basis.as_array().unwrap(){
        if c.cancel.load(Ordering::SeqCst)||attempted==2{break;}
        let e=native["evidence"].as_array().unwrap().iter().find(|e|e["id"]==row["id"]).unwrap();
        if matched(e) || domestic.iter().any(|d|d["id"]==row["id"]){continue;}
        attempted+=1;let m=metadata(row);let dir=c.job(&root)?;let result=online_cover::search_metadata(&m,&dir,&c.state.join("来源目录缓存"),&c.state,&marker,Route::Direct,&mut PublicTransport::new(Route::Direct));
        match result {Ok(value)=>{online_cover::verify_metadata(&c.state,&dir,&value).map_err(|f|format!("目录核验失败：{}:{}",f.reason,f.stage))?;domestic.push(json!({"id":row["id"],"metadata":row,"file":ReadOnlyFile::open(&dir.join("metadata-result.json"))?.fact()}));},Err(f)=>{if matches!(f.reason.as_str(),"cacheTamper"|"originUnproven"){return Err(format!("目录核验失败：{}:{}",f.reason,f.stage));}online_cover::save_metadata_failure(&c.state,&dir,&m,f).map_err(|f|f.reason)?;domestic.push(json!({"id":row["id"],"metadata":row,"file":ReadOnlyFile::open(&dir.join("metadata-result.json"))?.fact()}));}}
    }
    db.check()?;
    for row in basis.as_array().unwrap(){let pin=ReadOnlyFile::open(Path::new(row["path"].as_str().unwrap()))?;if pin.fact()!=row["audio"]{return Err("音乐在来源核实期间已有变化；保存证据保留，请重新分析。".into());}pin.check()?;}
    let verified=native["evidence"].as_array().unwrap().iter().filter(|e|matched(e)).count();
    let left=basis.as_array().unwrap().iter().filter(|row|!native["evidence"].as_array().unwrap().iter().any(|e|e["id"]==row["id"]&&matched(e))&&!domestic.iter().any(|d|d["id"]==row["id"])).count()+native["source_pending_ids"].as_array().map_or(0,Vec::len);
    let mut presented=vec![];
    for entry in &domestic{let v=read(c,&entry["file"])?;presented.push(json!({"id":entry["id"],"status":v["status"],"providers":v["providers"],"candidates":v["candidates"]}));}
    let combined=json!({"schema":"mixtape.dj-source-resolution.v1","analysis":r["analysis"],"database":r["database"],"selected_ids":r["selected_ids"],"metadata_rows":basis,"native_analysis":native,"domestic":domestic,"metadata_matched_count":verified,"remaining_count":left,"source_authenticity":"unknown","audio_redecoded":false,"model_reinferred":false,"source_write":false,"rb_write":false});
    let combined_file=root.join("source-result.json");save(&combined_file,&combined)?;
    let mut result=r.clone();result["session"]=json!(root);result["source_resolution"]=json!({"request":ReadOnlyFile::open(&request_file)?.fact(),"native_analysis":ReadOnlyFile::open(&native_file)?.fact(),"result":ReadOnlyFile::open(&combined_file)?.fact(),"metadata_rows":basis,"metadata_matched_count":verified,"remaining_count":left,"network_pages":native["network_pages"],"source_cache_hits":native["source_cache_hits"],"domestic":presented,"audio_redecoded":false,"model_reinferred":false,"source_authenticity":"unknown"});
    for p in [&request_file,&seed_file,&native_file,&combined_file]{result["curation_files"].as_array_mut().unwrap().push(ReadOnlyFile::open(p)?.fact());}
    for entry in combined["domestic"].as_array().unwrap(){let f=&entry["file"];if !result["curation_files"].as_array().unwrap().contains(f){result["curation_files"].as_array_mut().unwrap().push(f.clone());}}
    for row in result["items"].as_array_mut().unwrap(){let matched=native["evidence"].as_array().unwrap().iter().any(|e|e["id"]==row["id"]&&matched(e));row["source_metadata_state"]=json!(if matched{"recording_metadata_matched"}else if domestic.iter().any(|d|d["id"]==row["id"]){"catalogue_review_or_unavailable"}else{"pending"});}
    result["summary_text"]=json!(format!("{} 首发行页元数据一致，{} 项仍待续查。国内目录候选另行核对；音源真实性保持未知，原曲库未修改。",verified,left));
    style::verify_basis(c,&result)?;save(&root.join("user-report.json"),&result)?;Ok(result)
}

#[cfg(test)] mod tests {
    use super::*;
    #[test] fn frozen_source_recipe_and_full_mix_duration_are_bound_without_model_scores(){let a=json!({"title":"Song (A Remix)","artist":"A & B","audio":{"sha256":"fixed"},"duration_seconds":200.0});let key=source_key(&a).unwrap();for field in ["title","artist","duration_seconds","audio"]{let mut b=a.clone();b[field]=json!("changed");assert_ne!(key,source_key(&b).unwrap());}let m=metadata(&a);assert_eq!(m.title.as_deref(),Some("Song (A Remix)"));assert_eq!(m.artists,vec!["A & B"]);assert_eq!(m.duration_ms,Some(200000));}
    #[test] fn search_candidates_and_album_tags_do_not_certify_recording_metadata(){for value in [json!({"verified":true,"state":"candidate"}),json!({"verified":false,"identity_verified":true,"state":"automatic_exact_recording_metadata"}),json!({"verified":true,"identity_verified":true,"state":"identity_review_required"})]{assert!(!matched(&json!({"provenance":{"releases":[value]}})));}assert!(matched(&json!({"provenance":{"releases":[{"verified":true,"identity_verified":true,"state":"automatic_exact_recording_metadata"}]}})));}
    #[test] fn snapshot_clock_participates_in_continuation_identity(){let a=json!({"database_sha256":"same","selection_time_local":"one"});let mut b=a.clone();b["selection_time_local"]=json!("two");assert_ne!(snapshot_binding(&a).unwrap(),snapshot_binding(&b).unwrap());assert_eq!(snapshot_binding(&json!({"database_sha256":"same"})).unwrap(),json!("same"));}
    #[test] fn source_only_seed_preserves_analysis_and_rejects_identity_scope_and_hidden_results(){
        let temp=std::env::temp_dir().join(format!("source-seed-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));fs::create_dir_all(&temp).unwrap();let tool=temp.join("ffmpeg-fixture.bin");fs::write(&tool,b"controlled resource only").unwrap();
        let mut r=style::review_fixture();r["selected_ids"]=json!(["1"]);r["remaining_count"]=json!(0);r["items"][0]["title"]=Value::Null;r["items"][0]["artist"]=Value::Null;
        let s=json!({"database_sha256":"same","tables":{"djmdContent":[{"ID":"1","UUID":"u1","FolderPath":"F:\\generated.wav","Length":200.0}]}});
        let (q,v,basis)=seed(&r,&s,&tool,&temp.join("cache")).unwrap();assert_eq!(v["evidence"][0]["features"],Value::Null);assert_eq!(v["evidence"][0]["model_tags"],json!([]));assert_eq!(v["evidence"][0]["provenance"]["model"]["style_analysis"],r["analysis"]);assert_eq!(basis[0]["title"],Value::Null);
        assert!(validate_result(&q,&basis,&v).is_ok());
        for field in ["id","uuid","audio_sha256","features","model_tags"]{let mut bad=v.clone();bad["evidence"][0][field]=json!("changed");assert!(validate_result(&q,&basis,&bad).is_err(),"{field}");}
        for field in ["selection","snapshot_sha256","source_pending_ids"]{let mut bad=v.clone();bad[field]=json!([]);assert!(validate_result(&q,&basis,&bad).is_err(),"{field}");}
        let mut hidden=v.clone();hidden["evidence"]=json!([]);assert!(validate_result(&q,&basis,&hidden).is_err());
        let mut changed=s.clone();changed["tables"]["djmdContent"][0]["UUID"]=json!("other");assert!(seed(&r,&changed,&tool,&temp).is_err());r["remaining_count"]=json!(1);assert!(seed(&r,&s,&tool,&temp).is_err());
    }
    #[test] fn cancelled_catalogue_monitor_stops_and_retains_owned_marker(){let path=std::env::temp_dir().join(format!("source-cancel-{}-{}.json",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));let cancel=Arc::new(AtomicBool::new(true));let guard=CancelMonitor::start(cancel,path.clone());for _ in 0..100{if path.is_file(){break;}std::thread::sleep(std::time::Duration::from_millis(1));}drop(guard);assert!(path.is_file());assert_eq!(fs::read(path).unwrap(),b"cancel");}
}
