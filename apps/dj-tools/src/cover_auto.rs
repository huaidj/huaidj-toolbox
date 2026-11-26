//! User-started smart completion creates verified new copies, never DB writes.
//! Confidence in artwork association is distinct from recording authenticity.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use std::collections::{BTreeMap,BTreeSet};
pub(super) const POLICY:&str="mixtape.smart-cover-selection.v1";
const INSPECTION_POLICY:&str="actual_embedding_and_retained.v1";
fn rows<'a>(v:&'a Value,k:&str)->Result<&'a Vec<Value>> {v[k].as_array().ok_or_else(||format!("封面扫描资料缺失：{k}"))}
fn hash(v:&Value)->Result<String>{Ok(huaidj_identity_cover::public_source::acquisition::hash(&serde_json::to_vec(v).map_err(|e|e.to_string())?))}
fn sha(v:&Value)->bool {v.as_str().is_some_and(|s|s.len()==64&&s.bytes().all(|c|c.is_ascii_hexdigit()))}
fn nonempty(v:&Value)->bool {v.as_str().is_some_and(|s|!s.trim().is_empty())}
fn path_key(path:&str)->String {path.replace('\\',"/").to_lowercase()}
pub(super) fn inspected<'a>(report:&'a Value,object_ref:&str)->Result<&'a Value> {
    let found=rows(&report["file_cover_inspection"],"items")?.iter().filter(|v|v["object_ref"]==object_ref).collect::<Vec<_>>();
    if found.len()!=1{return Err("local_artwork_inspection_missing_or_ambiguous".into());}Ok(found[0])
}
// Only the explicitly selected, eligible audio paths are opened. Reading the
// existing image avoids needless copies and never treats a DB reference as an
// embedded picture. One file is inspected once even if it has multiple IDs.
fn inspect_files(c:&mut Controller,emit:&dyn Fn(Value))->Result<()> {
    let mut report=c.last.clone().ok_or("封面清单缺失")?;
    let old=report["file_cover_inspection"].clone();
    let mut items=vec![];let mut paths:BTreeMap<String,(ReadOnlyFile,Vec<String>,Value)>=BTreeMap::new();
    for row in rows(&report,"objects")? {
        let id=row["object_ref"].as_str().ok_or("封面曲目身份缺失")?;
        if row["history"]["excluded"]!=false||!rows(&report["worklist_scope"],"eligible_ids")?.contains(&row["track_id"]){continue;}
        let path=row["path"].as_str().ok_or("音乐位置缺失")?;
        match ReadOnlyFile::open(Path::new(path)) {
            Ok(pin)=>{
                let context=match huaidj_conversion_core::native::inspect_local_artwork(Path::new(path)) {
                    Ok(value)=>value,
                    Err(reason)=>{items.push(json!({"object_ref":id,"state":"unavailable","source_sha256":pin.fact()["sha256"],"reason":reason.to_string(),"source_write":false}));continue;},
                };
                let prior=old["items"].as_array().into_iter().flatten().find(|v|old["policy"]==INSPECTION_POLICY&&old["key_inputs"]==provided_keys::facts(c.provided_key.as_ref())&&v["object_ref"]==id&&v["source_sha256"]==pin.fact()["sha256"]&&v["retained_context"]==context&&matches!(v["state"].as_str(),Some("already_present"|"no_local_image"))&&(!v["retained_candidate"].is_object()||verify_retained(c,row,&v["retained_candidate"]).is_ok()));
                if let Some(prior)=prior {items.push(prior.clone());pin.check()?;}
                else {paths.entry(path_key(path)).and_modify(|(_,refs,_)|refs.push(id.into())).or_insert((pin,vec![id.into()],context));}
            },
            Err(reason)=>items.push(json!({"object_ref":id,"state":"unavailable","reason":reason,"source_write":false})),
        }
    }
    let pending=paths.into_values().collect::<Vec<_>>();
    // Every eligible track ends with exactly one entry in `items`; the total is
    // known before the first file is opened, so the progress numbers are real.
    let total=items.len()+pending.len();
    let label_of=|report:&Value,id:&str|->String{
        rows(report,"objects").ok().and_then(|o|o.iter().find(|r|r["object_ref"]==id)).map(|r|
            [r["title"].as_str().unwrap_or(""),r["artist"].as_str().unwrap_or("")].iter().filter(|s|!s.is_empty()).cloned().collect::<Vec<_>>().join(" · ")).filter(|s|!s.is_empty()).unwrap_or_else(||"未命名曲目".into())
    };
    emit(json!({"phase":"cover_scan","message":format!("正在扫描缺失封面：0 / {total} 首"),"progress":{"phase":"cover_scan","current":0,"total":total,"label":"准备读取曲目资料"}}));
    let (key_args,_leases)=provided_keys::args(c.provided_key.as_ref())?;
    for chunk in pending.chunks(32) {
        if c.cancel.load(Ordering::SeqCst){break;}
        emit(json!({"phase":"cover_scan","message":format!("正在扫描缺失封面：{} / {} 首",items.len(),total),"progress":{"phase":"cover_scan","current":items.len(),"total":total,"label":"正在打开这一批音乐文件"}}));
        let root=c.job(&c.state.join("封面文件检查"))?;let mut args=key_args.clone();args.extend(["--inspect-embedding".into(),"yes".into()]);
        for (pin,_,_) in chunk {args.extend(["--source".into(),pin.fact()["path"].as_str().ok_or("音乐位置缺失")?.into()]);}
        let result=c.call("file-covers",&root,&args,emit);
        for (pin,refs,context) in chunk {
            let fact=pin.fact();
            let observation=(||->Result<Value>{
                let scanned=result.as_ref().map_err(Clone::clone)?;
                let found=rows(scanned,"items")?.iter().filter(|v|v["source"]["path"].as_str().is_some_and(|p|path_key(p)==path_key(fact["path"].as_str().unwrap()))).collect::<Vec<_>>();
                if found.len()!=1{return Err("local_artwork_read_not_completed".into());}let observed=found[0];
                if observed["source"]["sha256"]!=fact["sha256"] {return Err("audio_changed_during_artwork_scan".into());}pin.check()?;
                if observed["embedding_inspected"]!=true{return Err("actual_embedding_inspection_not_run".into());}
                let state=match observed["state"].as_str(){Some("review_required") if sha(&observed["image"]["sha256"])=>if observed["embedded_artwork_observed"]==true{"already_present"}else{"no_local_image"},Some("no_local_image")=>"no_local_image",_=>return Err(observed["error"].as_str().unwrap_or("local_artwork_read_unavailable").into())};
                let mut item=json!({"state":state,"source_sha256":fact["sha256"],"image_sha256":observed["image"]["sha256"],"inspection_stage":observed["inspection_stage"],"retained_context":context,"source_write":false});
                if state=="no_local_image"&&observed["state"]=="review_required" {
                    let saved=Path::new(scanned["session"].as_str().ok_or("local_artwork_report_missing")?).join("user-report.json");
                    huaidj_audio_prepare::validate_owned_output(&c.state,&saved)?;
                    let report_pin=ReadOnlyFile::open(&saved)?;
                    if report_pin.fact()["sha256"]!=scanned["report_sha256"]{return Err("local_artwork_report_changed".into());}
                    item["retained_candidate"]=json!({"state":"review_required","image":observed["image"],"candidate":{"kind":"current_audio_retained_artwork","source_audio_sha256":fact["sha256"],"verified_identifier":false},"file_source":{"schema":"mixtape.current-file-artwork-source.v1","report":report_pin.fact(),"source":fact,"recording_identity":"unknown"}});
                    report_pin.check()?;
                }
                Ok(item)
            })();
            let label=label_of(&report,refs.first().map(String::as_str).unwrap_or(""));
            for id in refs {let mut item=observation.clone().unwrap_or_else(|reason|json!({"state":"unavailable","reason":reason,"source_sha256":fact["sha256"],"source_write":false}));item["object_ref"]=json!(id);if item["retained_candidate"].is_object(){item["retained_candidate"]["file_source"]["object_ref"]=json!(id);}items.push(item);}
            // Real per-track progress: this fires once per inspected file, after
            // its observation exists, and never before the work is done.
            emit(json!({"phase":"cover_scan","message":format!("正在扫描缺失封面：{} / {} 首 · {}",items.len(),total,label),"progress":{"phase":"cover_scan","current":items.len(),"total":total,"label":label}}));
        }
    }
    for row in rows(&report,"objects")? {
        if row["history"]["excluded"]==false&&rows(&report["worklist_scope"],"eligible_ids")?.contains(&row["track_id"])&&!items.iter().any(|i|i["object_ref"]==row["object_ref"]){items.push(json!({"object_ref":row["object_ref"],"state":"not_checked","reason":"scan_paused","source_write":false}));}
    }
    items.sort_by(|a,b|a["object_ref"].as_str().cmp(&b["object_ref"].as_str()));
    for entry in report["local_index"]["entries"].as_array_mut().ok_or("封面候选清单缺失")? {
        let candidates=entry["candidates"].as_array_mut().ok_or("封面候选清单缺失")?;candidates.retain(|v|!v["file_source"].is_object());
        if let Some(item)=items.iter().find(|v|v["object_ref"]==entry["object_ref"]&&v["retained_candidate"].is_object()){entry["candidates"].as_array_mut().unwrap().push(item["retained_candidate"].clone());}
    }
    report["file_cover_inspection"]=json!({"schema":"mixtape.library-file-cover-inspection.v1","policy":INSPECTION_POLICY,"items":items,"key_inputs":provided_keys::facts(c.provided_key.as_ref()),"source_write":false,"rb_write":false,"audio_measurement":"not_run"});
    c.last=Some(report);cover_queue::checkpoint(c)
}
pub(super) fn verify_retained(c:&Controller,row:&Value,candidate:&Value)->Result<()> {
    let origin=&candidate["file_source"];let proof=&origin["report"];
    let path=Path::new(proof["path"].as_str().ok_or("retained_artwork_report_path")?);
    huaidj_audio_prepare::validate_owned_output(&c.state,path)?;
    let pin=ReadOnlyFile::open(path)?;
    if pin.fact()["sha256"]!=proof["sha256"]||origin["schema"]!="mixtape.current-file-artwork-source.v1"||origin["object_ref"]!=row["object_ref"]{return Err("retained_artwork_proof_changed".into());}
    let report:Value=serde_json::from_slice(&pin.raw_limit(32*1024*1024)?).map_err(|e|e.to_string())?;
    if report["schema"]!="mixtape.guided-user-report.v1"||report["adapter_task"]!="filecovers"||report["source_write"]!=false||report["rb_write"]!=false{return Err("retained_artwork_report_contract".into());}
    let found=rows(&report,"items")?.iter().filter(|v|v["source"]==origin["source"]).collect::<Vec<_>>();
    if found.len()!=1{return Err("retained_artwork_source_ambiguous".into());}let observed=found[0];
    if observed["embedding_inspected"]!=true||observed["embedded_artwork_observed"]!=false||observed["state"]!="review_required"||observed["image"]!=candidate["image"]||candidate["candidate"]["kind"]!="current_audio_retained_artwork"||candidate["candidate"]["source_audio_sha256"]!=observed["source"]["sha256"]||!row["path"].as_str().zip(observed["source"]["path"].as_str()).is_some_and(|(a,b)|path_key(a)==path_key(b)){return Err("retained_artwork_association_changed".into());}
    let source=ReadOnlyFile::open(Path::new(row["path"].as_str().ok_or("retained_audio_path")?))?;
    if source.fact()!=observed["source"]{return Err("retained_artwork_audio_changed".into());}
    let decoded=if observed["decoded_source"].is_object(){
        let binding=&observed["decoded_source"];
        if binding["source_fact"]!=source.fact(){return Err("retained_decoded_source_changed".into());}
        let decoded_path=Path::new(binding["decoded_fact"]["path"].as_str().ok_or("retained_decoded_path")?);
        huaidj_audio_prepare::validate_owned_output(&c.state,decoded_path)?;
        let audio=ReadOnlyFile::open(decoded_path)?;
        if audio.fact()!=binding["decoded_fact"]{return Err("retained_decoded_audio_changed".into());}Some(audio)
    }else{None};
    let local=huaidj_conversion_core::native::inspect_local_artwork(Path::new(decoded.as_ref().map(|v|v.fact()).unwrap_or_else(||source.fact())["path"].as_str().ok_or("retained_artwork_audio_path")?)).map_err(|e|e.to_string())?;
    if local["retained"]["sha256"]!=candidate["image"]["sha256"]{return Err("retained_artwork_link_changed".into());}
    source.check()?;if let Some(audio)=decoded{audio.check()?;}pin.check()
}
fn rejected_source_image_candidate(row:&Value,candidate:&Value)->bool {
    let saved=&row["history"]["review"];let evidence=&candidate["candidate"];
    // A saved decision names one full source candidate. Preserve it and its
    // wrapper for review; never turn an unspecific decision into a track ban.
    matches!(saved["decision"].as_str(),Some("wrong"|"held"))
        && saved["value"]["role"]=="source_image"
        && ["object_ref","track_id","uuid","protected"].iter().all(|key|saved[*key]==row[*key])
        && evidence["kind"]=="existing_snapshot_record_artwork" && nonempty(&evidence["source_id"])
        && saved["selection"].is_object() && &saved["selection"]==evidence
}
fn priority(row:&Value,candidate:&Value)->Option<(u8,&'static str)> {
    if candidate["state"]!="review_required" || !sha(&candidate["image"]["sha256"]) || rejected_source_image_candidate(row,candidate){return None;}
    if ["file_source","database_source","online_source"].iter().filter(|key|candidate.get(**key).is_some()).count()>1{return None;}
    let evidence=&candidate["candidate"];
    if candidate["file_source"].is_object(){return (evidence["kind"]=="current_audio_retained_artwork"&&sha(&evidence["source_audio_sha256"])&&candidate["file_source"]["source"]["sha256"]==evidence["source_audio_sha256"]&&candidate["file_source"]["object_ref"]==row["object_ref"]).then_some((0,"exact_current_audio_retained_artwork_association"));}
    if candidate["online_source"].is_object() && candidate["database_source"].is_object(){return None;}
    if candidate["database_source"].is_object(){
        return (evidence["kind"]=="current_record_database_artwork" && evidence["source_id"]==row["track_id"] && evidence["source_uuid"]==row["uuid"] && evidence["record_cover_path"]==row["cover_path"] && nonempty(&row["cover_path"]))
            .then_some((1,"exact_current_database_artwork_association"));
    }
    if candidate["online_source"].is_object(){
        // The saved provider result/request is reverified in cover_copy. Keep
        // full version names; album and duration must add independent support.
        let key=huaidj_identity_cover::public_source::matching_key;
        let query=huaidj_prepare_cli::guided::cover_query_metadata(row,&candidate["online_source"]["duration_observation"]).ok()?;
        let duration=query["duration_ms"].as_u64().zip(evidence["duration_ms"].as_u64()).is_some_and(|(a,b)|a.abs_diff(b)<=2000);
        let artists=evidence["artists"].as_array().is_some_and(|a|a.len()==1&&a[0].as_str().is_some_and(|s|key(s)==key(row["artist"].as_str().unwrap_or(""))));
        return (evidence["metadata_support"]=="strong" && evidence["assessment"]["recording_name_support"]==true
            && nonempty(&row["title"]) && nonempty(&row["artist"]) && nonempty(&row["album"]) && evidence["duration_ms"].as_u64().is_some()
            && key(evidence["title"].as_str().unwrap_or(""))==key(row["title"].as_str().unwrap()) && key(evidence["album"].as_str().unwrap_or(""))==key(row["album"].as_str().unwrap()) && artists && duration
            && candidate["online_source"]["object_ref"]==row["object_ref"])
            .then_some((2,"high_confidence_metadata_association_recording_unknown"));
    }
    (evidence["kind"]=="existing_snapshot_record_artwork" && sha(&evidence["source_audio_sha256"]) && evidence["source_audio_sha256"]==row["history"]["audio_snapshot_sha256"])
        .then_some((0,"exact_historical_audio_hash_artwork_association"))
}
pub(super) fn selection(report:&Value,object_ref:&str)->Result<Value> {
    let found=rows(report,"objects")?.iter().filter(|r|r["object_ref"]==object_ref).collect::<Vec<_>>();
    if found.len()!=1{return Err("ambiguous_track_identity".into());}let row=found[0];
    if row["history"]["excluded"]!=false || !rows(&report["worklist_scope"],"eligible_ids")?.contains(&row["track_id"]){return Err("excluded_or_unresolved_playlist_identity".into());}
    let checked=inspected(report,object_ref)?;
    if checked["state"]=="already_present" {return Err("existing_embedded_artwork_preserved".into());}
    if checked["state"]!="no_local_image"||!sha(&checked["source_sha256"]){return Err("local_artwork_not_checked_or_audio_unavailable".into());}
    if found_path_alias(report,row)>1{return Err("ambiguous_audio_path_association".into());}
    let entries=rows(&report["local_index"],"entries")?.iter().filter(|r|r["object_ref"]==object_ref).collect::<Vec<_>>();
    if entries.len()!=1{return Err("artwork_entry_missing_or_ambiguous".into());}
    let eligible=rows(entries[0],"candidates")?.iter().enumerate().filter_map(|(i,c)|priority(row,c).filter(|(p,_)|(*p!=0||c["candidate"]["source_audio_sha256"]==checked["source_sha256"])&&(*p!=2||c["online_source"]["duration_observation"]["state"]!="available"||c["online_source"]["duration_observation"]["source"]["sha256"]==checked["source_sha256"])).map(|(p,b)|(p,b,i,c))).collect::<Vec<_>>();
    let best=eligible.iter().map(|x|x.0).min().ok_or("needs_review_or_no_confirmable_artwork")?;
    let same=eligible.iter().filter(|x|x.0==best).collect::<Vec<_>>();
    if same.iter().map(|x|x.3["image"]["sha256"].as_str().unwrap()).collect::<BTreeSet<_>>().len()!=1{return Err("conflicting_artwork_images_need_review".into());}
    // Weak online candidates with different artwork also make an online-only
    // decision ambiguous. Explicit local bindings retain their higher priority.
    if best==2 && rows(entries[0],"candidates")?.iter().any(|c|c["state"]=="review_required"&&c["image"]["sha256"]!=same[0].3["image"]["sha256"]){return Err("multiple_online_versions_need_review".into());}
    let chosen=same[0];Ok(json!({"object_ref":object_ref,"track_id":row["track_id"],"uuid":row["uuid"],"candidate":chosen.2,"image_sha256":chosen.3["image"]["sha256"],"basis":chosen.1,"policy":POLICY,"recording_identity":"unknown","verified_identifier":false,"front_role_verified":false}))
}
fn found_path_alias(report:&Value,row:&Value)->usize {
    report["objects"].as_array().into_iter().flatten().filter(|r|r["path"].as_str().zip(row["path"].as_str()).is_some_and(|(a,b)|path_key(a)==path_key(b))).count()
}
fn binding(report:&Value,choices:&[Value])->Result<String> {
    hash(&json!({"policy":POLICY,"database":report["adapter_database_sha256"],"inventory":report["inventory"],"scope":report["worklist_scope"],"choices":choices,
        "targets":report["objects"],"artwork_candidates":report["local_index"]["entries"],"file_cover_inspection":report["file_cover_inspection"]}))
}
fn summarize(report:&mut Value){
    let items=report["automatic_cover"]["items"].as_array().cloned().unwrap_or_default();
    for (k,state) in [("ready","pending"),("completed","completed"),("held","held"),("needs_review","review_required"),("already_present","already_present")]{report["automatic_cover"][k]=json!(items.iter().filter(|i|i["state"]==state).count());}
    if report.get("outputs").is_some()||items.iter().any(|i|i["state"]=="completed") {report["outputs"]=json!(items.iter().filter(|i|i["state"]=="completed").flat_map(|i|i["result"]["outputs"].as_array().into_iter().flatten().cloned()).collect::<Vec<_>>());}
    let completed=report["automatic_cover"]["completed"].as_u64().unwrap_or(0);let ready=report["automatic_cover"]["ready"].as_u64().unwrap_or(0);let held=report["automatic_cover"]["held"].as_u64().unwrap_or(0);let review=report["automatic_cover"]["needs_review"].as_u64().unwrap_or(0);
    let present=report["automatic_cover"]["already_present"].as_u64().unwrap_or(0);
    report["summary_text"]=json!(format!("已补全 {completed} 首，{ready} 首可自动补全；{present} 首已有封面已跳过，{review} 首需核对，{held} 首未完成。原文件与曲库保留；封面关联不证明录音真实性。"));
}
fn prepare_scan(report:&mut Value)->Result<()> {
    let mut items=vec![];let mut choices=vec![];
    for row in rows(report,"objects")? {let id=row["object_ref"].as_str().ok_or("封面曲目身份缺失")?;
        match selection(report,id) {Ok(choice)=>{choices.push(choice.clone());items.push(json!({"object_ref":id,"state":"pending","selection":choice}));},Err(reason)=>{
            let state=if reason=="existing_embedded_artwork_preserved"{"already_present"}else if reason=="local_artwork_not_checked_or_audio_unavailable"||reason=="local_artwork_inspection_missing_or_ambiguous"{"held"}else{"review_required"};
            items.push(json!({"object_ref":id,"state":state,"reason":reason}));
        }}
    }
    let scan_sha=binding(report,&choices)?;
    let prior=report["automatic_cover"].clone();
    if prior["scan_sha256"]==scan_sha {
        for item in &mut items {if let Some(old)=prior["items"].as_array().into_iter().flatten().find(|v|v["object_ref"]==item["object_ref"]&&v["selection"]==item["selection"]){
            if old["state"]=="completed"||old["state"]=="held" {*item=old.clone();}
            else if matches!(old["state"].as_str(),Some("preparing"|"applying")){item["state"]=json!("held");item["reason"]=json!("interrupted_copy_outcome_requires_readback");}
        }}
    }
    report["automatic_cover"]=json!({"schema":"mixtape.smart-cover-batch.v1","policy":POLICY,"scan_sha256":scan_sha,"status":"scanned","choices":choices,"items":items,"original_library_write":false,"source_write":false,"recording_identity":"unknown"});
    summarize(report);Ok(())
}
fn missing_seconds(row:&Value)->bool {
    let metadata=&row["history"]["raw_metadata"];
    (metadata.is_null()||metadata.is_object())&&metadata.get("seconds").is_none_or(Value::is_null)
}
fn scope_rows(report:&Value)->Result<BTreeMap<String,&Value>> {
    let existing=report["existing_objects"].as_array().into_iter().flatten().map(|r|r["object_ref"].clone()).collect::<Vec<_>>();
    let mut found=BTreeMap::new();
    for row in rows(report,"objects")?.iter().filter(|r|!existing.contains(&r["object_ref"])) {
        let id=row["object_ref"].as_str().ok_or("cover_duration_scope_identity")?;
        if found.insert(id.to_owned(),row).is_some(){return Err("cover_duration_scope_duplicate".into());}
    }
    Ok(found)
}
// Only a user-started scan may refresh an untouched metadata-only scope. Saved
// requests, candidates and uncertain copy outcomes keep their original query.
fn duration_refresh_candidate(report:&Value,has_queue:bool)->Result<bool> {
    if has_queue||report["online_batch"].is_object()||report.get("outputs").is_some()||report.get("cover_preparation").is_some(){return Ok(false);}
    let automatic=&report["automatic_cover"];
    if automatic.is_object()&&(!matches!(automatic["status"].as_str(),Some("scanned"|"paused_scan"))||automatic["items"].as_array().is_none_or(|items|items.iter().any(|i|!matches!(i["state"].as_str(),Some("pending"|"review_required"|"already_present"))||i.get("result").is_some()||i.get("preview").is_some()))){return Ok(false);}
    if rows(&report["local_index"],"entries")?.iter().any(|e|e["online_status"].is_string()||e["candidates"].as_array().into_iter().flatten().any(|v|v.get("online_source").is_some())) {return Ok(false);}
    let eligible=rows(&report["worklist_scope"],"eligible_ids")?;
    Ok(scope_rows(report)?.values().any(|row|row["history"]["excluded"]==false&&eligible.contains(&row["track_id"])&&missing_seconds(row)))
}
fn inventory_row(object:&Value)->Value {
    let i=&object["input"];let p=&i["library_protected"];
    json!({"object_ref":i["object_ref"],"track_id":i["historical_track_id"],"uuid":i["historical_uuid"],"path":i["canonical_file_path"],
        "title":p["title"]["value"],"artist":p["artist"]["value"],"album":p["album"]["value"],"genre":p["genre"]["value"],"manual_rating":p["manual_rating"]["value"],"notes":p["notes"]["value"],
        "version":p["version"],"protected":p,"expected_before":i["expected_before"],"cover_path":i["source_assertions"]["original_row"]["ImagePath"],"identity_state":object["identity_state"]})
}
fn inventory_can_fill(report:&Value,inventory:&Value)->Result<bool> {
    let objects=rows(inventory,"objects")?;let eligible=rows(&report["worklist_scope"],"eligible_ids")?;let mut fill=false;
    for row in scope_rows(report)?.values() {
        let matches=objects.iter().filter(|o|o["input"]["object_ref"]==row["object_ref"]).collect::<Vec<_>>();
        let mut raw=(**row).clone();raw.as_object_mut().ok_or("cover_duration_scope_row")?.remove("history");
        if matches.len()!=1||inventory_row(matches[0])!=raw {return Err("cover_duration_inventory_mismatch".into());}
        fill|=row["history"]["excluded"]==false&&eligible.contains(&row["track_id"])&&missing_seconds(row)
            &&matches[0]["input"]["source_assertions"]["original_row"]["Length"].as_u64().is_some_and(|s|(1..=86400).contains(&s));
    }
    Ok(fill)
}
fn validate_duration_scope(old:&Value,next:&Value,inventory:&Value,allow_fill:bool)->Result<bool> {
    for field in ["worklist_scope","existing_objects","placements","playlists","decisions","saved_decisions","outside_scope_decisions","prior_review_revisions","source_batch"] {
        // A worklist response can omit activity carried by its signed head.
        // Both status responses below must still retain that activity exactly.
        if !allow_fill&&matches!(field,"source_batch"|"prior_review_revisions")&&next.get(field).is_none(){continue;}
        if old[field]!=next[field]{return Err(format!("cover_duration_scope_changed:{field}"));}
    }
    let before=scope_rows(old)?;let after=scope_rows(next)?;
    if before.len()!=after.len(){return Err("cover_duration_scope_members_changed".into());}
    let mut filled=false;
    for (id,row) in before {
        let new=after.get(&id).ok_or("cover_duration_scope_members_changed")?;
        let old_metadata=&row["history"]["raw_metadata"];let metadata=&new["history"]["raw_metadata"];
        if old_metadata!=metadata {
            if !allow_fill||!missing_seconds(row)||metadata["seconds"].as_u64().is_none_or(|s|!(1..=86400).contains(&s))
                ||metadata["seconds_provenance"]!=json!({"source":"rekordbox_declared_integer_seconds","field":"djmdContent.Length","unit":"seconds","inventory":inventory,"audio_measurement":false,"quality_claim":false}) {return Err("cover_duration_metadata_changed".into());}
            let mut restored=metadata.clone();let object=restored.as_object_mut().ok_or("cover_duration_metadata_shape")?;
            for field in ["seconds","seconds_provenance"] {if let Some(v)=old_metadata.get(field){object.insert(field.into(),v.clone());}else{object.remove(field);}}
            if !(old_metadata.is_null()&&object.is_empty())&&restored!=*old_metadata{return Err("cover_duration_other_metadata_changed".into());}
            filled=true;
        }
        let mut restored=(**new).clone();let history=restored["history"].as_object_mut().ok_or("cover_duration_history_shape")?;
        if let Some(v)=row["history"].get("raw_metadata"){history.insert("raw_metadata".into(),v.clone());}else{history.remove("raw_metadata");}
        if restored!=*row{return Err("cover_duration_protected_or_history_changed".into());}
    }
    Ok(filled)
}
fn refresh_duration_scope(c:&mut Controller,emit:&dyn Fn(Value))->Result<()> {
    if c.cancel.load(Ordering::SeqCst){return Ok(());}
    let prior=c.last.clone().ok_or("封面清单缺失")?;
    if !duration_refresh_candidate(&prior,false)?||cover_queue::has_queue(c,&prior)?{return Ok(());}
    let library=c.library.as_ref().ok_or("请先读取曲库")?;
    let inventory_path=Path::new(library["inventory"].as_str().ok_or("封面曲库清单缺失")?);
    huaidj_audio_prepare::validate_owned_output(&c.state,inventory_path)?;
    let pin=ReadOnlyFile::open(inventory_path)?;
    if pin.fact()["sha256"]!=library["inventory_sha256"]{return Err("cover_duration_inventory_changed".into());}
    let inventory:Value=serde_json::from_slice(&pin.raw_limit(32*1024*1024)?).map_err(|e|e.to_string())?;
    if !inventory_can_fill(&prior,&inventory)?{pin.check()?;return Ok(());}
    let run=prior["history_session"].as_str().ok_or("封面清单尚未保存")?;let base=Path::new(run).parent().ok_or("封面任务目录缺失")?;
    huaidj_audio_prepare::validate_owned_output(&c.state,base)?;
    let old=c.call("status",base,&["--run".into(),run.into()],emit)?;
    // The UI binding may append current DB image rows. Compare only the signed
    // missing-reference rows; all existing-record rows are rebuilt separately.
    validate_duration_scope(&old,&prior,&Value::Null,false)?;
    let mut args=vec!["--run".into(),run.into(),"--inventory".into(),inventory_path.to_string_lossy().into_owned()];
    let ids=library_workflows::report_ids(&prior);library_workflows::params(&mut args,&ids);
    emit(json!({"phase":"cover_scan","message":"正在复用曲库已知时长；原封面记录、人工复核与原文件保留"}));
    let created=c.call("history-scope",base,&args,emit)?;
    let next_run=created["history_session"].as_str().ok_or("封面新范围未保存")?;
    if next_run==run{return Err("cover_duration_scope_not_new".into());}
    let mut next=c.call("status",base,&["--run".into(),next_run.into()],emit)?;
    let fact=json!({"path":inventory_path,"sha256":pin.fact()["sha256"]});
    if next["inventory"]!=fact["path"]||!validate_duration_scope(&old,&next,&fact,true)?{return Err("cover_duration_scope_not_filled".into());}
    pin.check()?;
    if c.cancel.load(Ordering::SeqCst){return Ok(());}
    next["local_index"]=c.call("history-local-index",base,&["--run".into(),next_run.into()],emit)?;
    next["adapter_task"]=json!("cover");next["adapter_playlist_ids"]=json!(ids);next["adapter_playlist_id"]=prior["adapter_playlist_id"].clone();next["adapter_database_sha256"]=prior["adapter_database_sha256"].clone();
    next["previous_cover_scope"]=json!({"history_session":prior["history_session"],"report_sha256":hash(&prior)?,"reason":"missing_declared_duration_new_signed_scope","old_records_retained":true,"audio_measurement":false,"quality_claim":false});
    if c.cancel.load(Ordering::SeqCst){return Ok(());}
    database_covers::append(c,&mut next)?;pin.check()?;
    if c.cancel.load(Ordering::SeqCst){return Ok(());}
    c.last=Some(next);cover_queue::checkpoint(c)
}
fn queued_lookup_needed(queue:&Value)->bool {
    // New reports distinguish a legal Direct continuation from old cancelled
    // results that still support Offline resume. Legacy reports retain their
    // original pending-only behaviour until the backend refreshes them.
    let pending=queue["pending"].as_u64().unwrap_or(0)>0;
    match queue.get("direct_resume_available") {
        Some(direct)=>direct==true&&(pending||queue["recoverable_transient_failures"].as_u64().unwrap_or(0)>0),
        None=>queue["resume_available"]==true&&pending,
    }
}
pub(super) fn scan(c:&mut Controller,playlists:&[String],emit:&dyn Fn(Value))->Result<()> {
    library_workflows::cover(c,playlists,emit)?;
    refresh_duration_scope(c,emit)?;
    if c.cancel.load(Ordering::SeqCst){return cover_queue::checkpoint(c);}
    inspect_files(c,emit)?;
    while !c.cancel.load(Ordering::SeqCst) {
        let report=c.last.as_ref().ok_or("封面扫描未完成")?;
        let queue=&report["online_batch"];
        let needed=if queue["online_cover_queue"].is_string(){queued_lookup_needed(queue)}else{
            rows(&report["local_index"],"entries")?.iter().any(|e|!e["online_status"].is_string()&&inspected(report,e["object_ref"].as_str().unwrap_or("")).is_ok_and(|v|v["state"]!="already_present")&&!e["candidates"].as_array().is_some_and(|a|a.iter().any(|c|c["state"]=="review_required"))&&report["objects"].as_array().is_some_and(|a|a.iter().any(|r|r["object_ref"]==e["object_ref"]&&r["history"]["excluded"]==false&&nonempty(&r["title"])&&nonempty(&r["artist"]))))
        };
        if !needed{break;}let prior=queue.clone();let resume=queue["online_cover_queue"].is_string();
        cover_queue::search(c,resume,emit)?;
        if resume && c.last.as_ref().unwrap()["online_batch"]["pending"]==prior["pending"]{break;}
    }
    let report=c.last.as_mut().ok_or("封面扫描未保存")?;prepare_scan(report)?;
    if c.cancel.load(Ordering::SeqCst){report["automatic_cover"]["status"]=json!("paused_scan");}
    // The conclusion numbers come from the same inspection rows the list is
    // built from, so "found N without a cover" and the list length agree.
    let inspections=rows(&report["file_cover_inspection"],"items")?.clone();
    let already=inspections.iter().filter(|i|i["state"]=="already_present").count();
    let missing=inspections.iter().filter(|i|i["state"]=="no_local_image").count();
    let not_checked=inspections.iter().filter(|i|!matches!(i["state"].as_str(),Some("already_present"|"no_local_image"))).count();
    let paused=c.cancel.load(Ordering::SeqCst);
    report["cover_scan_summary"]=json!({"schema":"mixtape.cover-scan-summary.v1","scanned":inspections.len(),"already_present":already,"missing":missing,"not_checked":not_checked,"paused":paused});
    if !paused {
        emit(json!({"phase":"cover_scan_done","done":true,"missing":missing,"scanned":inspections.len(),"message":format!("扫描完成：找到 {missing} 首缺封面（{already} 首已有封面）。"),"progress":{"phase":"cover_scan_done","current":inspections.len(),"total":inspections.len(),"label":""}}));
    }
    cover_queue::checkpoint(c)
}
pub(super) fn complete(c:&mut Controller,expected:&str,emit:&dyn Fn(Value))->Result<()> {
    if !matches!(c.tool,Tool::Prepare){return Err("封面补全请使用音频准备工具".into());}
    let mut report=c.last.clone().ok_or("请先扫描封面")?;
    if report["adapter_task"]!="cover"||library_workflows::report_ids(&report)!=library_workflows::ids(&c.library.as_ref().ok_or("请先读取曲库")?["worklist_scope"])
        ||report["adapter_database_sha256"]!=c.library.as_ref().unwrap()["database_sha256"]{return Err("曲库或歌单范围已变化，请重新扫描".into());}
    let choices=rows(&report["automatic_cover"],"choices")?;
    if report["automatic_cover"]["policy"]!=POLICY||report["automatic_cover"]["scan_sha256"]!=expected||binding(&report,choices)?!=expected{return Err("封面扫描结果已变化，未生成音乐副本".into());}
    verify(&report)?;
    for item in report["automatic_cover"]["items"].as_array_mut().unwrap(){if matches!(item["state"].as_str(),Some("preparing"|"applying")){item["state"]=json!("held");item["reason"]=json!("interrupted_copy_outcome_requires_readback");}}
    let len=rows(&report["automatic_cover"],"items")?.len();
    for n in 0..len {
        if c.cancel.load(Ordering::SeqCst){break;}
        if report["automatic_cover"]["items"][n]["state"]!="pending"{continue;}
        let choice=report["automatic_cover"]["items"][n]["selection"].clone();
        let id=choice["object_ref"].as_str().ok_or("封面选择身份缺失")?;
        if selection(&report,id)?!=choice{return Err("封面智能选择已变化，原文件保留".into());}
        report["automatic_cover"]["items"][n]["state"]=json!("preparing");c.last=Some(report.clone());cover_queue::checkpoint(c)?;
        emit(json!({"phase":"smart_cover","message":format!("正在补全封面 {}/{}；仅创建新副本",n+1,len)}));
        if c.cancel.load(Ordering::SeqCst){report["automatic_cover"]["items"][n]["state"]=json!("pending");break;}
        let result=(||->Result<Value>{
            let image=json!({"object_ref":id,"candidate":choice["candidate"],"sha256":choice["image_sha256"],"request_id":format!("smart:{expected}:{n}")});
            let preview=cover_copy::prepare_auto(c,&image,emit)?;
            if preview["cover_preparation"]!="preview"{return Err("音乐不在，候选封面保留，未创建副本".into());}
            report["automatic_cover"]["items"][n]["state"]=json!("applying");report["automatic_cover"]["items"][n]["preview"]=preview.clone();
            c.last=Some(report.clone());cover_queue::checkpoint(c)?;
            c.last=Some(preview.clone());
            let result=cover_copy::apply(c,preview["preview_sha256"].as_str().ok_or("副本预览缺少校验")?,emit)?;
            if result["cover_preparation"]!="finished"||result["outputs"].as_array().is_none_or(Vec::is_empty){return Err("副本尚未完成，预览与已有输出保留".into());}
            verify_exports(&result)?;Ok(result)
        })();
        let item=&mut report["automatic_cover"]["items"][n];
        match result {Ok(done)=>{item["state"]=json!("completed");item["result"]=done;},Err(reason)=>{
            item["state"]=json!(if c.cancel.load(Ordering::SeqCst)&&item["state"]=="preparing"{"pending"}else{"held"});item["reason"]=json!(reason);
        }}
        summarize(&mut report);c.last=Some(report.clone());cover_queue::checkpoint(c)?;
    }
    let outputs=rows(&report["automatic_cover"],"items")?.iter().filter(|i|i["state"]=="completed").flat_map(|i|i["result"]["outputs"].as_array().into_iter().flatten().cloned()).collect::<Vec<_>>();
    report["outputs"]=json!(outputs);report["automatic_cover"]["status"]=json!(if c.cancel.load(Ordering::SeqCst){"paused"}else{"completed_with_review_holds"});
    summarize(&mut report);c.last=Some(report);cover_queue::checkpoint(c)
}
pub(super) fn verify(report:&Value)->Result<()> {
    let batch=&report["automatic_cover"];
    if batch["policy"]!=POLICY||binding(report,rows(batch,"choices")?)?!=batch["scan_sha256"].as_str().ok_or("智能封面记录缺少校验")?{return Err("智能封面记录已变化".into());}
    let mut outputs=vec![];
    for item in rows(batch,"items")?.iter().filter(|i|i["state"]=="completed"){
        let done=&item["result"];
        if done["automatic_cover"].is_object()||done["cover_preparation"]!="finished"||done["selected_cover"]["object_ref"]!=item["object_ref"]
            ||done["selected_cover"]["image"]["sha256"]!=item["selection"]["image_sha256"]{return Err("已补全结果与歌曲关联不一致".into());}
        verify_exports(done)?;outputs.extend(rows(done,"outputs")?.iter().cloned());
    }
    if report.get("outputs").is_some()&&report["outputs"]!=json!(outputs){return Err("智能补全输出清单不一致".into());}
    Ok(())
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn smart_scan_continues_verified_transient_results_without_pending_items() {
        let queue=json!({"pending":0,"recoverable_transient_failures":2,"resume_available":true,"direct_resume_available":true});
        assert!(queued_lookup_needed(&queue));
    }
    #[test] fn smart_scan_respects_direct_cancel_hold_even_when_legacy_resume_is_available() {
        let queue=json!({"pending":1,"recoverable_transient_failures":0,"resume_available":true,"direct_resume_available":false,"direct_cancelled_held":1});
        assert!(!queued_lookup_needed(&queue));
    }
    #[test] fn smart_scan_keeps_legacy_resume_and_rejects_malformed_or_completed_reports() {
        assert!(queued_lookup_needed(&json!({"pending":1,"resume_available":true})));
        for queue in [json!({}),json!({"pending":0,"resume_available":true}),json!({"pending":1,"resume_available":false}),
            json!({"pending":0,"recoverable_transient_failures":2,"resume_available":true}),
            json!({"pending":1,"resume_available":true,"direct_resume_available":"true"}),
            json!({"pending":"1","recoverable_transient_failures":"2","resume_available":true,"direct_resume_available":true})] {
            assert!(!queued_lookup_needed(&queue),"{queue}");
        }
    }
    fn fixture()->Value {let h="a".repeat(64);json!({"adapter_database_sha256":"db","inventory":"pinned","worklist_scope":{"eligible_ids":["1"],"objects":[{"object_ref":"one"}]},"objects":[{"object_ref":"one","track_id":"1","uuid":"u","path":"F:/fixture/one.wav","cover_path":"/PIONEER/Artwork/1.jpg","title":"Track (A Remix)","artist":"Artist","album":"Album","history":{"excluded":false,"audio_snapshot_sha256":h}}],"file_cover_inspection":{"items":[{"object_ref":"one","state":"no_local_image","source_sha256":h}]},"local_index":{"entries":[{"object_ref":"one","candidates":[{"state":"review_required","image":{"sha256":h},"candidate":{"kind":"existing_snapshot_record_artwork","source_audio_sha256":h}}]}]}})}
    fn duration_entry_fixture()->(Value,Value,Value) {
        let protected=json!({"title":{"value":"Track (A Remix)"},"artist":{"value":"Artist"},"album":{"value":"Album"},"genre":{"value":"Downtempo"},"manual_rating":{"value":4},"notes":{"value":"保留 é Ａ 😀"},"version":"original","cues":{"value":[{"position":1.25}]},"grid":{"value":{"bpm":120}}});
        let object=json!({"identity_state":"known","input":{"object_ref":"one","historical_track_id":"1","historical_uuid":"u","canonical_file_path":"F:/not-opened/one.mp3","library_protected":protected,"expected_before":{"full_sha256":null},"source_assertions":{"original_row":{"ImagePath":"","Length":334}}}});
        let mut row=inventory_row(&object);row["history"]=json!({"excluded":false,"raw_metadata":{"title":row["title"],"artist":row["artist"],"album":row["album"],"seconds":null},"audio_snapshot_sha256":null,"source_attempts":[],"candidates":[]});
        let fact=json!({"path":"F:/owned/inventory-active.json","sha256":"a".repeat(64)});
        let report=json!({"adapter_task":"cover","adapter_playlist_ids":["p","q"],"adapter_playlist_id":null,"adapter_database_sha256":"db","history_session":"F:/owned/legacy-history","inventory":fact["path"],"objects":[row],"existing_objects":[],
            "worklist_scope":{"playlist_ids":["p","q"],"eligible_ids":["1"],"objects":[{"object_ref":"one"}],"positions":[{"playlist_id":"p","ordinal":1,"object_ref":"one"},{"playlist_id":"p","ordinal":2,"object_ref":"one"},{"playlist_id":"q","ordinal":1,"object_ref":"one"}],"holds":[{"object_ref":"missing","reason":"unresolved"}]},
            "placements":[{"object_ref":"one","ordinal":1}],"playlists":[{"id":"p"},{"id":"q"}],"decisions":[],"saved_decisions":[],"outside_scope_decisions":0,"prior_review_revisions":null,"source_batch":null,
            "local_index":{"entries":[{"object_ref":"one","candidates":[]}]}});
        (report,json!({"objects":[object]}),fact)
    }
    fn declared_entry(old:&Value,fact:&Value)->Value {
        let mut next=old.clone();next["history_session"]=json!("F:/owned/new-history");
        next["objects"][0]["history"]["raw_metadata"]["seconds"]=json!(334);
        next["objects"][0]["history"]["raw_metadata"]["seconds_provenance"]=json!({"source":"rekordbox_declared_integer_seconds","field":"djmdContent.Length","unit":"seconds","inventory":fact,"audio_measurement":false,"quality_claim":false});next
    }
    #[test] fn explicit_scan_refreshes_only_legacy_missing_declared_seconds() {
        let (old,inventory,fact)=duration_entry_fixture();let bytes=serde_json::to_vec(&old).unwrap();
        assert!(duration_refresh_candidate(&old,false).unwrap());assert!(inventory_can_fill(&old,&inventory).unwrap());
        let next=declared_entry(&old,&fact);assert!(validate_duration_scope(&old,&next,&fact,true).unwrap());
        assert_eq!(next["worklist_scope"],old["worklist_scope"]);assert_eq!(next["objects"][0]["protected"],old["objects"][0]["protected"]);
        assert_eq!(huaidj_prepare_cli::guided::cover_query_metadata(&next["objects"][0],&Value::Null).unwrap()["duration_ms"],334000);
        assert!(!duration_refresh_candidate(&next,false).unwrap());assert_eq!(serde_json::to_vec(&old).unwrap(),bytes);
        let mut null_metadata=old.clone();null_metadata["objects"][0]["history"]["raw_metadata"]=Value::Null;
        let mut from_null=declared_entry(&null_metadata,&fact);from_null["objects"][0]["history"]["raw_metadata"].as_object_mut().unwrap().retain(|k,_|k=="seconds"||k=="seconds_provenance");
        assert!(validate_duration_scope(&null_metadata,&from_null,&fact,true).unwrap());
    }
    #[test] fn queues_online_results_and_copy_progress_do_not_refresh_queries() {
        let (old,_,_)=duration_entry_fixture();assert!(!duration_refresh_candidate(&old,true).unwrap());
        let mut scanned=old.clone();scanned["automatic_cover"]=json!({"status":"scanned","items":[{"state":"pending"}]});assert!(duration_refresh_candidate(&scanned,false).unwrap());
        for state in ["completed","preparing","applying","held"] {let mut v=scanned.clone();v["automatic_cover"]["items"][0]["state"]=json!(state);assert!(!duration_refresh_candidate(&v,false).unwrap(),"{state}");}
        for field in ["preview","result"] {let mut v=scanned.clone();v["automatic_cover"]["items"][0][field]=json!({});assert!(!duration_refresh_candidate(&v,false).unwrap());}
        for (field,value) in [("outputs",json!([])),("cover_preparation",json!("preview")),("online_batch",json!({"pending":1}))] {let mut v=old.clone();v[field]=value;assert!(!duration_refresh_candidate(&v,false).unwrap());}
        let mut v=old.clone();v["local_index"]["entries"][0]["online_status"]=json!("review_required");assert!(!duration_refresh_candidate(&v,false).unwrap());
        let mut v=old;v["local_index"]["entries"][0]["candidates"]=json!([{"online_source":{}}]);assert!(!duration_refresh_candidate(&v,false).unwrap());
    }
    #[test] fn unknown_lengths_existing_values_and_exclusions_are_never_promoted() {
        let (old,inventory,fact)=duration_entry_fixture();
        for length in [Value::Null,json!(0),json!(-1),json!(334.0),json!("334"),json!(true),json!(86401)] {let mut i=inventory.clone();i["objects"][0]["input"]["source_assertions"]["original_row"]["Length"]=length;assert!(!inventory_can_fill(&old,&i).unwrap());}
        for value in [json!(200),json!(234.5),json!("invalid"),json!(false),json!(0)] {let mut v=old.clone();v["objects"][0]["history"]["raw_metadata"]["seconds"]=value;assert!(!duration_refresh_candidate(&v,false).unwrap());assert!(!inventory_can_fill(&v,&inventory).unwrap());assert!(validate_duration_scope(&v,&declared_entry(&v,&fact),&fact,true).is_err());}
        let mut v=old.clone();v["objects"][0]["history"]["raw_metadata"]=json!("unknown");assert!(!duration_refresh_candidate(&v,false).unwrap());
        let mut v=old.clone();v["objects"][0]["history"]["excluded"]=json!(true);assert!(!duration_refresh_candidate(&v,false).unwrap());assert!(!inventory_can_fill(&v,&inventory).unwrap());
        let mut v=old;v["worklist_scope"]["eligible_ids"]=json!([]);assert!(!duration_refresh_candidate(&v,false).unwrap());
    }
    #[test] fn refreshed_scope_rejects_protected_membership_activity_and_provenance_drift() {
        let (mut old,inventory,fact)=duration_entry_fixture();old["decisions"]=json!([{"object_ref":"one","decision":"wrong"}]);old["saved_decisions"]=old["decisions"].clone();old["prior_review_revisions"]=json!([{"decision":"wrong","revision":"prior"}]);old["source_batch"]=json!({"status":"provider_stopped_saved","completed_this_run":1});old["objects"][0]["history"]["source_attempts"]=json!([{"status":"cacheMiss","result_sha256":"old"}]);
        let next=declared_entry(&old,&fact);assert!(validate_duration_scope(&old,&next,&fact,true).unwrap());
        for field in ["protected","expected_before","path","uuid","track_id","title","object_ref"] {let mut v=next.clone();v["objects"][0][field]=json!("changed");assert!(validate_duration_scope(&old,&v,&fact,true).is_err(),"{field}");}
        for field in ["worklist_scope","existing_objects","placements","decisions","saved_decisions","prior_review_revisions","source_batch"] {let mut v=next.clone();v[field]=json!({"changed":true});assert!(validate_duration_scope(&old,&v,&fact,true).is_err(),"{field}");}
        let mut v=next.clone();v["objects"][0]["history"]["raw_metadata"]["seconds_provenance"]["audio_measurement"]=json!(true);assert!(validate_duration_scope(&old,&v,&fact,true).is_err());
        let mut v=next.clone();v["objects"][0]["history"]["raw_metadata"]["album"]=json!("other");assert!(validate_duration_scope(&old,&v,&fact,true).is_err());
        let mut v=old.clone();v["objects"][0]["protected"]["notes"]=json!("changed");assert_eq!(inventory_can_fill(&v,&inventory).unwrap_err(),"cover_duration_inventory_mismatch");
        assert!(validate_duration_scope(&old,&next,&Value::Null,false).is_err());
    }
    #[test] fn existing_picture_unreadable_audio_and_shared_path_are_never_auto_replaced(){
        let mut r=fixture();r["file_cover_inspection"]["items"][0]["state"]=json!("already_present");prepare_scan(&mut r).unwrap();assert_eq!(r["automatic_cover"]["already_present"],1);assert_eq!(r["automatic_cover"]["ready"],0);
        r["file_cover_inspection"]["items"][0]["state"]=json!("unavailable");prepare_scan(&mut r).unwrap();assert_eq!(r["automatic_cover"]["held"],1);assert_eq!(r["automatic_cover"]["ready"],0);
        r["file_cover_inspection"]["items"][0]["state"]=json!("no_local_image");let mut alias=r["objects"][0].clone();alias["object_ref"]=json!("alias");r["objects"].as_array_mut().unwrap().push(alias);assert_eq!(selection(&r,"one").unwrap_err(),"ambiguous_audio_path_association");
    }
    #[test] fn exact_hash_link_can_be_smart_selected_but_exclusion_scope_and_conflicting_images_cannot(){
        let mut r=fixture();let choice=selection(&r,"one").unwrap();assert_eq!(choice["basis"],"exact_historical_audio_hash_artwork_association");assert_eq!(choice["verified_identifier"],false);
        r["objects"][0]["history"]["excluded"]=json!(true);assert!(selection(&r,"one").is_err());r["objects"][0]["history"]["excluded"]=json!(false);
        r["worklist_scope"]["eligible_ids"]=json!([]);assert!(selection(&r,"one").is_err());r["worklist_scope"]["eligible_ids"]=json!(["1"]);
        let mut other=r["local_index"]["entries"][0]["candidates"][0].clone();other["image"]["sha256"]=json!("b".repeat(64));r["local_index"]["entries"][0]["candidates"].as_array_mut().unwrap().push(other);assert!(selection(&r,"one").is_err());
    }
    fn reviewed_local_candidate_fixture(decision:&str)->Value {
        let mut r=fixture();
        r["objects"][0]["protected"]=json!({"manual_rating":{"value":4},"notes":{"value":"保留原备注"},"cues":{"value":[{"position":1.25}]}});
        r["local_index"]["entries"][0]["candidates"][0]["candidate"]["source_id"]=json!("7");
        // history-review saves the full candidate, while history-local-index
        // wraps that same object alongside its image and review_required state.
        let evidence=r["local_index"]["entries"][0]["candidates"][0]["candidate"].clone();
        r["objects"][0]["history"]["candidates"]=json!([evidence.clone()]);
        let row=&r["objects"][0];
        let saved=json!({"object_ref":row["object_ref"],"track_id":row["track_id"],"uuid":row["uuid"],"decision":decision,
            "value":{"statement":"该来源图片候选需保留原复核决定","role":"source_image"},"selection":evidence,"public_preview":null,"protected":row["protected"],
            "eligible":false,"verified_identifier":false,"front_role_verified":false});
        r["objects"][0]["history"]["decision"]=json!(decision);r["objects"][0]["history"]["review"]=saved.clone();
        r["decisions"]=json!([saved.clone()]);r["saved_decisions"]=json!([saved]);r
    }
    #[test] fn explicit_wrong_or_held_source_image_candidate_is_not_automatically_selected(){
        for decision in ["wrong","held"] {
            let mut r=reviewed_local_candidate_fixture(decision);
            let objects=serde_json::to_vec(&r["objects"]).unwrap();let candidates=serde_json::to_vec(&r["local_index"]).unwrap();let decisions=r["saved_decisions"].clone();
            assert!(selection(&r,"one").is_err(),"saved {decision} must prevent choosing the same explicitly reviewed source-image candidate");
            prepare_scan(&mut r).unwrap();assert_eq!(r["automatic_cover"]["ready"],0);assert_eq!(r["automatic_cover"]["needs_review"],1);
            assert_ne!(r["automatic_cover"]["items"][0]["state"],"pending");assert_eq!(r["automatic_cover"]["choices"],json!([]));
            assert_eq!(serde_json::to_vec(&r["objects"]).unwrap(),objects);assert_eq!(serde_json::to_vec(&r["local_index"]).unwrap(),candidates);assert_eq!(r["saved_decisions"],decisions);
        }
    }
    #[test] fn explicit_candidate_rejection_preserves_other_exact_local_choices(){
        for decision in ["wrong","held"] {
            let mut r=reviewed_local_candidate_fixture(decision);let mut other=r["local_index"]["entries"][0]["candidates"][0].clone();
            other["candidate"]["source_id"]=json!("8");r["objects"][0]["history"]["candidates"].as_array_mut().unwrap().push(other["candidate"].clone());r["local_index"]["entries"][0]["candidates"].as_array_mut().unwrap().push(other);
            let original=r["local_index"].clone();let review=r["objects"][0]["history"]["review"].clone();
            assert_eq!(selection(&r,"one").unwrap()["candidate"],1,"a different exact candidate must remain eligible after saved {decision}");
            prepare_scan(&mut r).unwrap();assert_eq!(r["automatic_cover"]["ready"],1);assert_eq!(r["automatic_cover"]["items"][0]["selection"]["candidate"],1);
            assert_eq!(r["local_index"],original);assert_eq!(r["objects"][0]["history"]["review"],review);
        }
    }
    #[test] fn default_unknown_unspecific_and_different_saved_candidates_are_not_blanket_blocked(){
        let mut r=fixture();r["objects"][0]["history"]["decision"]=json!("unknown");prepare_scan(&mut r).unwrap();assert_eq!(r["automatic_cover"]["ready"],1);
        let mut r=reviewed_local_candidate_fixture("unknown");prepare_scan(&mut r).unwrap();assert_eq!(r["automatic_cover"]["ready"],1);
        for decision in ["wrong","held","unknown"] {
            let mut r=reviewed_local_candidate_fixture(decision);r["objects"][0]["history"]["review"]["selection"]=Value::Null;
            r["decisions"]=json!([r["objects"][0]["history"]["review"].clone()]);r["saved_decisions"]=r["decisions"].clone();
            prepare_scan(&mut r).unwrap();assert_eq!(r["automatic_cover"]["ready"],1,"{decision} without a specific selection does not reject every candidate");
            let mut r=reviewed_local_candidate_fixture(decision);r["objects"][0]["history"]["review"]["selection"]["source_id"]=json!("other-record");
            r["decisions"]=json!([r["objects"][0]["history"]["review"].clone()]);r["saved_decisions"]=r["decisions"].clone();
            prepare_scan(&mut r).unwrap();assert_eq!(r["automatic_cover"]["ready"],1,"unproven candidate equality must not blanket block {decision}");
        }
    }
    #[test] fn online_requires_multi_field_evidence_and_unique_artwork_never_title_only(){
        let mut r=fixture();r["objects"][0]["history"]["raw_metadata"]=json!({"seconds":200});let c=&mut r["local_index"]["entries"][0]["candidates"][0];c["candidate"]=json!({"title":"Track (A Remix)","artists":["Artist"],"album":"Album","metadata_support":"strong","assessment":{"recording_name_support":true},"duration_ms":200000});c["online_source"]=json!({"object_ref":"one"});
        assert_eq!(selection(&r,"one").unwrap()["recording_identity"],"unknown");r["objects"][0]["album"]=json!("");assert!(selection(&r,"one").is_err());r["objects"][0]["album"]=json!("Album");
        r["local_index"]["entries"][0]["candidates"][0]["candidate"]["title"]=json!("Track (B Remix)");assert!(selection(&r,"one").is_err());r["local_index"]["entries"][0]["candidates"][0]["candidate"]["title"]=json!("Track (A Remix)");
        r["objects"][0]["history"]["raw_metadata"]["seconds"]=json!(220);assert!(selection(&r,"one").is_err());r["objects"][0]["history"]["raw_metadata"]["seconds"]=json!(200);
        r["local_index"]["entries"][0]["candidates"][0]["candidate"]["metadata_support"]=json!("limited");assert!(selection(&r,"one").is_err());
    }
    #[test] fn changed_scan_is_not_accepted_and_interrupted_copies_are_held_without_replay(){
        let mut r=fixture();prepare_scan(&mut r).unwrap();let before=r["automatic_cover"]["scan_sha256"].clone();r["automatic_cover"]["items"][0]["state"]=json!("applying");prepare_scan(&mut r).unwrap();assert_eq!(r["automatic_cover"]["items"][0]["state"],"held");assert_eq!(r["automatic_cover"]["ready"],0);
        r["local_index"]["entries"][0]["candidates"][0]["image"]["sha256"]=json!("b".repeat(64));prepare_scan(&mut r).unwrap();assert_ne!(before,r["automatic_cover"]["scan_sha256"]);
    }
    #[test] fn missing_library_duration_uses_bound_decoded_samples_but_drift_and_known_conflict_hold(){
        let mut r=fixture();r["objects"][0]["path"]=json!("F:/fixture/one.mp3");let row=&r["objects"][0];
        let proof=json!({"schema":"mixtape.cover-audio-duration.v1","state":"available","source_write":false,"rb_write":false,
            "source":{"path":row["path"],"sha256":row["history"]["audio_snapshot_sha256"]},
            "tool":{"path":"F:/fixture/ffprobe.exe","sha256":"51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b"},
            "decoder":{"path":"F:/fixture/scan/ffmpeg.exe","sha256":"05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740"},
            "probe":{"format":{"format_name":"mp3","duration":"199.97"},"streams":[{"codec_type":"audio","codec_name":"mp3","sample_rate":"44100","channels":2}]},
            "duration_ms":200000,"basis":"full_decoded_sample_count","audio_read_attempts":2,
            "decoded":{"schema":"mixtape.decoded-audio-duration.v1","full_decode":true,"basis":"full_decoded_sample_count",
            "sample_frames":8820000,"sample_rate_hz":44100,"channels":2,"packets":7657,"duration_ms":200000,"framehash_sha256":"a".repeat(64)}});
        let candidate=&mut r["local_index"]["entries"][0]["candidates"][0];
        candidate["candidate"]=json!({"title":"Track (A Remix)","artists":["Artist"],"album":"Album","metadata_support":"strong","assessment":{"recording_name_support":true},"duration_ms":200000});
        candidate["online_source"]=json!({"object_ref":"one","duration_observation":proof});
        assert_eq!(selection(&r,"one").unwrap()["basis"],"high_confidence_metadata_association_recording_unknown");
        let before=binding(&r,&[]).unwrap();
        r["local_index"]["entries"][0]["candidates"][0]["online_source"]["duration_observation"]["decoded"]["sample_frames"]=json!(1);
        assert!(selection(&r,"one").is_err());assert_ne!(before,binding(&r,&[]).unwrap());
        r["local_index"]["entries"][0]["candidates"][0]["online_source"]["duration_observation"]=proof.clone();
        r["file_cover_inspection"]["items"][0]["source_sha256"]=json!("b".repeat(64));assert!(selection(&r,"one").is_err());
        r["file_cover_inspection"]["items"][0]["source_sha256"]=json!("a".repeat(64));
        r["objects"][0]["history"]["raw_metadata"]["seconds"]=json!(220);assert!(selection(&r,"one").is_err());
        r["objects"][0]["history"]["raw_metadata"]["seconds"]=Value::Null;
        r["local_index"]["entries"][0]["candidates"][0]["online_source"].as_object_mut().unwrap().remove("duration_observation");assert!(selection(&r,"one").is_err());
    }
}

#[cfg(test)]
#[path = "cover_auto_real_tests.rs"]
mod real_tests;
