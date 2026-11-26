// SPDX-License-Identifier: GPL-3.0-or-later
//! Saved local tasks are readbacks, never automatic execution instructions.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_identity_cover::public_source::{acquisition, origin};
use std::collections::{BTreeMap, BTreeSet};
const LIMIT: usize = 10_000;
fn checked<T>(
    r: std::result::Result<T, huaidj_identity_cover::public_source::transport::Fault>,
) -> Result<T> {
    r.map_err(|f| format!("处理记录核验未通过：{}:{}", f.reason, f.stage))
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .ok_or_else(|| format!("处理记录资料缺失：{k}"))
}
fn kind(r: &Value) -> Result<&str> {
    match r["adapter_task"].as_str() {
        Some(
            k @ ("convert" | "localcheck" | "filecovers" | "cover" | "audit" | "reviewlist"
            | "organize"),
        ) => Ok(k),
        _ => Err("这份记录不属于当前工具的处理任务".into()),
    }
}
fn compatible(tool: Tool, k: &str) -> bool {
    matches!(
        (tool, k),
        (
            Tool::Prepare,
            "convert" | "localcheck" | "filecovers" | "cover"
        ) | (Tool::Health, "audit" | "reviewlist")
            | (Tool::Organize, "organize")
    )
}
fn session(r: &Value) -> Result<PathBuf> {
    [
        "quality_session",
        "history_session",
        "scan_session",
        "preview",
        "session",
    ]
    .iter()
    .find_map(|k| r[*k].as_str())
    .map(PathBuf::from)
    .ok_or("处理记录没有保存任务位置".into())
}
fn owned(c: &Controller, p: &Path) -> Result<()> {
    data_directory(p)?;
    if p.starts_with(&c.state) && p != c.state {
        return huaidj_audio_prepare::validate_owned_output(&c.state, p);
    }
    huaidj_audio_prepare::validate_owned_output(&c.output, p)
}
fn read(p: &Path) -> Result<Value> {
    let pin = ReadOnlyFile::open(p)?;
    let v = serde_json::from_slice(&pin.raw_limit(32 * 1024 * 1024)?)
        .map_err(|_| "处理记录无法读取")?;
    pin.check()?;
    Ok(v)
}
fn pins(c: &Controller, r: &Value) -> Result<Vec<Value>> {
    let s = session(r)?;
    owned(c, &s)?;
    let mut paths = BTreeSet::new();
    for name in [
        "user-report.json",
        "pending-report.json",
        "preview-receipt.json",
        "execution-receipt.json",
        "scan-receipt.json",
        "scan-finish.json",
        "request.json",
    ] {
        let p = s.join(name);
        if p.is_file() {
            paths.insert(p);
        }
    }
    for field in ["health_result"] {
        if let Some(p) = r[field].as_str() {
            paths.insert(PathBuf::from(p));
        }
    }
    if let Some(p) = r["export_receipt"]["path"].as_str() {
        paths.insert(PathBuf::from(p));
    }
    for field in ["batch_result","conversion_chain"] {if let Some(p)=r[field]["path"].as_str(){paths.insert(PathBuf::from(p));}}
    let mut refs = vec![];
    for item in r["curation_files"].as_array().into_iter().flatten() {
        paths.insert(PathBuf::from(text(item, "path")?));
    }
    for p in paths {
        owned(c, &p)?;
        let f = ReadOnlyFile::open(&p)?;
        refs.push(f.fact());
        f.check()?;
    }
    Ok(refs)
}
fn source_paths(r: &Value, fallback: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = BTreeSet::new();
    for rows in [
        &r["conversion_items"],
        &r["items"],
        &r["objects"],
        &r["outputs"],
        &r["result"]["items"],
    ] {
        for row in rows.as_array().into_iter().flatten() {
            if let Some(p) = row["source"]["path"]
                .as_str()
                .or(row["path"].as_str())
                .or(row["fact"]["path"].as_str())
            {
                out.insert(PathBuf::from(p));
            }
        }
    }
    if out.is_empty() {
        out.extend(fallback.iter().cloned());
    }
    out.into_iter().collect()
}
fn key_refs(c: &Controller, r: &Value) -> Result<Value> {
    if r["adapter_task"]=="convert" && r["conversion_key_inputs"].is_object(){return Ok(r["conversion_key_inputs"].clone());}
    let s = session(r)?;
    if s.join("scan-receipt.json").is_file() {
        let receipt = read(&s.join("scan-receipt.json"))?;
        let q = read(Path::new(text(&receipt, "request")?))?;
        let mut keys = json!({"key_file":null,"key_database":null});
        for field in ["key_file", "key_database"] {
            if let Some(p) = q[field].as_str() {
                keys[field] = ReadOnlyFile::open(Path::new(p))?.fact();
            }
        }
        return Ok(keys);
    }
    if r["adapter_task"] == "filecovers" && r["cover_preparation"].is_null() {
        let q = read(&s.join("request.json"))?;
        return Ok(q["key_inputs"].clone());
    }
    Ok(provided_keys::facts(c.provided_key.as_ref()))
}
fn cover_library_context(r:&Value,library:Option<&Value>)->Option<Value> {
    let q=library?;
    if !(r["adapter_task"]=="cover"||r["source_mode"]=="library"&&matches!(r["adapter_task"].as_str(),Some("localcheck"|"audit"))) || q["database_sha256"]!=r["adapter_database_sha256"] || library_workflows::ids(&q["worklist_scope"])!=library_workflows::report_ids(r) || q["inventory"]!=r["inventory"] {return None;}
    for key in ["rekordbox_session","rekordbox_session_sha256","database_sha256","inventory_sha256","inventory"] {q[key].as_str()?;}
    Some(json!({"run":q["rekordbox_session"],"session_sha256":q["rekordbox_session_sha256"],"database_sha256":q["database_sha256"],"inventory_sha256":q["inventory_sha256"],"inventory":q["inventory"],"playlist_id":r["adapter_playlist_id"],"playlist_ids":library_workflows::report_ids(r)}))
}
fn context_from_scope(c:&Controller,doc:&Value)->Result<Value> {
    let r=&doc["report"];
    if doc["library_context"].is_object(){Ok(doc["library_context"].clone())}else{
        // Older records already name their protected local metadata scope.
        // Verify it through the existing backend rather than discover a live DB.
        let origin=Path::new(text(r,"rekordbox_origin_session")?);owned(c,origin)?;
        let saved=read(&origin.join("user-report.json"))?;
        if saved["rekordbox_session"]!=json!(origin){return Err("保存的歌单上下文已变化，原记录保留".into());}
        cover_library_context(r,Some(&saved)).ok_or("保存的歌单上下文不一致，原记录保留".into())
    }
}
fn matches_copy_scope(scope:&Value,copy:&Value)->bool {
    let selected=&copy["selected_cover"];
    scope["adapter_task"]=="cover" && library_workflows::report_ids(scope)==library_workflows::report_ids(copy)
        && scope["adapter_database_sha256"].is_string() && scope["inventory"].is_string()
        && selected["database_source"].is_object()
        && selected["object_ref"]==selected["database_target"]["object_ref"]
        && selected["track_id"]==selected["database_target"]["track_id"]
        && selected["uuid"]==selected["database_target"]["uuid"]
        && scope["objects"].as_array().is_some_and(|rows|rows.iter().any(|row|row==&selected["database_target"]))
        && scope["local_index"]["entries"].as_array().is_some_and(|rows|rows.iter().any(|row|
            row["object_ref"]==selected["object_ref"] && row["candidates"].as_array().is_some_and(|items|items.iter().any(|item|
                item["database_source"]==selected["database_source"] && item["candidate"]==selected["candidate"]
                && item["image"]["path"]==selected["image"]["path"] && item["image"]["sha256"]==selected["image"]["sha256"])) ))
}
fn legacy_copy_scope(c:&Controller,copy:&Value)->Result<Value> {
    let records=dirs(&c.state.join("最近处理"))?;
    if records.len()>LIMIT{return Err("保存记录过多，原预览保留".into());}
    for dir in records.into_iter().rev() {
        let id=dir.file_name().unwrap().to_string_lossy();
        let Ok(doc)=load(c,&id) else {continue;};
        if matches_copy_scope(&doc["report"],copy) {
            verify(c,&doc)?;
            return Ok(doc);
        }
    }
    Err("旧封面预览缺少已核验的原歌单关联，原文件和预览保留".into())
}
fn restore_cover_library(c:&mut Controller,doc:&Value,emit:&dyn Fn(Value))->Result<()> {
    let original=&doc["report"];
    let database_copy=original["selected_cover"]["database_source"].is_object();
    let quality=original["source_mode"]=="library"&&matches!(original["adapter_task"].as_str(),Some("localcheck"|"audit"));
    if c.library.is_some() || !quality&&(original["adapter_task"]!="cover" || (!original["local_index"].is_object() && !database_copy)){return Ok(());}
    let mut r=original.clone();
    let context=if database_copy && (!r["adapter_database_sha256"].is_string() || !r["inventory"].is_string()) {
        // Old signed copies omitted the scope. Recover only the exact image,
        // target and playlist from another verified record in this owned root.
        // Retain both records unchanged on disk; never search a live library.
        let source=legacy_copy_scope(c,&r)?;
        cover_copy::retain_scope(&mut r,&source["report"]);
        context_from_scope(c,&source)?
    }else{context_from_scope(c,doc)?};
    if context["database_sha256"]!=r["adapter_database_sha256"] || library_workflows::ids(&context)!=library_workflows::report_ids(&r) || context["inventory"]!=r["inventory"] {return Err("保存的封面与歌单范围不一致，原记录保留".into());}
    let run=Path::new(text(&context,"run")?);owned(c,run)?;
    let root=c.job(&c.state.join("发现记录"))?;
    let mut q=c.call("status",&root,&["--run".into(),run.to_string_lossy().into_owned(),"--session-sha".into(),text(&context,"session_sha256")?.into()],emit)?;
    if q["database_sha256"]!=context["database_sha256"] || q["inventory_sha256"]!=context["inventory_sha256"] || q["inventory"]!=context["inventory"] || library_workflows::ids(&q["worklist_scope"])!=library_workflows::ids(&context) {return Err("保存的歌单资料未通过核对，原记录保留".into());}
    q["saved_library_context"]=json!(true);c.library=Some(q);
    if database_copy {
        if let Err(error)=database_covers::verify(c,&r["selected_cover"]["database_target"],&r["selected_cover"]) {c.library=None;return Err(error);}
    }
    c.last=Some(r);Ok(())
}
fn write(c: &Controller, r: &Value, files: Vec<PathBuf>, imported: bool) -> Result<()> {
    let k = kind(r)?;
    if !compatible(c.tool, k) {
        return Ok(());
    }
    let refs = pins(c, r)?;
    let s = session(r)?;
    let folder = c.state.join("最近处理");
    data_directory(&folder)?;
    let dir = c.job(&folder)?;
    let backend = ReadOnlyFile::open(&c.backend)?;
    let mut v = json!({"schema":"mixtape.dj-recent-task.v1","owned_workdir":c.state,"session":dir,"task_session":s,
        "tool":c.tool,"report":r,"files":files,"output_base":c.output,"backend":backend.fact(),"pins":refs,
        "key_inputs":key_refs(c,r)?,"saved_at":SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e|e.to_string())?.as_secs(),
        "imported_legacy":imported,"library_context":cover_library_context(r,c.library.as_ref()),"automatic_apply":false,"source_write":false,"rb_write":false});
    checked(origin::seal_recent_task(&c.state, &dir, &mut v))?;
    checked(acquisition::save(&dir.join("record.tmp"), &v))?;
    fs::rename(dir.join("record.tmp"), dir.join("record.json")).map_err(|e| e.to_string())?;
    backend.check()?;
    Ok(())
}
pub(super) fn checkpoint(c: &Controller) -> Result<()> {
    let Some(r) = &c.last else {
        return Ok(());
    };
    if kind(r).is_err() {
        return Ok(());
    }
    write(c, r, source_paths(r, &c.files), false)
}
// Only user-started library scans consult this cache. Signed saved reports
// retain their original scope/tool binding; the scanner revalidates each file.
pub(super) fn quality_cache(c:&Controller)->Result<Option<PathBuf>> {
    let Some(library)=c.library.as_ref() else {return Ok(None);};
    let matching=|r:&Value|r["source_mode"]=="library"&&matches!(r["adapter_task"].as_str(),Some("localcheck"|"audit"))
        && r["adapter_database_sha256"]==library["database_sha256"]&&r["inventory"]==library["inventory"]&&r["health_result"].is_string();
    let checked=|r:&Value|->Result<PathBuf>{let p=PathBuf::from(text(r,"health_result")?);owned(c,&p)?;let pin=ReadOnlyFile::open(&p)?;
        let v=pin.json()?;if v["schema"]!="mixtape.health-scan-result.v1"||v["tools_sha256"]!=r["result"]["tools_sha256"]||v["items"]!=r["result"]["items"] {return Err("保存的音质缓存已变化，请核对原记录".into());}pin.check()?;Ok(p)};
    if let Some(r)=c.last.as_ref().filter(|r|matching(r)){return checked(r).map(Some);}
    for dir in dirs(&c.state.join("最近处理"))?.into_iter().rev(){
        let id=dir.file_name().unwrap().to_string_lossy();let Ok(doc)=load(c,&id) else {continue;};let r=&doc["report"];
        if matching(r){let p=checked(r)?;let pin=fact_for_cache(&p)?;
            if !doc["pins"].as_array().is_some_and(|a|a.iter().any(|f|f["path"]==pin["path"]&&f["sha256"]==pin["sha256"])){return Err("音质缓存未绑定原保存记录".into());}return Ok(Some(p));}
    }Ok(None)
}
fn fact_for_cache(p:&Path)->Result<Value>{let pin=ReadOnlyFile::open(p)?;pin.check()?;Ok(pin.fact())}

// A cache supplies retained measurements to a new current-selection scan.
// It never restores an old selection, task, library, keys or execution authority.
pub(super) struct LocalQualityCache {
    pub(super) path: PathBuf,
    pins: Vec<ReadOnlyFile>,
    state: PathBuf,
    record_dir: PathBuf,
    record: Value,
}
impl LocalQualityCache {
    pub(super) fn check(&self) -> Result<()> {
        for pin in &self.pins { pin.check()?; }
        checked(origin::verify_recent_task(&self.state,&self.record_dir,&self.record))
    }
}
fn local_quality_cache_ordinary(path:&Path) -> bool {
    path.is_absolute() && path.extension().and_then(|v|v.to_str()).is_some_and(|v|matches!(v.to_ascii_lowercase().as_str(),
        "wav"|"flac"|"mp3"|"m4a"|"aac"|"aif"|"aiff"|"ogg"|"opus"|"wma"|"wv"|"caf"|"ape"))
}
fn local_quality_cache_eligible(doc:&Value,selected:&[PathBuf],backend_sha:&str,application_version:&str) -> bool {
    let r=&doc["report"];let v=&r["result"];
    if doc["schema"]!="mixtape.dj-recent-task.v1" || doc["tool"]!="prepare"
        || !["imported_legacy","automatic_apply","source_write","rb_write"].iter().all(|k|doc[*k].as_bool()==Some(false))
        || !doc["library_context"].is_null() || doc["backend"]["sha256"].as_str()!=Some(backend_sha)
        || !completed_native_quality_readonly_eligible(doc) || !r["source_mode"].is_null()
        || r["exit_code"].as_i64()!=Some(0) || r["adapter_exit_code"].as_i64()!=Some(0)
        || v["version"].as_str()!=Some(application_version) || v["analysis_version"]!="spectrum.1" || v["cache_contract_version"]!="quality-cache.2"
        || v["exit_code"].as_i64()!=Some(0) || v["purchase"].as_bool()!=Some(false) || v["source_authenticity"]!="unknown"
        || !v.get("cache_only").is_none_or(|v|v.as_bool()==Some(false)) || !library_history_sha(&v["tools_sha256"]) || !library_history_sha(&v["request_sha256"])
        || selected.is_empty() || selected.len()>LIMIT {return false;}
    let Some(evidence)=doc["pins"].as_array().filter(|p|!p.is_empty()&&p.len()<=LIMIT) else{return false;};let mut evidence_paths=BTreeSet::new();
    if evidence.iter().any(|f|!f["path"].as_str().is_some_and(|p|evidence_paths.insert(p)) || !library_history_sha(&f["sha256"]) || f["bytes"].as_u64().is_none() || !f["file_id"].is_string()) {return false;}
    let current:BTreeSet<_>=selected.iter().map(|p|p.display().to_string()).collect();
    if current.len()!=selected.len() || selected.iter().any(|p|huaidj_conversion_outcome::validate_local_path(p).is_err()) {return false;}
    let Some(requested)=v["requested_paths"].as_array() else{return false;};let Some(items)=v["items"].as_array() else{return false;};
    let Some(objects)=r["objects"].as_array() else{return false;};let Some(files)=doc["files"].as_array() else{return false;};
    let paths:Option<BTreeSet<_>>=requested.iter().map(Value::as_str).collect();let Some(paths)=paths else{return false;};
    let saved:Option<BTreeSet<_>>=files.iter().map(Value::as_str).collect();
    if paths.is_empty() || paths.len()!=requested.len() || paths.len()!=items.len() || paths.len()!=objects.len()
        || saved.as_ref()!=Some(&paths) || files.len()!=paths.len() || !v.get("source_access_holds").is_none_or(|v|v.as_array().is_some_and(Vec::is_empty)) {return false;}
    let mut seen=BTreeSet::new();let mut reused=0u64;let mut overlap=false;
    for item in items {
        let Some(path)=item["fact"]["path"].as_str() else{return false;};
        if !paths.contains(path) || !seen.insert(path) || !local_quality_cache_ordinary(Path::new(path))
            || !library_history_sha(&item["fact"]["sha256"]) || item["fact"]["bytes"].as_u64().is_none() || !item["fact"]["file_id"].is_string()
            || !item["decoded_source"].is_null() || !item["unpack_error"].is_null() || item["scan"]["status"]!="success"
            || item["scan"]["path"]!=item["fact"]["path"] || item["scan"]["observed_sha256"]!=item["fact"]["sha256"] || item["scan"]["observed_size_bytes"]!=item["fact"]["bytes"]
            || !matches!(item["spectrum"]["state"].as_str(),Some("measured"|"silent"|"insufficient_samples"))
            || !item["taste_rating"].is_null() || item["quality"]["source_authenticity"]!="unknown"
            || ["scan_report","precision_probe","spectrum_process","spectrum_source"].iter().any(|k|!item[*k]["path"].is_string() || !library_history_sha(&item[*k]["sha256"])) {return false;}
        match item["cache_reused"].as_bool(){Some(true)=>reused+=1,Some(false)=>{},None=>return false,}
        let Some(object)=objects.iter().find(|o|o["path"]==item["fact"]["path"]) else{return false;};
        if ["fact","scan","spectrum","quality"].iter().any(|k|object[*k]!=item[*k]) {return false;}
        overlap|=current.contains(path);
    }
    seen==paths && overlap && v["cache_reused"].as_u64()==Some(reused) && v["fresh_scanner_batches"].as_u64().is_some()
}
fn local_quality_cache_path_key(path:&Path)->String {path.to_string_lossy().replace('/',"\\").to_lowercase()}
fn local_quality_cache_pin(c:&Controller,path:&Path,sha:&Value,pins:&mut Vec<ReadOnlyFile>,blocked:&BTreeSet<String>,owned_only:bool)->Result<usize> {
    if blocked.contains(&local_quality_cache_path_key(path)) {return Err("缓存证据不能重读未选中的原音乐".into());}
    if !library_history_sha(sha) {return Err("缓存证据哈希缺失".into());}
    if owned_only {owned(c,path)?;}
    if let Some(index)=pins.iter().position(|p|Path::new(p.fact()["path"].as_str().unwrap())==path) {
        if pins[index].fact()["sha256"]!=*sha {return Err("缓存证据引用不一致".into());}return Ok(index);
    }
    let pin=ReadOnlyFile::open(path)?;if pin.fact()["sha256"]!=*sha {return Err("缓存证据内容已变化".into());}pin.check()?;pins.push(pin);Ok(pins.len()-1)
}
fn local_quality_cache_document(c:&Controller,reference:&Value,pins:&mut Vec<ReadOnlyFile>,blocked:&BTreeSet<String>)->Result<Value> {
    let index=local_quality_cache_pin(c,Path::new(text(reference,"path")?),&reference["sha256"],pins,blocked,true)?;
    serde_json::from_slice(&pins[index].raw_limit(32*1024*1024)?).map_err(|_|"缓存证据无法读取".into())
}
fn local_quality_cache_precision_arguments(source:&Value)->Value {json!(["-v","error","-show_streams","-of","json",source])}
fn local_quality_cache_process_matches(process:&Value,tool:&Value,source:&Value,expected_argv:Option<&Value>)->bool {
    process["executable"]==tool["path"] && process["exit"].as_i64()==Some(0) && process["reaped"].as_bool()==Some(true) && process["terminated"].as_bool()==Some(false)
        && expected_argv.map_or_else(||process["argv"].as_array().is_some_and(|a|a.contains(source)),|argv|process["argv"]==*argv)
}
fn local_quality_cache_process(c:&Controller,reference:&Value,tool:&Value,source:&Value,expected_argv:Option<&Value>,pins:&mut Vec<ReadOnlyFile>,blocked:&BTreeSet<String>)->Result<Value> {
    let process=local_quality_cache_document(c,reference,pins,blocked)?;
    if !local_quality_cache_process_matches(&process,tool,source,expected_argv) {return Err("缓存测量进程的关联已变化".into());}
    let parent=Path::new(text(reference,"path")?).parent().ok_or("缓存进程位置缺失")?;
    for (name,field) in [("scan.stdout","stdout_sha256"),("scan.stderr","stderr_sha256")] {
        local_quality_cache_pin(c,&parent.join(name),&process[field],pins,blocked,true)?;
    }Ok(process)
}
fn local_quality_cache_tools_match(tools:&Value,template:&Value)->bool {
    tools["schema"]=="mixtape.audio-prepare-tools.v2" && template["schema"]==tools["schema"]
        && ["conversion_ffmpeg","scanner","scanner_manifest","scan_ffmpeg","scan_ffprobe"].iter().all(|k| {
            let Some(relative)=template[*k]["path"].as_str().map(Path::new) else{return false;};
            !relative.is_absolute() && relative.components().all(|p|matches!(p,std::path::Component::Normal(_)))
                && library_history_sha(&tools[*k]["sha256"]) && tools[*k]["sha256"]==template[*k]["sha256"]
        })
}
fn local_quality_cache_scanner_version(manifest:&Value,scanner_fact:&Value,expected_sha:&Value)->Result<String> {
    if manifest["schema"]!="urn:mixtape:audio-check:package:1" || manifest["exe_sha256"]!=*expected_sha
        || scanner_fact["sha256"]!=*expected_sha || manifest["exe_size_bytes"].as_u64()!=scanner_fact["bytes"].as_u64()
        || scanner_fact["bytes"].as_u64().is_none() {return Err("当前扫描清单与已核验工具不一致".into());}
    let version=text(manifest,"version")?;if version.trim().is_empty() || version.len()>160 {return Err("当前扫描版本缺失".into());}Ok(version.into())
}
fn local_quality_cache_record(c:&Controller,dir:&Path,doc:Value,record_pin:ReadOnlyFile,selected:&[PathBuf])->Result<LocalQualityCache> {
    let r=&doc["report"];let v=&r["result"];let path=PathBuf::from(text(r,"health_result")?);let scan=session(r)?;
    if doc["task_session"]!=json!(scan) {return Err("保存的检测与任务关联已变化".into());}
    let blocked:BTreeSet<_>=v["requested_paths"].as_array().ok_or("旧检测范围缺失")?.iter().map(|p|p.as_str().map(|p|local_quality_cache_path_key(Path::new(p))).ok_or("旧检测路径缺失".into())).collect::<Result<_>>()?;
    let current:BTreeSet<_>=selected.iter().map(|p|p.display().to_string()).collect();let mut pins=vec![record_pin];let mut bound=false;
    for reference in doc["pins"].as_array().ok_or("保存的检测未绑定证据")? {
        let p=Path::new(text(reference,"path")?);let index=local_quality_cache_pin(c,p,&reference["sha256"],&mut pins,&blocked,true)?;
        if pins[index].fact()!=*reference {return Err("保存的检测证据已变化".into());}if p==path {bound=true;}
    }
    if !bound {return Err("检测缓存未绑定原签名记录".into());}
    let cache_index=pins.iter().position(|p|Path::new(p.fact()["path"].as_str().unwrap())==path).ok_or("检测缓存缺失")?;
    let cache:Value=serde_json::from_slice(&pins[cache_index].scan_aggregate_bytes()?).map_err(|_|"检测缓存无法读取")?;
    if cache!=*v {return Err("检测缓存与原记录不一致".into());}
    let receipt_index=pins.iter().position(|p|Path::new(p.fact()["path"].as_str().unwrap())==scan.join("scan-receipt.json")).ok_or("检测缓存未绑定原请求")?;
    let receipt:Value=serde_json::from_slice(&pins[receipt_index].raw_limit(32*1024*1024)?).map_err(|_|"原检测请求无法读取")?;
    if receipt["schema"]!="mixtape.selected-scan-session.v1" || receipt["session"]!=json!(scan) || receipt["request_sha256"]!=v["request_sha256"] || receipt["tools_sha256"]!=v["tools_sha256"] {return Err("原检测请求或工具关联已变化".into());}
    let request=local_quality_cache_document(c,&json!({"path":receipt["request"],"sha256":receipt["request_sha256"]}),&mut pins,&blocked)?;
    let requested:Option<BTreeSet<_>>=v["requested_paths"].as_array().ok_or("原检测范围缺失")?.iter().map(Value::as_str).collect();
    let sources=request["sources"].as_array().ok_or("原检测来源缺失")?;let request_scope:Option<BTreeSet<_>>=sources.iter().map(Value::as_str).collect();
    if request["schema"]!="mixtape.health-scan-request.v1" || request_scope!=requested || request_scope.as_ref().is_none_or(|p|p.len()!=sources.len())
        || request["owned_workdir"]!=receipt["owned_workdir"] || request["owned_workdir"]!=v["owned_workdir"]
        || !request["roots"].as_array().is_some_and(Vec::is_empty) {return Err("原检测范围或工具引用已变化".into());}
    let finish_index=pins.iter().position(|p|Path::new(p.fact()["path"].as_str().unwrap())==scan.join("scan-finish.json")).ok_or("原检测完成凭据缺失")?;
    let finish:Value=serde_json::from_slice(&pins[finish_index].raw_limit(32*1024*1024)?).map_err(|_|"原检测完成凭据无法读取")?;
    if finish["health_sha256"]!=pins[cache_index].fact()["sha256"] {return Err("原检测结果完成关联已变化".into());}
    let execution=local_quality_cache_document(c,&json!({"path":scan.join("execution.json"),"sha256":finish["execution_sha256"]}),&mut pins,&blocked)?;
    if execution!=*v {return Err("原检测终态与签名结果不一致".into());}
    let tools=local_quality_cache_document(c,&json!({"path":receipt["tools"],"sha256":receipt["tools_sha256"]}),&mut pins,&blocked)?;
    let runtime=c.backend.parent().ok_or("当前工具位置缺失")?;let template_pin=ReadOnlyFile::open(&runtime.join("tool-template.json"))?;
    let template:Value=serde_json::from_slice(&template_pin.raw_limit(64*1024)?).map_err(|_|"当前测量工具配置无法读取")?;
    if !local_quality_cache_tools_match(&tools,&template) {return Err("缓存测量工具协议或版本已变化".into());}
    for name in ["conversion_ffmpeg","scanner","scanner_manifest","scan_ffmpeg","scan_ffprobe"] {
        let relative=Path::new(text(&template[name],"path")?);
        if relative.is_absolute() || !relative.components().all(|p|matches!(p,std::path::Component::Normal(_))) || tools[name]["sha256"]!=template[name]["sha256"] {return Err("缓存测量工具版本已变化".into());}
        local_quality_cache_pin(c,&runtime.join(relative),&template[name]["sha256"],&mut pins,&blocked,false)?;
        local_quality_cache_pin(c,Path::new(text(&tools[name],"path")?),&tools[name]["sha256"],&mut pins,&blocked,false)?;
    }pins.push(template_pin);
    // The actual current backend's signed tool binding is authoritative here.
    // A frontend/test host can be built against a different scanner pair; that
    // host build must not replace the exact execution backend's trust context.
    let scanner_path=Path::new(text(&tools["scanner"],"path")?);let manifest_path=Path::new(text(&tools["scanner_manifest"],"path")?);
    let scanner_index=pins.iter().position(|p|Path::new(p.fact()["path"].as_str().unwrap())==scanner_path).ok_or("当前扫描工具凭据缺失")?;
    let manifest_index=pins.iter().position(|p|Path::new(p.fact()["path"].as_str().unwrap())==manifest_path).ok_or("当前扫描清单凭据缺失")?;
    let scanner_manifest:Value=serde_json::from_slice(&pins[manifest_index].raw_limit(64*1024)?).map_err(|_|"当前扫描清单无法读取")?;
    let scanner_version=local_quality_cache_scanner_version(&scanner_manifest,&pins[scanner_index].fact(),&tools["scanner"]["sha256"])?;
    for item in v["items"].as_array().ok_or("缓存测量项缺失")?.iter().filter(|i|i["fact"]["path"].as_str().is_some_and(|p|current.contains(p))) {
        let report=local_quality_cache_document(c,&item["scan_report"],&mut pins,&blocked)?;
        if report["schema"]!="urn:mixtape:audio-check:report:1" || report["build"]["sha256"]!=tools["scanner"]["sha256"] || report["package"]["sha256"]!=tools["scanner_manifest"]["sha256"]
            || report["build"]["version"]!=scanner_version.as_str() || report["package"]["version"]!=scanner_version.as_str() || !report["items"].as_array().is_some_and(|a|a.contains(&item["scan"])) {return Err("缓存扫描证据关联已变化".into());}
        let probe=local_quality_cache_document(c,&item["precision_probe"],&mut pins,&blocked)?;
        if probe["schema"]!="mixtape.precision-probe.v1" || probe["source_fact"]!=item["fact"] || probe["tool_sha256"]!=tools["scan_ffprobe"]["sha256"] {return Err("缓存技术属性证据已变化".into());}
        let probe_parent=Path::new(text(&item["precision_probe"],"path")?).parent().ok_or("缓存属性证据位置缺失")?;
        let process_path=probe_parent.join("scan.process.json");if blocked.contains(&local_quality_cache_path_key(&process_path)){return Err("缓存证据不能重读原音乐".into());}
        let process_pin=ReadOnlyFile::open(&process_path)?;let process_reference=json!({"path":process_path,"sha256":process_pin.fact()["sha256"]});pins.push(process_pin);
        let probe_arguments=local_quality_cache_precision_arguments(&item["fact"]["path"]);
        local_quality_cache_process(c,&process_reference,&tools["scan_ffprobe"],&item["fact"]["path"],Some(&probe_arguments),&mut pins,&blocked)?;
        let stdout=ReadOnlyFile::open(&probe_parent.join("scan.stdout"))?;let parsed:Value=serde_json::from_slice(&stdout.raw_limit(32*1024*1024)?).map_err(|_|"缓存属性输出无法读取")?;
        if parsed!=probe["probe"] {return Err("缓存属性输出与声明不一致".into());}pins.push(stdout);
        let pcm_path=Path::new(text(&item["spectrum_source"],"path")?);let pcm_index=local_quality_cache_pin(c,pcm_path,&item["spectrum_source"]["sha256"],&mut pins,&blocked,true)?;
        let bytes=pins[pcm_index].fact()["bytes"].as_u64().ok_or("缓存频谱长度缺失")?;if bytes%4!=0 || bytes>44100*60*4 {return Err("缓存频谱长度不支持".into());}
        if Path::new(text(&item["spectrum_process"],"path")?)!=pcm_path.parent().ok_or("缓存频谱位置缺失")?.join("scan.process.json") {return Err("缓存频谱进程引用已变化".into());}
        local_quality_cache_process(c,&item["spectrum_process"],&tools["scan_ffmpeg"],&item["fact"]["path"],None,&mut pins,&blocked)?;
    }
    let cache=LocalQualityCache{path,pins,state:c.state.clone(),record_dir:dir.to_owned(),record:doc};cache.check()?;Ok(cache)
}
pub(super) fn local_quality_cache(c:&Controller,selected:&[PathBuf])->Result<Option<LocalQualityCache>> {
    if !matches!(c.tool,Tool::Prepare) || selected.is_empty(){return Ok(None);}
    let Ok(records)=dirs(&c.state.join("最近处理")) else{return Ok(None);};if records.is_empty(){return Ok(None);}
    let Ok(backend)=ReadOnlyFile::open(&c.backend) else{return Ok(None);};let backend_fact=backend.fact();
    let (code,version)=huaidj_audio_prepare::cli(&["--version".into(),"--json".into()]);
    let Some(application_version)=version["version"].as_str().filter(|_|code==0&&version["schema"]=="mixtape.prepare-version.v1") else{return Ok(None);};
    for dir in records.into_iter().rev() {
        let Some(id)=dir.file_name().and_then(|s|s.to_str()) else{continue;};let Ok(record_pin)=ReadOnlyFile::open(&dir.join("record.json")) else{continue;};
        let Ok(doc)=load(c,id) else{continue;};
        if !local_quality_cache_eligible(&doc,selected,text(&backend_fact,"sha256")?,application_version){continue;}
        if let Ok(mut cache)=local_quality_cache_record(c,&dir,doc,record_pin,selected) {backend.check()?;cache.pins.push(backend);cache.check()?;return Ok(Some(cache));}
    }Ok(None)
}
pub(super) fn prior_restore(c: &Controller, database: &Path) -> Result<Option<(Value,Value)>> {
    for dir in dirs(&c.state.join("最近处理"))?.into_iter().rev() {
        let id=dir.file_name().unwrap().to_string_lossy();
        let Ok(doc)=load(c,&id) else {continue;};
        let r=&doc["report"];
        if r["organization_stage"]!="restored" {continue;}
        let result_path=Path::new(r["restored_result"]["path"].as_str().ok_or("旧恢复记录无效")?);
        owned(c,result_path)?;
        let result=read(result_path)?;
        if result["database"].as_str()!=database.to_str(){continue;}
        verify(c,&doc)?;curation::check_saved(c,r)?;
        return Ok(Some((r.clone(),ReadOnlyFile::open(&dir.join("record.json"))?.fact())));
    }
    Ok(None)
}
pub(super) fn activate_conversion(c:&mut Controller)->Result<()> {
    let Some(report)=c.last.as_ref() else{return Ok(());};
    if report["adapter_task"]!="convert" || report["conversion_retryable"]!=true{return Ok(());}
    for dir in dirs(&c.state.join("最近处理"))?.into_iter().rev(){
        let id=dir.file_name().unwrap().to_string_lossy().into_owned();
        if let Ok(v)=load(c,&id){if v["report"]["batch_result"]==report["batch_result"] {
            c.reopened_task=Some(id.clone());c.last.as_mut().unwrap()["recent_opened"]=json!({"id":id,"verified":true,"continuation":"convert_incomplete","automatic_processing":false});return Ok(());
        }}
    }
    Err("未完成转换的保存记录尚未核验，已有文件保留".into())
}
fn dirs(folder: &Path) -> Result<Vec<PathBuf>> {
    if !folder.exists() {
        return Ok(vec![]);
    }
    data_directory(folder)?;
    let mut paths = vec![];
    for (at, e) in fs::read_dir(folder).map_err(|e| e.to_string())?.enumerate() {
        if at == LIMIT {
            return Err("处理记录过多，现有数据保留，请核实保存位置".into());
        }
        let e = e.map_err(|e| e.to_string())?;
        let p = e.path();
        data_directory(&p)?;
        if e.file_type().map_err(|e| e.to_string())?.is_dir() {
            paths.push(p);
        }
    }
    paths.sort();
    Ok(paths)
}
fn load(c: &Controller, id: &str) -> Result<Value> {
    if !id.starts_with("task-")
        || id.len() > 100
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("处理记录选择已变化".into());
    }
    let dir = c.state.join("最近处理").join(id);
    huaidj_audio_prepare::validate_owned_output(&c.state, &dir)?;
    let v = read(&dir.join("record.json"))?;
    checked(origin::verify_recent_task(&c.state, &dir, &v))?;
    if v["tool"] != json!(c.tool) || !compatible(c.tool, kind(&v["report"])?) {
        return Err("请在对应的 坏DJ工具箱 工具中打开这份记录".into());
    }
    Ok(v)
}
// Completed local file checks can expose authenticated historical evidence.
// Library/audit and processing records retain the strict historical backend gate.
fn completed_quality_readonly_eligible(report:&Value)->bool {
    report["schema"]=="mixtape.guided-user-report.v1" && report["adapter_task"]=="localcheck"
        && matches!(report["status"].as_str(),Some("completed"|"verified"))
        && report["source_write"].as_bool()==Some(false) && report["rb_write"].as_bool()==Some(false)
        && ["automatic_apply","original_library_write"].iter().all(|key|report.get(*key).is_none_or(|v|v.as_bool()==Some(false)))
        && report["source_mode"]!="library" && report["quality_session"].is_null() && report["inventory"].is_null()
        && report["adapter_database_sha256"].is_null() && report["preview_sha256"].is_null()
        && report["automatic_cover"].is_null() && report["outputs"].is_null()
        && report["result"]["schema"]=="mixtape.health-scan-result.v1" && report["result"]["status"]=="completed"
        && report["result"]["source_write"].as_bool()==Some(false) && report["result"]["rb_write"].as_bool()==Some(false)
        && report["result"]["items"].as_array().is_some_and(|v|!v.is_empty() && v.len()<=LIMIT)
        && report["result"]["requested_paths"].as_array().is_some_and(|v|!v.is_empty() && v.len()<=LIMIT && v.iter().all(Value::is_string))
        && continuation(report).is_none()
}
fn completed_native_quality_readonly_eligible(doc:&Value)->bool {
    // Legacy imports authenticate archived bytes, not the measurement issuer.
    doc["imported_legacy"].as_bool()==Some(false) && doc["library_context"].is_null()
        && completed_quality_readonly_eligible(&doc["report"])
}
fn library_history_require(ok: bool, reason: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(format!("历史曲库检测资料核验未通过：{reason}；原记录保留")) }
}
fn library_history_sha(value: &Value) -> bool {
    value.as_str().is_some_and(|s|s.len()==64 && s.bytes().all(|b|b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}
fn completed_native_library_quality_readonly_eligible(doc: &Value) -> bool {
    let r=&doc["report"];
    let native_task=(doc["tool"]==json!(Tool::Health) && r["adapter_task"]=="audit")
        || (doc["tool"]==json!(Tool::Prepare) && r["adapter_task"]=="localcheck");
    native_task && doc["imported_legacy"].as_bool()==Some(false)
        && ["source_write","rb_write","automatic_apply"].iter().all(|f|doc[*f].as_bool()==Some(false))
        && r["schema"]=="mixtape.guided-user-report.v1" && r["source_mode"]=="library" && r["status"]=="selected_quality_result"
        && r["execution_status"]=="completed" && r["exit_code"].as_i64()==Some(0)
        && r["overall_complete"].as_bool()==Some(false) && r["production_accepted"].as_bool()==Some(false)
        && r["scope_execution"]["audio_started"].as_bool()==Some(true) && r["scope_execution"]["whole_library_complete"].as_bool()==Some(false)
        && r["quality_session"].is_string() && r["inventory"].is_string() && library_history_sha(&r["adapter_database_sha256"])
        && r["worklist_scope"]["schema"]=="mixtape.library-worklist-scope.v1"
        && ["source_write","rb_write"].iter().all(|f|r[*f].as_bool()==Some(false) && r["result"][*f].as_bool()==Some(false))
        && ["automatic_apply","original_library_write"].iter().all(|f|r.get(*f).is_none_or(|v|v.as_bool()==Some(false)))
        && ["automatic_cover","outputs","preview_sha256"].iter().all(|f|r[*f].is_null()) && continuation(r).is_none()
        && r["result"]["schema"]=="mixtape.health-scan-result.v1" && r["result"]["status"]=="completed" && r["result"]["exit_code"].as_i64()==Some(0)
        && ["items","requested_paths"].iter().all(|f|r["result"][*f].as_array().is_some_and(|a|!a.is_empty() && a.len()<=LIMIT))
        && doc["library_context"].is_object() && doc["library_context"]["run"].is_string()
        && doc["library_context"]["inventory"]==r["inventory"] && doc["library_context"]["database_sha256"]==r["adapter_database_sha256"]
        && ["session_sha256","inventory_sha256"].iter().all(|f|library_history_sha(&doc["library_context"][*f]))
}
fn library_history_rows(inventory: &huaidj_library_inventory::Inventory) -> Vec<Value> {
    inventory.objects.iter().map(|object| {
        let i=&object.input;let p=&i.library_protected;
        json!({"object_ref":i.object_ref,"track_id":i.historical_track_id,"uuid":i.historical_uuid,"path":i.canonical_file_path,
            "title":p.title.value,"artist":p.artist.value,"album":p.album.value,"genre":p.genre.value,"manual_rating":p.manual_rating.value,"notes":p.notes.value,
            "version":p.version,"protected":p,"expected_before":i.expected_before,"cover_path":i.source_assertions["original_row"]["ImagePath"],"identity_state":object.identity_state})
    }).collect()
}
fn library_history_reference(reference: &Value, large: bool, leases: &mut Vec<ReadOnlyFile>) -> Result<Value> {
    let path=Path::new(text(reference,"path")?);
    huaidj_conversion_outcome::validate_local_path(path)?;
    library_history_require(path.is_absolute() && path.extension().is_some_and(|s|s.eq_ignore_ascii_case("json")) && library_history_sha(&reference["sha256"]),"文档引用缺失")?;
    let pin=ReadOnlyFile::open(path)?;
    library_history_require(pin.fact()["sha256"]==reference["sha256"],"保存的文档内容已变化")?;
    let raw=if large {pin.organization_document_bytes()?} else {pin.raw_limit(32*1024*1024)?};
    let value:Value=serde_json::from_slice(&raw).map_err(|_|"历史曲库检测文档无法读取")?;
    library_history_require(value.is_object(),"保存的文档结构缺失")?;pin.check()?;leases.push(pin);Ok(value)
}
fn library_history_owned_document(c: &Controller, doc: &Value, path: &Path, large: bool, leases: &mut Vec<ReadOnlyFile>) -> Result<Value> {
    owned(c,path)?;
    let reference=doc["pins"].as_array().ok_or("原任务证据缺失")?.iter().find(|f|f["path"]==json!(path)).ok_or("原任务未绑定这份检测文档")?;
    library_history_reference(reference,large,leases)
}
fn library_history_derived_document(c: &Controller, path: &Path, leases: &mut Vec<ReadOnlyFile>) -> Result<(Value,Value)> {
    owned(c,path)?;let pin=ReadOnlyFile::open(path)?;let fact=pin.fact();
    let value:Value=serde_json::from_slice(&pin.raw_limit(32*1024*1024)?).map_err(|_|"保存的检测范围无法读取")?;
    library_history_require(value.is_object(),"检测范围结构缺失")?;pin.check()?;leases.push(pin);Ok((value,fact))
}
fn library_history_ids(value: &Value, limit: usize) -> Result<Vec<String>> {
    let ids=value.as_array().ok_or("历史歌单选择缺失")?.iter().map(|v|v.as_str().map(str::to_owned).ok_or("历史歌单 ID 缺失".into())).collect::<Result<Vec<_>>>()?;
    library_history_require(ids.len()<=limit && ids.iter().all(|id|!id.trim().is_empty()) && ids.iter().collect::<BTreeSet<_>>().len()==ids.len(),"历史歌单选择重复或无效")?;Ok(ids)
}
fn validate_library_history_selection(doc: &Value, q: &Value, binding: &Value, q_fact: &Value, auto: &Value, context: &Value) -> Result<Vec<String>> {
    let r=&doc["report"];let dir=Path::new(text(r,"quality_session")?);
    library_history_require(q["schema"]=="mixtape.quality-session.v1" && q["version"]=="quality.1" && q["session"]==json!(dir)
        && q["owned_workdir"]==json!(dir.parent().ok_or("旧检测目录缺失")?) && q["empty_scope_completed"].as_bool()==Some(false)
        && binding["quality_session_sha256"]==q_fact["sha256"],"保存的检测范围已变化")?;
    let ids=library_history_ids(&q["playlist_ids"],1024)?;
    library_history_require(q["playlist_ids"]==r["scope_execution"]["playlist_ids"] && q["playlist_id"]==r["scope_execution"]["playlist_id"]
        && q["playlist_ids"]==json!(library_workflows::report_ids(r)) && q["playlist_ids"]==doc["library_context"]["playlist_ids"]
        && q["selected_ids"]==r["selected_ids"] && q["entire_scope"].as_bool()==Some(true) && q["entire_scope"]==r["scope_execution"]["entire_scope"]
        && q["inputs"]["inventory"]==auto["inventory"] && q["inputs"]["inventory"]["sha256"]==context["quality_inputs"]["inventory"]["sha256"]
        && ["audit","historical"].iter().all(|f|q["inputs"][*f]==context["quality_inputs"][*f]),"历史歌单、检测输入或选择不一致")?;
    // This pair is derived metadata, never an authentication claim about its
    // original bytes. The signed report and pinned context bind the selection.
    Ok(ids)
}
fn authenticated_completed_library_quality_readonly(c: &Controller, doc: &Value, backend: &ReadOnlyFile) -> Result<HistoricalQualityView> {
    use huaidj_library_inventory as inv;
    library_history_require(completed_native_library_quality_readonly_eligible(doc),"这份记录未完成原生曲库检测")?;
    library_history_require(library_history_sha(&doc["backend"]["sha256"]) && doc["owned_workdir"]==json!(c.state),"原任务来源缺失")?;
    let r=&doc["report"];let lc=&doc["library_context"];let mut pins=Vec::new();
    for reference in doc["pins"].as_array().ok_or("原任务校验依据缺失")? {
        let path=Path::new(text(reference,"path")?);owned(c,path)?;let pin=ReadOnlyFile::open(path)?;
        library_history_require(pin.fact()==*reference,"原检测证据已变化")?;pins.push(pin);
    }
    let auto_dir=Path::new(text(lc,"run")?);owned(c,auto_dir)?;
    let auto=library_history_reference(&json!({"path":auto_dir.join("rekordbox-session.json"),"sha256":lc["session_sha256"]}),false,&mut pins)?;
    library_history_require(auto["schema"]=="mixtape.rekordbox-auto-session.v1" && auto["session"]==json!(auto_dir)
        && auto["owned_workdir"]==json!(auto_dir.parent().ok_or("原曲库目录缺失")?) && auto["state_root"]==json!(c.state)
        && auto["database_sha256"]==lc["database_sha256"] && auto["inventory"]["path"]==lc["inventory"] && auto["inventory"]["sha256"]==lc["inventory_sha256"]
        && r["rekordbox_origin_session"]==json!(auto_dir),"原曲库快照不一致")?;
    let context=library_history_reference(&auto["workflow_context"],false,&mut pins)?;
    library_history_require(context["schema"]=="mixtape.rekordbox-workflow-context.v1" && context["database_sha256"]==auto["database_sha256"]
        && context["database"]==auto["database"] && context["automatic_scan"].as_bool()==Some(false) && context["original_library_write"].as_bool()==Some(false),"原曲库处理上下文已变化")?;
    let original_q=library_history_reference(&context["quality_session"],false,&mut pins)?;
    library_history_require(original_q["schema"]=="mixtape.quality-session.v1" && original_q["version"]=="quality.1"
        && original_q["session"]==json!(Path::new(text(&context["quality_session"],"path")?).parent().ok_or("原检测输入目录缺失")?)
        && original_q["owned_workdir"]==json!(Path::new(text(&original_q,"session")?).parent().ok_or("原检测根目录缺失")?)
        && original_q["inputs"]==context["quality_inputs"],"原检测输入关联已变化")?;
    let old_inventory=library_history_reference(&context["quality_inputs"]["inventory"],false,&mut pins)?;
    let inventory_value=library_history_reference(&auto["inventory"],false,&mut pins)?;
    library_history_require(old_inventory==inventory_value,"曲库身份或手工资料已变化")?;
    let inventory=inv::read_inventory(&serde_json::to_vec(&inventory_value).map_err(|_|"原曲库快照无法读取")?)?;
    library_history_require(inventory.source_assertions["database_sha256"]==auto["database_sha256"] && inventory.objects.len()<=LIMIT,"曲库来源或范围不一致")?;
    let ip=Path::new(text(&auto["inventory"],"path")?);let cat_path=ip.parent().ok_or("曲库目录缺失")?.join("catalog.json");
    let catalog=library_history_reference(&json!({"path":cat_path,"sha256":auto["catalog_sha256"]}),true,&mut pins)?;
    library_history_require(inventory.source_assertions["catalog_sha256"]==auto["catalog_sha256"],"曲库目录来源已变化")?;
    let audit=library_history_reference(&context["quality_inputs"]["audit"],false,&mut pins)?;
    let historical=library_history_reference(&context["quality_inputs"]["historical"],true,&mut pins)?;
    library_history_require(audit["summary"]["source_DB_sha256"]==auto["database_sha256"]
        && audit["summary"]["catalog_rows"].as_u64()==Some(inventory.objects.len() as u64) && historical["schema"]=="mixtape.health-scan-result.v1","曲库检测输入不完整")?;
    let rows=library_history_rows(&inventory);let mut audited=BTreeSet::new();
    for field in ["existing_references","missing_references"] {
        for a in audit[field].as_array().ok_or("原曲库排除资料缺失")? {
            let name=text(a,"object_ref")?;let found=rows.iter().filter(|o|o["object_ref"]==name).collect::<Vec<_>>();
            library_history_require(found.len()==1 && audited.insert(name.to_owned()) && found[0]["track_id"]==a["id"] && found[0]["uuid"]==a["uuid"],"原曲库 ID 或 UUID 不一致")?;
        }
    }
    library_history_require(audited.len()==inventory.objects.len(),"原曲库检测清单覆盖不完整")?;
    let dir=Path::new(text(r,"quality_session")?);owned(c,dir)?;
    let (q,q_fact)=library_history_derived_document(c,&dir.join("quality-session.json"),&mut pins)?;
    let (binding,_)=library_history_derived_document(c,&dir.join("quality-selection-binding.json"),&mut pins)?;
    let ids=validate_library_history_selection(doc,&q,&binding,&q_fact,&auto,&context)?;
    let cli=library_history_owned_document(c,doc,&dir.join("user-report.json"),true,&mut pins)?;
    for field in ["schema","status","result","objects","placements","playlists","worklist_scope","selected_ids","scope_execution","quality_session","inventory","execution_status","exit_code","health_result","counts","scope_summary","library_summary"] {
        library_history_require(cli[field]==r[field],"原检测报告与保存的结果不一致")?;
    }
    let result=library_history_owned_document(c,doc,Path::new(text(r,"health_result")?),true,&mut pins)?;
    library_history_require(result==r["result"],"原音质测量结果已变化")?;
    let receipt=library_history_owned_document(c,doc,&dir.join("scan-receipt.json"),false,&mut pins)?;
    library_history_require(receipt["schema"]=="mixtape.selected-scan-session.v1" && receipt["session"]==json!(dir) && receipt["owned_workdir"]==q["owned_workdir"]
        && receipt["request_sha256"]==result["request_sha256"] && receipt["tools_sha256"]==result["tools_sha256"],"原检测请求或工具来源已变化")?;
    let request=library_history_reference(&json!({"path":receipt["request"],"sha256":receipt["request_sha256"]}),false,&mut pins)?;
    owned(c,Path::new(text(&receipt,"request")?))?;
    let _tools=library_history_reference(&json!({"path":receipt["tools"],"sha256":receipt["tools_sha256"]}),false,&mut pins)?;
    owned(c,Path::new(text(&receipt,"tools")?))?;
    library_history_require(request["schema"]=="mixtape.health-scan-request.v1" && request["owned_workdir"]==q["owned_workdir"] && request["roots"].as_array().is_some_and(Vec::is_empty),"原检测请求不属于保存的选择")?;
    let rebuilt=inv::quality_coverage::build(&rows,&audit,&historical,Some(&result))?;
    for field in ["objects","counts","total_objects","unique_paths","excluded_unique_paths","source_authenticity","quality_used_for_taste"] {
        library_history_require(rebuilt[field]==r[field],"曲库身份、手工资料或技术证据不一致")?;
    }
    let placements=serde_json::to_value(&inventory.placements).map_err(|_|"原歌单位置无法读取")?;
    library_history_require(placements==r["placements"],"原歌单位置已变化")?;
    let choices=r["playlists"].as_array().ok_or("原歌单资料缺失")?;let raw_choices=catalog["tables"]["djmdPlaylist"].as_array().ok_or("原歌单目录缺失")?;
    for choice in choices {
        let matched=raw_choices.iter().filter(|p|p["ID"]==choice["id"]).collect::<Vec<_>>();
        library_history_require(matched.len()==1 && matched[0]["Name"]==choice["name"],"原歌单名称或 ID 不一致")?;
    }
    let objects=rebuilt["objects"].as_array().ok_or("原曲库身份资料缺失")?;
    let scope=inv::worklist_scope::select_many(objects,placements.as_array().ok_or("原歌单位置缺失")?,choices,&ids)?;
    library_history_require(scope==r["worklist_scope"] && r["selected_ids"]==scope["eligible_ids"],"原歌单并集或排除范围已变化")?;
    let selected=library_history_ids(&r["selected_ids"],LIMIT)?;let mut wanted=BTreeSet::new();
    for id in selected {
        let found=objects.iter().filter(|o|o["track_id"]==id).collect::<Vec<_>>();
        library_history_require(found.len()==1 && found[0]["state"]!="excluded","原曲目身份不唯一或已排除")?;
        wanted.insert(inv::quality_coverage::path_key(text(found[0],"path")?));
    }
    let paths=|value:&Value|->Result<BTreeSet<String>> {
        let entries=value.as_array().ok_or("原检测路径缺失")?;let mut out=BTreeSet::new();
        for entry in entries {let path=entry.as_str().ok_or("原检测路径无效")?;library_history_require(out.insert(inv::quality_coverage::path_key(path)),"原检测路径重复")?;}
        Ok(out)
    };
    library_history_require(paths(&result["requested_paths"])?==wanted && paths(&request["sources"])?==wanted,"检测路径与原歌单并集不一致")?;
    let mut measured=BTreeSet::new();
    for item in result["items"].as_array().ok_or("原测量结果缺失")? {
        let path=Path::new(text(&item["fact"],"path")?);let key=inv::quality_coverage::path_key(path.to_str().ok_or("原曲目路径无法读取")?);
        library_history_require(wanted.contains(&key) && measured.insert(key),"测量曲目超出范围或重复")?;
        let source=ReadOnlyFile::open(path)?;library_history_require(source.fact()==item["fact"],"音乐文件与历史测量证据不一致")?;pins.push(source);
    }
    for missing in wanted.difference(&measured) {
        let held=["source_access_holds","cache_review_holds"].iter().any(|field|result[*field].as_array().is_some_and(|a|a.iter().any(|hold|hold["path"].as_str().is_some_and(|p|inv::quality_coverage::path_key(p)==*missing))));
        library_history_require(held,"原检测缺少测量或明确未测原因")?;
    }
    for pin in &pins {pin.check()?;}backend.check()?;
    let compatibility=json!({"schema":"mixtape.completed-quality-readonly-compatibility.v1","mode":"authenticated_historical_library_quality_readonly","status":"authenticated_historical_view",
        "historical_backend":doc["backend"],"current_backend":backend.fact(),"current_backend_role":"version_context_only","old_result_preserved":true,
        "historical_measurement":true,"current_measurement":false,"backend_command_requested":false,"new_backend_command":false,
        "processing_authority":false,"fresh_scan_requested":false,"source_write":false,"rb_write":false,
        "selection_authentication":"signed record and original pinned report/context; quality session pair is derived only",
        "audio_IO":"readonly measured-source SHA/FileID/size and signed metadata; no decode or scan"});
    Ok(HistoricalQualityView{compatibility,pins})
}
fn verify(c: &Controller, v: &Value) -> Result<()> {
    if v["backend"]["sha256"] != ReadOnlyFile::open(&c.backend)?.fact()["sha256"] {
        return Err("后台工具已更新，旧记录保留；请先核实版本".into());
    }
    verify_evidence(c,v)
}
fn verify_evidence(c:&Controller,v:&Value)->Result<()> {
    if v["task_session"] != json!(session(&v["report"])?) {
        return Err("处理记录与原任务的关联已变化".into());
    }
    for fact in v["pins"].as_array().ok_or("处理记录没有校验依据")? {
        let p = Path::new(text(fact, "path")?);
        owned(c, p)?;
        let f = ReadOnlyFile::open(p)?;
        if f.fact() != *fact {
            return Err("保存的任务或结果内容已变化，现有文件保留".into());
        }
        f.check()?;
    }
    verify_exports(&v["report"])
}
struct HistoricalQualityView {
    compatibility: Value,
    // Source and evidence handles remain leased through publication of the view.
    pins: Vec<ReadOnlyFile>,
}
fn authenticated_completed_quality_readonly(c:&Controller,doc:&Value,backend:&ReadOnlyFile)->Result<HistoricalQualityView> {
    let original=&doc["report"];
    if !completed_native_quality_readonly_eligible(doc) {
        return Err("这份旧记录尚未支持新版只读核验，原记录保留".into());
    }
    let requested=original["result"]["requested_paths"].as_array().ok_or("旧检测范围缺失")?;
    let expected=requested.iter().map(|v|v.as_str().map(PathBuf::from).ok_or("旧检测路径缺失".into())).collect::<Result<BTreeSet<_>>>()?;
    let selected=c.files.iter().cloned().collect::<BTreeSet<_>>();
    if selected!=expected || selected.len()!=c.files.len() || expected.len()!=requested.len() {
        return Err("旧检测与保存的选曲范围不一致，原记录保留".into());
    }
    let objects=original["objects"].as_array().ok_or("旧检测曲目证据缺失")?;
    let items=original["result"]["items"].as_array().ok_or("旧检测结果证据缺失")?;
    let mut seen=BTreeSet::new();
    let mut pins=Vec::new();
    for fact in doc["pins"].as_array().ok_or("处理记录没有校验依据")? {
        let path=Path::new(text(fact,"path")?);owned(c,path)?;
        let pin=ReadOnlyFile::open(path)?;
        if pin.fact()!=*fact {return Err("保存的任务或结果内容已变化，现有文件保留".into());}
        pins.push(pin);
    }
    for object in objects {
        let path=PathBuf::from(text(object,"path")?);
        let item=items.iter().find(|v|v["fact"]["path"]==object["path"]).ok_or("旧检测曲目与测量范围不一致")?;
        if !expected.contains(&path) || !seen.insert(path) || ["fact","scan","spectrum","quality"].iter().any(|key|object[*key]!=item[*key]) {
            return Err("旧检测曲目或技术证据已变化，原记录保留".into());
        }
        let source=ReadOnlyFile::open(Path::new(text(object,"path")?))?;
        if source.fact()!=object["fact"] {return Err("音乐文件与历史检测证据不一致，原记录保留".into());}
        pins.push(source);
    }
    if seen!=expected || objects.len()!=items.len() {return Err("旧检测曲目范围不完整，原记录保留".into());}
    // The signed history and exact retained facts authorize viewing only.
    // Historical scanner identities never become current execution identities.
    // Do not invoke Status, decode, scan, create sessions or sign a replacement.
    for pin in &pins {pin.check()?;}backend.check()?;
    let compatibility=json!({"schema":"mixtape.completed-quality-readonly-compatibility.v1","mode":"authenticated_historical_localcheck_readonly","status":"authenticated_historical_view",
        "historical_backend":doc["backend"],"current_backend":backend.fact(),"current_backend_role":"version_context_only","old_result_preserved":true,
        "historical_measurement":true,"current_measurement":false,"backend_command_requested":false,
        "processing_authority":false,"fresh_scan_requested":false,"source_write":false,"rb_write":false,
        "audio_IO":"readonly source SHA/FileID/size and signed retained evidence; not zero IO"});
    Ok(HistoricalQualityView{compatibility,pins})
}
fn label(k: &str) -> &'static str {
    match k {
        "convert" => "转换音乐",
        "localcheck" => "检查音质",
        "filecovers" => "本地封面",
        "cover" => "补全封面",
        "audit" => "曲库体检",
        "organize" => "整理建议",
        _ => "待检查清单",
    }
}
fn continuation(r: &Value) -> Option<&'static str> {
    let k = r["adapter_task"].as_str()?;
    if k=="convert" && r["conversion_retryable"]==true{return Some("convert_incomplete");}
    if k == "convert" && (r["status"] == "preview" || r["status"] == "cancelled_before_apply") {
        return Some("convert_preview");
    }
    if k == "filecovers" && r["cover_preparation"] == "preview" {
        return Some("file_cover_preview");
    }
    if k=="cover"&&r["automatic_cover"]["ready"].as_u64().is_some_and(|n|n>0){return Some("smart_cover_completion");}
    if matches!(k,"localcheck"|"audit")
        && matches!(
            r["result"]["status"].as_str(),
            Some("partial" | "cancelled")
        )
    {
        return Some("local_scan");
    }
    if k == "filecovers"
        && r["cover_preparation"].is_null()
        && matches!(r["status"].as_str(), Some("partial" | "cancelled"))
    {
        return Some("file_covers");
    }
    None
}
// Import only the old local saved reports in known task folders, two levels at
// most. Unsigned old previews do not regain execution authority. No music-root
// walk, private registry reset, DB discovery, or automatic network request.
fn legacy(c: &Controller, known: &BTreeSet<String>) -> Result<()> {
    if !matches!(c.tool, Tool::Prepare) {
        return Ok(());
    }
    let mut roots = BTreeSet::from([c.state.join("处理记录"), c.output.clone()]);
    roots.retain(|p| p.exists());
    let mut seen = known.clone();
    let mut count = 0;
    for base in roots {
        for task in dirs(&base)? {
            for s in dirs(&task)? {
                count += 1;
                if count > LIMIT {
                    return Err("旧任务记录过多，请核实保存记录".into());
                }
                let p = s.join("user-report.json");
                if !p.is_file() {
                    continue;
                }
                if seen.contains(&s.to_string_lossy().into_owned()) {
                    continue;
                }
                let mut r = read(&p)?;
                if r["schema"] != "mixtape.guided-user-report.v1"
                    || r["session"] != json!(s)
                    || r["source_write"] != false
                    || r["rb_write"] != false
                {
                    continue;
                }
                if s.join("scan-receipt.json").is_file() {
                    r["adapter_task"] = json!("localcheck");
                    user_scan_summary(&mut r);
                } else if r["adapter_task"] == "filecovers" {
                    r["report_sha256"] = ReadOnlyFile::open(&p)?.fact()["sha256"].clone();
                } else if s.join("execution-receipt.json").is_file()
                    && read(&s.join("preview-receipt.json"))?["kind"] == "batch"
                {
                    // Old CLI versions retained user-report.json as the preparation
                    // preview. Execution and its receipt are the final authority.
                    let er = read(&s.join("execution-receipt.json"))?;
                    let ep = Path::new(text(&er, "result")?);
                    owned(c, ep)?;
                    let execution = ReadOnlyFile::open(ep)?;
                    if execution.fact()["sha256"] != er["result_sha256"] {
                        return Err("旧任务执行结果已变化，文件保留".into());
                    }
                    let result = execution.json()?;
                    execution.check()?;
                    r = json!({"schema":"mixtape.guided-user-report.v1","session":s,"status":result["status"],"run":er["output"],"result":result,"adapter_task":"convert","source_write":false,"rb_write":false,"summary_text":"已找回转换记录，打开后核对输出；原文件和曲库保留。"});
                    let export = task.join("output-export.json");
                    if export.is_file() {
                        let f = ReadOnlyFile::open(&export)?;
                        r["outputs"] = f.json()?["outputs"].clone();
                        r["export_receipt"] = f.fact();
                        verify_exports(&r)?;
                    }
                } else {
                    continue;
                }
                let files = source_paths(&r, &[]);
                write(c, &r, files, true)?;
                seen.insert(s.to_string_lossy().into_owned());
            }
        }
    }
    Ok(())
}
pub(super) fn list(c: &mut Controller) -> Result<()> {
    let folder = c.state.join("最近处理");
    let mut known = BTreeSet::new();
    for dir in dirs(&folder)? {
        if dir.join("record.json").is_file() {
            let id = dir.file_name().unwrap().to_string_lossy();
            if let Ok(v) = load(c, &id) {
                if let Some(p) = v["task_session"].as_str() {
                    known.insert(p.to_owned());
                }
            }
        }
    }
    legacy(c, &known)?;
    let mut entries = BTreeMap::new();
    let mut unavailable = vec![];
    let mut superseded = BTreeSet::new();
    for dir in dirs(&folder)?.into_iter().rev() {
        let id = dir.file_name().unwrap().to_string_lossy().into_owned();
        if !dir.join("record.json").is_file() {
            continue;
        }
        match load(c,&id) {
            Ok(v)=>{let r=&v["report"];if let Some(old)=r["resumed_from_recent"].as_str(){superseded.insert(old.to_owned());}let k=kind(r)?;let session_key=r["write_attempt"]["directory"].as_str().unwrap_or(text(&v,"task_session")?);let key=format!("{}:{}",k,session_key);
                entries.entry(key).or_insert_with(||json!({"id":id,"task":k,"label":label(k),"summary":r["summary_text"],"saved_at":v["saved_at"],"files":v["files"].as_array().map_or(0,Vec::len),"state":"saved_not_yet_reverified","continuation":continuation(r)}));},
            Err(_)=>unavailable.push(json!({"id":id,"label":"保存记录待核实","state":"unavailable","summary":"记录无法核验，已有音乐和数据保留。"})),
        }
    }
    let mut rows: Vec<_> = entries
        .into_values()
        .filter(|r| !superseded.contains(r["id"].as_str().unwrap_or("")))
        .collect();
    rows.extend(unavailable);
    rows.sort_by(|a, b| b["id"].as_str().cmp(&a["id"].as_str()));
    rows.truncate(100);
    c.recent = Some(
        json!({"entries":rows,"automatic_processing":false,"source_write":false,"rb_write":false}),
    );
    Ok(())
}
fn preview_image(report: &Value, files: &[PathBuf]) -> Result<Option<Value>> {
    let Some(saved) = report
        .get("selected_file_cover")
        .or(report.get("selected_cover"))
    else {
        return Ok(None);
    };
    let mut image = saved.clone();
    let art = ReadOnlyFile::open(Path::new(text(&image["image"], "path")?))?;
    if image["sha256"].is_null() {
        image["sha256"] = image["image"]["sha256"].clone();
    }
    if image["mime"].is_null() {
        image["mime"] = json!(match huaidj_identity_cover::validate_image(
            &art.raw_limit(8 * 1024 * 1024)?
        ) {
            Some((mime, _, _)) => mime,
            _ => return Err("保存的封面格式无法核验".into()),
        });
    }
    if art.fact()["sha256"] != image["sha256"] {
        return Err("保存的封面图片已变化".into());
    }
    let bytes = art.raw_limit(8 * 1024 * 1024)?;
    if huaidj_identity_cover::validate_image(&bytes).is_none() {
        return Err("保存的封面格式无法核验".into());
    }
    image["request_id"] = json!(format!(
        "recent-image-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    if image["file_key"].is_number() {
        image["file_key"] = json!(files
            .iter()
            .position(|p| json!(p) == image["source"]["path"])
            .ok_or("保存的封面曲目不在本次范围")?);
    }
    image["url"] = json!(format!(
        "data:{};base64,{}",
        text(&image, "mime")?,
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ));
    art.check()?;
    Ok(Some(image))
}
pub(super) fn open(c: &mut Controller, id: &str, emit: &dyn Fn(Value)) -> Result<()> {
    let resolved = resolve(c, id)?;
    let id = resolved.as_str();
    let doc = load(c, id)?;
    let mut candidate = Controller::new(c.tool, c.backend.clone(), c.state.clone())?;
    candidate.registry = c.registry.clone();
    candidate.output = PathBuf::from(text(&doc, "output_base")?);
    data_directory(&candidate.output)?;
    let library_readonly=completed_native_library_quality_readonly_eligible(&doc);
    let readonly_backend=if library_readonly {
        verify_evidence(&candidate,&doc)?;Some(ReadOnlyFile::open(&candidate.backend)?)
    }else{match verify(&candidate,&doc) {
        Ok(())=>None,
        Err(error)=>{
            if !completed_native_quality_readonly_eligible(&doc) {return Err(error);}
            let historical=doc["backend"]["sha256"].as_str().filter(|s|s.len()==64 && s.bytes().all(|b|b.is_ascii_digit() || (b'a'..=b'f').contains(&b))).ok_or("旧后台来源资料缺失，原记录保留")?;
            let backend=ReadOnlyFile::open(&candidate.backend)?;
            if backend.fact()["sha256"]==historical {return Err(error);}
            verify_evidence(&candidate,&doc)?;Some(backend)
        }
    }};
    let readonly_record=if readonly_backend.is_some(){
        let pin=ReadOnlyFile::open(&candidate.state.join("最近处理").join(id).join("record.json"))?;
        if pin.json()?!=doc {return Err("原处理记录已变化，现有文件保留".into());}Some(pin)
    }else{None};
    candidate.files =
        serde_json::from_value(doc["files"].clone()).map_err(|_| "保存的音乐范围无法读取")?;
    if candidate.files.len() > LIMIT {
        return Err("保存的音乐范围过大".into());
    }
    if !library_readonly {
        for p in &candidate.files {
            huaidj_conversion_outcome::validate_local_path(p)?;
            huaidj_identity_cover::source_index::no_links(p)?;
        }
    }
    candidate.last = Some(doc["report"].clone());
    candidate.library = c.library.clone();
    if !library_readonly {restore_cover_library(&mut candidate,&doc,emit)?;}
    let readonly_compatibility=if library_readonly {
        Some(authenticated_completed_library_quality_readonly(&candidate,&doc,readonly_backend.as_ref().ok_or("后台来源缺失")?)?)
    }else if let Some(backend)=readonly_backend.as_ref(){Some(authenticated_completed_quality_readonly(&candidate,&doc,backend)?)}else{None};
    let r = candidate.last.as_ref().unwrap();
    let preview = r["cover_preparation"] == "preview"
        || matches!(
            r["status"].as_str(),
            Some("preview" | "cancelled_before_apply")
        );
    if readonly_compatibility.is_some() {
        // Authenticated history is a view; it does not request new measurements.
    } else if r["adapter_task"]=="convert" && (r["batch_result"].is_object() || session(r)?.join("execution-receipt.json").exists()) {
        let observed=conversion_recovery::observe(&candidate,r)?;candidate.files=source_paths(&observed.report,&candidate.files);candidate.last=Some(observed.report);
    } else if r["schema"] == "mixtape.dj-style.v1" {
        style::verify_saved(&candidate,r)?;candidate.last=Some(r.clone());
    } else if r["schema"] == "mixtape.dj-organization.v1" {
        let observed=curation::observe(&candidate,r)?;
        let changed=observed!=*r;
        candidate.last=Some(observed);
        if changed {checkpoint(&candidate)?;}
    } else if r["automatic_cover"].is_object(){
        cover_auto::verify(r)?;
    } else if preview {
        let dir = session(r)?;
        let receipt = ReadOnlyFile::open(&dir.join("preview-receipt.json"))?;
        if receipt.fact()["sha256"] != r["preview_sha256"]
            || dir.join("execution-receipt.json").exists()
        {
            return Err("这个预览已变化或已经执行，请查看最新结果".into());
        }
        let q = receipt.json()?;
        let plan = ReadOnlyFile::open(Path::new(text(&q, "plan")?))?;
        owned(&candidate, Path::new(text(&q, "plan")?))?;
        if plan.fact()["sha256"] != q["plan_sha256"] {
            return Err("保存的处理计划已变化".into());
        }
        plan.check()?;
        receipt.check()?;
        candidate.image_preview = preview_image(r, &candidate.files)?;
        if r["adapter_task"] == "convert" {
            let planned = plan.json()?;
            let mut verified = r.clone();
            verified["conversion_preset"] = planned["request"]["preset"].clone();
            verified["conversion_options"] =
                conversion_recovery::conversion_settings(&planned["request"]);
            candidate.last = Some(verified);
        }
    } else if r["adapter_task"] == "filecovers" && r["cover_preparation"].is_null() {
        file_cover::check(&candidate)?;
    } else if r["adapter_task"] == "cover"
        && r["local_index"].is_object()
        && r.get("outputs").is_none()
    {
        // Existing cover queue code keeps the live library/scope guard on
        // network continuation. Opening here only restores its saved view.
    } else {
        candidate.perform_inner(Action::Status {}, emit)?;
    }
    if matches!(
        candidate.last.as_ref().map(|r| r["adapter_task"].as_str()),
        Some(Some("localcheck" | "audit"))
    ) {
        user_scan_summary(candidate.last.as_mut().unwrap());
    }
    let mut r = candidate.last.take().unwrap();
    r["recent_opened"] = json!({"id":id,"verified":true,"continuation":continuation(&r),"requires_key":doc["key_inputs"]["key_file"].is_object()||doc["key_inputs"]["key_database"].is_object(),"automatic_processing":false});
    if let Some(view)=readonly_compatibility.as_ref(){
        for pin in &view.pins{pin.check()?;}
        r["recent_opened"]["readonly_backend_compatibility"]=view.compatibility.clone();
    }
    if let Some(pin)=readonly_record.as_ref(){pin.check()?;}
    if let Some(pin)=readonly_backend.as_ref(){pin.check()?;}
    c.files = candidate.files;
    if c.library.is_none(){c.library=candidate.library;}
    c.output = candidate.output;
    c.last = Some(r);
    c.image_preview = candidate.image_preview;
    c.reopened_task = Some(id.to_owned());
    Ok(())
}
// A completed continuation keeps its old cancelled preview as evidence. The
// old list entry resolves to the successor instead of starting another copy.
fn resolve(c: &Controller, id: &str) -> Result<String> {
    load(c, id)?;
    let mut current = id.to_owned();
    let mut visited = BTreeSet::new();
    for _ in 0..32 {
        if !visited.insert(current.clone()) {
            return Err("处理记录的续接关系需要核实".into());
        }
        let mut next = None;
        for dir in dirs(&c.state.join("最近处理"))?.into_iter().rev() {
            let candidate = dir.file_name().unwrap().to_string_lossy().into_owned();
            if let Ok(v) = load(c, &candidate) {
                if v["report"]["resumed_from_recent"] == current {
                    next = Some(candidate);
                    break;
                }
            }
        }
        match next {
            Some(id) => current = id,
            None => return Ok(current),
        }
    }
    Err("处理记录续接过多，原记录保留".into())
}
pub(super) fn resume(c: &mut Controller, emit: &dyn Fn(Value)) -> Result<()> {
    let id = c.reopened_task.clone().ok_or("请先打开要继续的处理记录")?;
    let doc = load(c, &id)?;
    verify(c, &doc)?;
    let (key_args, _leases) = provided_keys::args(c.provided_key.as_ref())?;
    let expected = &doc["key_inputs"];
    let current=c.last.clone().ok_or("请先打开保存任务")?;let mode=if current["adapter_task"]=="convert" {continuation(&current)} else {continuation(&doc["report"])}.ok_or("这次任务没有待继续的步骤，可直接查看结果")?;
    if mode!="convert_incomplete" && (expected["key_file"].is_object() || expected["key_database"].is_object())
        && provided_keys::facts(c.provided_key.as_ref()) != *expected
    {
        return Err("请重新提供这次任务原来使用的歌曲密钥，再继续处理；不会自动读取密钥".into());
    }
    match mode {
        "convert_incomplete" => {conversion_recovery::retry(c,&current,&id,emit)?;}
        "convert_preview" => {
            let r = c.last.as_ref().ok_or("保存的预览尚未打开")?;
            let dir = session(&doc["report"])?;
            if r["preview_sha256"] != doc["report"]["preview_sha256"]
                || dir.join("execution-receipt.json").exists()
            {
                return Err("预览已变化或已经执行".into());
            }
            let (root, next, expected) = if dir.join("cancel.json").exists() {
                // Preserve the old cancellation evidence. Revalidate the
                // frozen input facts before making an equivalent new preview;
                // never delete a marker to silently revive the old job.
                let receipt = read(&dir.join("preview-receipt.json"))?;
                let plan = read(Path::new(text(&receipt, "plan")?))?;
                let request = &plan["request"];
                for field in ["edits", "roots", "playlists"] {
                    if !request[field].as_array().is_some_and(Vec::is_empty) {
                        return Err("这个预览含额外编辑，请回到原任务重新审核".into());
                    }
                }
                let mut sources = vec![];
                for row in plan["items"].as_array().ok_or("原预览缺少音乐清单")? {
                    let source = ReadOnlyFile::open(Path::new(text(&row["source"], "path")?))?;
                    if source.fact() != row["source"] {
                        return Err("原预览的音乐内容已变化，请重新添加并审核".into());
                    }
                    sources.push(source);
                }
                let root = c.job(&c.output)?;
                let mut args = key_args;
                args.extend(["--preset".into(), text(request, "preset")?.into()]);
                if let Some(device) = request["device"].as_str() {
                    args.extend(["--device".into(), device.into()]);
                }
                if let Some(rate) = request["sample_rate"].as_u64() {
                    args.extend(["--sample-rate".into(), rate.to_string()]);
                }
                for source in request["sources"].as_array().ok_or("原预览缺少音乐范围")? {
                    args.extend([
                        "--source".into(),
                        source.as_str().ok_or("原预览音乐位置缺失")?.into(),
                    ]);
                }
                let mut preview = c.call("prepare", &root, &args, emit)?;
                for p in sources {
                    p.check()?;
                }
                preview["adapter_task"] = json!("convert");
                preview["resumed_from_recent"] = json!(id);
                let next = PathBuf::from(text(&preview, "preview")?);
                let expected = text(&preview, "preview_sha256")?.to_owned();
                c.last = Some(preview);
                if c.cancel.load(Ordering::SeqCst) {
                    c.last.as_mut().unwrap()["status"] = json!("cancelled_before_apply");
                    return Ok(());
                }
                (root, next, expected)
            } else {
                (
                    dir.parent().ok_or("任务位置缺失")?.to_owned(),
                    dir,
                    text(&doc["report"], "preview_sha256")?.to_owned(),
                )
            };
            let next_preview=json!({"preview":next,"preview_sha256":expected,"session":next,"adapter_task":"convert"});
            let mut result=conversion_recovery::apply(c,&next_preview,&root,emit)?;
            result["resumed_from_recent"] = json!(id);
            c.last = Some(result);
        }
        "file_cover_preview" => {
            let expected = text(&doc["report"], "preview_sha256")?;
            c.last = Some(file_cover::apply(c, expected, emit)?);
        }
        "smart_cover_completion" => {
            let expected=text(&doc["report"]["automatic_cover"],"scan_sha256")?;
            cover_auto::complete(c,expected,emit)?;
            c.last.as_mut().unwrap()["resumed_from_recent"]=json!(id);
        }
        "local_scan" => {
            if doc["report"]["source_mode"]=="library" {
                library_workflows::resume_quality(c,&doc["report"],emit)?;
                c.last.as_mut().unwrap()["resumed_from_recent"]=json!(id);
                c.reopened_task=None;*c.active.lock().map_err(|_|"任务状态不可用")?=None;return Ok(());
            }
            let dir = session(&doc["report"])?;
            let root = dir.parent().ok_or("检测任务位置缺失")?;
            let mut r = if provided_keys::facts(c.provided_key.as_ref()) != *expected {
                let mut args = key_args;
                for p in &c.files {
                    args.extend(["--source".into(), p.to_string_lossy().into_owned()]);
                }
                args.extend([
                    "--cache".into(),
                    text(&doc["report"], "health_result")?.into(),
                ]);
                c.call("scan", root, &args, emit)?
            } else {
                c.call(
                    "resume",
                    root,
                    &["--run".into(), dir.to_string_lossy().into_owned()],
                    emit,
                )?
            };
            user_scan_summary(&mut r);
            r["adapter_task"] = json!("localcheck");
            c.last = Some(r);
        }
        "file_covers" => {
            let root = c.job(&c.state.join("处理记录"))?;
            let mut args = key_args;
            for p in &c.files {
                args.extend(["--source".into(), p.to_string_lossy().into_owned()]);
            }
            c.last = Some(c.call("file-covers", &root, &args, emit)?);
        }
        _ => return Err("这个步骤请回到对应任务继续".into()),
    }
    c.reopened_task = None;
    *c.active.lock().map_err(|_| "任务状态不可用")? = None;
    Ok(())
}
pub(super) fn guard_reopened(c: &Controller) -> Result<Vec<ReadOnlyFile>> {
    let Some(id) = &c.reopened_task else {
        return Ok(vec![]);
    };
    let doc = load(c, id)?;
    verify(c, &doc)?;
    let (_, leases) = provided_keys::args(c.provided_key.as_ref())?;
    let expected = &doc["key_inputs"];
    if (expected["key_file"].is_object() || expected["key_database"].is_object())
        && provided_keys::facts(c.provided_key.as_ref()) != *expected
    {
        return Err("请重新提供这次任务原来使用的歌曲密钥，再继续处理；不会自动读取密钥".into());
    }
    Ok(leases)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loud-failure guard for the ignored package re-verification runs: the
    /// releases root that holds the owned packages is machine-local and must be
    /// declared with `MIXTAPE_RELEASES_ROOT` (example: `D:/mixtape-releases`).
    fn releases_root() -> PathBuf {
        PathBuf::from(std::env::var("MIXTAPE_RELEASES_ROOT").expect(
            "MIXTAPE_RELEASES_ROOT must name the releases root that holds the owned packages (example: D:\\mixtape-releases)",
        ))
    }
    fn controller() -> Controller {
        let root = std::env::temp_dir().join(format!(
            "recent-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let backend = root.join("backend.exe");
        fs::write(&backend, b"generated nonexecuted backend fixture").unwrap();
        Controller::new(Tool::Prepare, backend, root).unwrap()
    }
    fn record(c: &mut Controller) -> String {
        let task = c.job(&c.state.join("处理记录")).unwrap();
        let s = task.join("file-covers-generated");
        fs::create_dir(&s).unwrap();
        fs::write(s.join("user-report.json"), b"{}").unwrap();
        c.last = Some(
            json!({"adapter_task":"localcheck","session":s,"summary_text":"test evidence only"}),
        );
        checkpoint(c).unwrap();
        list(c).unwrap();
        c.recent.as_ref().unwrap()["entries"][0]["id"]
            .as_str()
            .unwrap()
            .into()
    }
    #[test]
    fn empty_history_does_not_create_records_or_process_music() {
        let mut c = controller();
        list(&mut c).unwrap();
        assert_eq!(c.recent.as_ref().unwrap()["entries"], json!([]));
        assert!(!c.state.join("最近处理").exists());
        assert!(c.last.is_none());
    }
    #[test]
    fn fractional_scores_roundtrip_in_signed_recent_records_without_relaxing_integrity() {
        let mut c=controller();let _=record(&mut c);
        let scores=json!([0.011729976706183498,0.011564072813017124,0.011316904638891696,
            0.01131677650149166,0.011308865430937218,0.012575317752873051,
            0.012486994768369196,0.012277128001837128,0.012174358936474455,
            0.012167242730141047,0.011258478195209014,0.011224834633554384,
            0.011088673475870997,0.010943455449505951,0.010912097233323143]);
        c.last.as_mut().unwrap()["fractional_scores"]=scores.clone();checkpoint(&c).unwrap();
        let records=dirs(&c.state.join("最近处理")).unwrap();let dir=records.last().unwrap();
        let id=dir.file_name().unwrap().to_string_lossy();let document=load(&c,&id).unwrap();
        assert_eq!(document["report"]["fractional_scores"],scores);
        let mut altered=document.clone();altered["report"]["fractional_scores"][0]=json!(0.5);
        assert!(origin::verify_recent_task(&c.state,dir,&altered).is_err());
    }
    #[test]
    fn cover_context_preserves_exact_snapshot_and_playlist_without_gaining_write_authority() {
        let r=json!({"adapter_task":"cover","adapter_database_sha256":"database","adapter_playlist_id":"playlist","inventory":"owned-inventory"});
        let mut q=json!({"rekordbox_session":"owned-scope","rekordbox_session_sha256":"scope-sha","database_sha256":"database","inventory_sha256":"inventory-sha","inventory":"owned-inventory","worklist_scope":{"playlist_id":"playlist"}});
        let context=cover_library_context(&r,Some(&q)).unwrap();
        assert_eq!(context["run"],q["rekordbox_session"]);assert_eq!(context["session_sha256"],q["rekordbox_session_sha256"]);
        assert_eq!(context["inventory_sha256"],q["inventory_sha256"]);assert_eq!(context["playlist_id"],"playlist");
        assert!(context.get("rb_write").is_none()&&context.get("automatic_apply").is_none());
        q["worklist_scope"]["playlist_id"]=json!("other");assert!(cover_library_context(&r,Some(&q)).is_none());
        q["worklist_scope"]["playlist_id"]=json!("playlist");q["database_sha256"]=json!("changed");assert!(cover_library_context(&r,Some(&q)).is_none());
        q["database_sha256"]=json!("database");q["inventory"]=json!("different-inventory");assert!(cover_library_context(&r,Some(&q)).is_none());
    }
    fn copy_scope_fixture(c:&mut Controller)->(Value,Value) {
        let task=c.job(&c.state.join("处理记录")).unwrap();let s=task.join("cover-generated");fs::create_dir(&s).unwrap();
        fs::write(s.join("user-report.json"),b"{}").unwrap();
        let row=json!({"object_ref":"object","track_id":"track","uuid":"uuid","path":"audio.wav","history":{"excluded":false}});
        let image=json!({"path":"image.jpg","sha256":"image-sha"});
        let candidate=json!({"source_id":"track","source_uuid":"uuid","image_sha256":"image-sha"});
        let source=json!({"session":"owned-artwork","proof":{"path":"owned-proof","sha256":"proof-sha"}});
        let scope=json!({"session":s,"adapter_task":"cover","adapter_playlist_id":"playlist","adapter_database_sha256":"database","inventory":"inventory",
            "objects":[row],"local_index":{"entries":[{"object_ref":"object","candidates":[{"image":image,"candidate":candidate,"database_source":source}]}]}});
        let copy=json!({"adapter_task":"cover","adapter_playlist_id":"playlist","cover_preparation":"preview",
            "selected_cover":{"object_ref":"object","track_id":"track","uuid":"uuid","database_target":row,"image":image,"candidate":candidate,"database_source":source}});
        c.library=Some(json!({"rekordbox_session":"owned-scope","rekordbox_session_sha256":"scope-sha","database_sha256":"database","inventory_sha256":"inventory-sha","inventory":"inventory","worklist_scope":{"playlist_id":"playlist"}}));
        (scope,copy)
    }
    #[test]
    fn legacy_database_copy_restores_only_exact_signed_image_and_playlist_association() {
        let mut c=controller();let (scope,copy)=copy_scope_fixture(&mut c);c.last=Some(scope.clone());checkpoint(&c).unwrap();
        let recovered=legacy_copy_scope(&c,&copy).unwrap();assert_eq!(recovered["report"],scope);
        assert_eq!(context_from_scope(&c,&recovered).unwrap()["inventory_sha256"],"inventory-sha");
        for field in ["adapter_playlist_id","selected_cover"] {
            let mut changed=copy.clone();changed[field]=json!("unrelated");assert!(legacy_copy_scope(&c,&changed).is_err());
        }
        let mut changed=copy.clone();changed["selected_cover"]["database_source"]["proof"]["sha256"]=json!("changed");assert!(legacy_copy_scope(&c,&changed).is_err());
        let mut changed=copy.clone();changed["selected_cover"]["image"]["sha256"]=json!("changed");assert!(legacy_copy_scope(&c,&changed).is_err());
        let dir=dirs(&c.state.join("最近处理")).unwrap().pop().unwrap();let path=dir.join("record.json");let mut tampered=read(&path).unwrap();
        tampered["report"]["adapter_database_sha256"]=json!("changed");fs::write(&path,serde_json::to_vec(&tampered).unwrap()).unwrap();
        assert!(legacy_copy_scope(&c,&copy).is_err());
    }
    #[test]
    fn new_database_copy_record_retains_scope_without_writer_authority() {
        let mut c=controller();let (scope,mut copy)=copy_scope_fixture(&mut c);copy["session"]=scope["session"].clone();
        let mut source=scope.clone();source["rb_write"]=json!(true);source["automatic_apply"]=json!(true);
        cover_copy::retain_scope(&mut copy,&source);c.last=Some(copy);checkpoint(&c).unwrap();
        let dir=dirs(&c.state.join("最近处理")).unwrap().pop().unwrap();let id=dir.file_name().unwrap().to_string_lossy();let doc=load(&c,&id).unwrap();
        assert_eq!(doc["library_context"]["database_sha256"],"database");assert_eq!(doc["library_context"]["playlist_id"],"playlist");
        assert_eq!(doc["report"]["inventory"],"inventory");assert!(doc["report"].get("automatic_apply").is_none());
        assert_eq!(doc["rb_write"],false);assert_eq!(doc["automatic_apply"],false);
    }
    #[test]
    fn database_preview_with_mismatched_saved_context_stops_before_backend() {
        let mut c=controller();let prior=c.last.clone();
        let doc=json!({"report":{"adapter_task":"cover","adapter_database_sha256":"original","adapter_playlist_id":"playlist","inventory":"inventory","selected_cover":{"database_source":{}}},
            "library_context":{"database_sha256":"changed","playlist_id":"playlist","inventory":"inventory"}});
        assert!(restore_cover_library(&mut c,&doc,&|_|panic!("mismatched preview cannot start backend")).is_err());
        assert!(c.library.is_none());assert_eq!(c.last,prior);
        c.library=Some(json!({"database_sha256":"currently-selected","worklist_scope":{"playlist_id":"current"}}));let library=c.library.clone();
        restore_cover_library(&mut c,&doc,&|_|panic!("current library must not be rebound")).unwrap();assert_eq!(c.library,library);assert_eq!(c.last,prior);
    }
    #[test]
    fn inconsistent_saved_cover_context_cannot_invoke_backend_or_change_current_state() {
        let mut c=controller();let _=record(&mut c);let prior=c.last.clone();
        let doc=json!({"report":{"adapter_task":"cover","adapter_database_sha256":"original","adapter_playlist_id":"playlist","inventory":"inventory","local_index":{}},"library_context":{"database_sha256":"changed","playlist_id":"playlist","inventory":"inventory"}});
        assert!(restore_cover_library(&mut c,&doc,&|_|panic!("mismatched context cannot start backend")).is_err());
        assert!(c.library.is_none());assert_eq!(c.last,prior);
    }
    #[test]
    fn rehashed_record_is_not_trusted_and_failed_open_keeps_current_view() {
        let mut c = controller();
        let id = record(&mut c);
        let path = c.state.join("最近处理").join(&id).join("record.json");
        let mut doc = read(&path).unwrap();
        doc["report"]["summary_text"] = json!("edited without original integrity");
        fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
        let prior = c.last.clone();
        c.image_preview = Some(json!({"request_id":"keep-current"}));
        assert!(c.perform(Action::OpenRecent { id }, &|_| {}).is_err());
        assert_eq!(c.last, prior);
        assert_eq!(
            c.image_preview.as_ref().unwrap()["request_id"],
            "keep-current"
        );
        list(&mut c).unwrap();
        assert_eq!(
            c.recent.as_ref().unwrap()["entries"][0]["state"],
            "unavailable"
        );
    }
    #[test]
    fn changed_pinned_report_refuses_and_foreign_ids_cannot_open_paths() {
        let mut c = controller();
        let id = record(&mut c);
        let doc = load(&c, &id).unwrap();
        verify(&c, &doc).unwrap();
        let p = PathBuf::from(doc["pins"][0]["path"].as_str().unwrap());
        fs::write(p, b"changed").unwrap();
        assert!(verify(&c, &doc).is_err());
        for id in [
            "../task-other",
            "task-../other",
            "F:\\private\\task-a",
            "task-a/record",
            "task-a\\record",
        ] {
            assert!(load(&c, id).is_err());
        }
    }
    #[test]
    fn recent_integrity_cannot_be_used_as_cover_review_or_in_foreign_scope() {
        let mut c = controller();
        let id = record(&mut c);
        let doc = load(&c, &id).unwrap();
        let dir = c.state.join("最近处理").join(id);
        assert!(origin::verify_online_queue(&c.state, &dir, &doc).is_err());
        assert!(origin::verify_recent_task(&c.state, &c.state.join("foreign"), &doc).is_err());
        let foreign = c.state.join("foreign-root");
        fs::create_dir(&foreign).unwrap();
        assert!(origin::verify_recent_task(&foreign, &dir, &doc).is_err());
    }
    #[test]
    fn finished_and_partial_states_remain_distinct_without_execution_authority() {
        assert_eq!(
            continuation(&json!({"adapter_task":"localcheck","result":{"status":"partial"}})),
            Some("local_scan")
        );
        assert_eq!(
            continuation(&json!({"adapter_task":"localcheck","result":{"status":"completed"}})),
            None
        );
        assert_eq!(
            continuation(&json!({"adapter_task":"convert","status":"cancelled_before_apply"})),
            Some("convert_preview")
        );
        assert_eq!(
            continuation(&json!({"adapter_task":"convert","status":"completed"})),
            None
        );
        assert!(serde_json::from_value::<Action>(
            json!({"action":"open_recent","id":"task-a","path":"F:\\arbitrary"})
        )
        .is_err());
    }
    fn completed_quality_shape_only() -> Value {
        // Type/policy fixture only. This is neither an audio measurement nor a
        // signed completed task, and is never passed to a backend or record saver.
        json!({"schema":"mixtape.guided-user-report.v1","adapter_task":"localcheck","status":"completed","source_write":false,"rb_write":false,
            "result":{"schema":"mixtape.health-scan-result.v1","status":"completed","source_write":false,"rb_write":false,"source_authenticity":"unknown","items":[{"quality":{"source_authenticity":"unknown","taste_rating":null}}],"requested_paths":["F:/controlled-type-fixture.wav"]}})
    }
    #[test]
    fn completed_local_quality_readonly_shape_accepts_unknown_provenance_without_execution_authority() {
        let report=completed_quality_shape_only();
        assert!(completed_quality_readonly_eligible(&report));
        assert!(continuation(&report).is_none());
        assert_eq!(report["result"]["source_authenticity"],"unknown");
        assert!(report["result"]["items"][0]["quality"]["taste_rating"].is_null());
    }
    #[test]
    fn imported_archive_cannot_claim_native_measurement_provenance_on_upgrade() {
        let mut doc=json!({"imported_legacy":false,"report":completed_quality_shape_only()});
        assert!(completed_native_quality_readonly_eligible(&doc));
        for value in [Value::Null,json!(true),json!("false"),json!(0)] {
            doc["imported_legacy"]=value;assert!(!completed_native_quality_readonly_eligible(&doc));
        }
        doc.as_object_mut().unwrap().remove("imported_legacy");assert!(!completed_native_quality_readonly_eligible(&doc));
    }
    #[test]
    fn completed_readonly_allowlist_rejects_missing_partial_cancelled_unsupported_and_write_claims() {
        let valid=completed_quality_shape_only();
        for field in ["schema","adapter_task","result","source_write","rb_write"] {
            let mut bad=valid.clone();bad.as_object_mut().unwrap().remove(field);assert!(!completed_quality_readonly_eligible(&bad),"missing {field}");
        }
        for status in ["partial","cancelled","not_started","unknown"] {let mut bad=valid.clone();bad["result"]["status"]=json!(status);assert!(!completed_quality_readonly_eligible(&bad),"{status}");}
        for task in ["audit","convert","cover","filecovers","organize","reviewlist"] {let mut bad=valid.clone();bad["adapter_task"]=json!(task);assert!(!completed_quality_readonly_eligible(&bad),"unsupported actual lifecycle {task}");}
        for field in ["source_write","rb_write"] {
            for value in [Value::Null,json!(true),json!("false")] {let mut bad=valid.clone();bad[field]=value.clone();assert!(!completed_quality_readonly_eligible(&bad),"outer {field} {value}");let mut bad=valid.clone();bad["result"][field]=value.clone();assert!(!completed_quality_readonly_eligible(&bad),"result {field} {value}");}
        }
        for value in [Value::Null,json!("unknown"),json!("foreign-result-schema.v1")] {let mut bad=valid.clone();bad["result"]["schema"]=value;assert!(!completed_quality_readonly_eligible(&bad));}
        let mut bad=valid.clone();bad["result"].as_object_mut().unwrap().remove("status");assert!(!completed_quality_readonly_eligible(&bad));
        let mut bad=valid.clone();bad["result"].as_object_mut().unwrap().remove("items");assert!(!completed_quality_readonly_eligible(&bad));
        let mut bad=valid.clone();bad["result"]["items"]=Value::Null;assert!(!completed_quality_readonly_eligible(&bad));
        let mut bad=valid.clone();bad["status"]=json!("preview");assert!(!completed_quality_readonly_eligible(&bad));
        for field in ["automatic_apply","original_library_write"] {let mut bad=valid.clone();bad[field]=json!(true);assert!(!completed_quality_readonly_eligible(&bad));}
        for (field,value) in [("source_mode",json!("library")),("quality_session",json!("F:/unsupported-library-session")),("inventory",json!("F:/unsupported-inventory"))] {let mut bad=valid.clone();bad[field]=value;assert!(!completed_quality_readonly_eligible(&bad));}
    }
    #[test]
    #[ignore = "Requires root-pinned actual completed A lifecycle and genuine B package; no native window"]
    fn real_completed_local_quality_opens_readonly_after_pinned_backend_upgrade() {
        fn pinned_fixture(fact:&Value)->(ReadOnlyFile,PathBuf){
            let path=PathBuf::from(fact["path"].as_str().expect("fixture fact path"));
            data_directory(&path).unwrap();assert!(path.to_string_lossy().to_ascii_lowercase().starts_with("f:"));
            let pin=ReadOnlyFile::open(&path).unwrap();assert_eq!(pin.fact()["sha256"],fact["sha256"]);assert_eq!(pin.fact()["bytes"],fact["bytes"]);pin.check().unwrap();(pin,path)
        }
        let input=PathBuf::from(std::env::var("MIXTAPE_COMPLETED_UPGRADE_FIXTURE").expect("actual pinned fixture required"));data_directory(&input).unwrap();assert!(input.to_string_lossy().to_ascii_lowercase().starts_with("f:"));
        let input_pin=ReadOnlyFile::open(&input).unwrap();assert_eq!(input_pin.fact()["sha256"],json!(std::env::var("MIXTAPE_COMPLETED_UPGRADE_FIXTURE_SHA256").expect("root fixture SHA required")));
        let fixture=input_pin.json().unwrap();assert_eq!(fixture["schema"],"mixtape.completed-quality-upgrade-fixture.v1");assert_eq!(fixture["synthetic_lifecycle_sample"],true);assert_eq!(fixture["key_copied"],false);assert_eq!(fixture["native_GUI"],"NOT_RUN");
        let root=input.parent().unwrap();let state=PathBuf::from(text(&fixture,"state").unwrap());assert_eq!(state,root.join("owned-state"));data_directory(&state).unwrap();
        let(_,source)=pinned_fixture(&fixture["source"]);assert_eq!(source,root.join("synthetic-reopen.wav"));
        let mut backends=vec![];let mut package_pins=vec![];
        for role in ["A","B"] {
            let package=&fixture["packages"][role];let dir=PathBuf::from(text(package,"package").unwrap());data_directory(&dir).unwrap();assert!(dir.starts_with(releases_root()));
            let(manifest_pin,manifest_path)=pinned_fixture(&package["manifest"]);assert_eq!(manifest_path,dir.join("PACKAGE_MANIFEST.json"));let manifest=manifest_pin.json().unwrap();
            for name in ["HuaiDJPrepare.exe","HuaiDJAudioPrepare.exe","HuaiDJLibraryHealth.exe","frontend-runtime.json"] {
                let file=&package["files"][name];let(pin,path)=pinned_fixture(file);assert_eq!(path,dir.join(name));
                let member=manifest["files"].as_array().unwrap().iter().find(|m|m["relative_path"]==name).expect("file covered by controller-anchored package manifest");assert_eq!(member["sha256"],file["sha256"]);assert_eq!(member["bytes"],file["bytes"]);
                if name=="HuaiDJPrepare.exe"{backends.push((path,file["sha256"].clone()));}package_pins.push(pin);
            }
            let runtime=super::super::startup::Runtime::load(&dir).unwrap();assert_eq!(runtime.readback(Tool::Prepare).unwrap()["status"],"CONFIGURATION_VERIFIED");package_pins.push(manifest_pin);
        }
        assert_eq!(backends.len(),2);assert_ne!(backends[0].1,backends[1].1,"A/B must be distinct genuine pinned backends");
        let(old_pin,_)=pinned_fixture(&fixture["old_files"]);let old=old_pin.json().unwrap();assert_eq!(old["schema"],"mixtape.actual-upgrade-old-files.v1");assert_eq!(old["anchor_contents_read_or_copied"],false);
        let files=old["files"].as_array().unwrap();assert_eq!(files.len(),19);let verify_old=||{for fact in files{let(_,path)=pinned_fixture(fact);assert!(path.starts_with(&state) || path==source);}};verify_old();
        let id=text(&fixture,"record_id").unwrap();let(record_pin,record_path)=pinned_fixture(&fixture["record"]);assert_eq!(record_path,state.join("最近处理").join(id).join("record.json"));
        let mut c=Controller::new(Tool::Prepare,backends[1].0.clone(),state.clone()).unwrap();let doc=load(&c,id).unwrap();assert_eq!(doc["backend"]["sha256"],backends[0].1);assert_eq!(doc["report"]["schema"],"mixtape.guided-user-report.v1");assert_eq!(doc["report"]["adapter_task"],"localcheck");assert_eq!(doc["report"]["result"]["schema"],"mixtape.health-scan-result.v1");assert_eq!(doc["report"]["result"]["status"],"completed");assert_eq!(doc["report"]["source_write"],false);assert_eq!(doc["report"]["rb_write"],false);
        assert_eq!(doc["imported_legacy"].as_bool(),Some(false),"native measurement provenance, not a legacy imported archive");
        let source_files:Vec<PathBuf>=serde_json::from_value(doc["files"].clone()).unwrap();assert_eq!(source_files,vec![source.clone()]);
        let original_records=dirs(&state.join("最近处理")).unwrap();c.last=Some(json!({"prior_view":"must remain intact if verification fails"}));let previous=c.last.clone();
        let result=c.perform(Action::OpenRecent{id:id.into()},&|_|{});verify_old();record_pin.check().unwrap();
        if result.is_err(){assert_eq!(c.last,previous,"failed compatibility cannot replace current view");}
        let opened=result.expect("genuine completed A quality record must reopen as authenticated history in the current-source Controller");
        let report=c.last.as_ref().unwrap();assert_eq!(report["adapter_task"],doc["report"]["adapter_task"]);assert_eq!(report["result"],doc["report"]["result"],"old measured result and unknown provenance remain exact");assert_eq!(report["objects"],doc["report"]["objects"]);assert_eq!(report["scan_session"],doc["report"]["scan_session"]);assert_eq!(c.files,source_files);
        assert_eq!(report["recent_opened"]["id"],id);assert_eq!(report["recent_opened"]["verified"],true);assert_eq!(report["recent_opened"]["automatic_processing"],false);assert!(report["recent_opened"]["continuation"].is_null());assert_eq!(dirs(&state.join("最近处理")).unwrap(),original_records);
        let compatibility=&report["recent_opened"]["readonly_backend_compatibility"];assert_eq!(compatibility["historical_backend"],doc["backend"]);assert_eq!(compatibility["current_backend"]["sha256"],backends[1].1);assert_eq!(compatibility["processing_authority"],false);assert_eq!(compatibility["source_write"],false);assert_eq!(compatibility["rb_write"],false);assert_eq!(compatibility["fresh_scan_requested"],false);
        assert_eq!(compatibility["mode"],"authenticated_historical_localcheck_readonly");assert_eq!(compatibility["historical_measurement"],true);assert_eq!(compatibility["current_measurement"],false);assert_eq!(compatibility["backend_command_requested"],false);assert_eq!(compatibility["current_backend_role"],"version_context_only");assert!(compatibility["status_report"].is_null());
        // Negative helper probes never save or sign a task. Genuine upgrade
        // success above still requires the original authenticated A lifecycle.
        let backend_pin=ReadOnlyFile::open(&c.backend).unwrap();
        let mut wrong_fact=doc.clone();wrong_fact["report"]["objects"][0]["fact"]["sha256"]=json!("0".repeat(64));wrong_fact["report"]["result"]["items"][0]["fact"]=wrong_fact["report"]["objects"][0]["fact"].clone();
        assert!(authenticated_completed_quality_readonly(&c,&wrong_fact,&backend_pin).err().expect("changed source fact must be held").contains("音乐文件"));
        let mut wrong_evidence=doc.clone();wrong_evidence["report"]["objects"][0]["quality"]=json!({"source_authenticity":"confirmed"});assert!(authenticated_completed_quality_readonly(&c,&wrong_evidence,&backend_pin).is_err());
        let mut wrong_scope=doc.clone();wrong_scope["report"]["result"]["requested_paths"]=json!([source,source]);assert!(authenticated_completed_quality_readonly(&c,&wrong_scope,&backend_pin).is_err());
        let after_open=c.last.clone();let continue_error=c.perform(Action::ContinueRecent{},&|_|{}).err().expect("readonly compatibility must not grant continuation authority");assert!(continue_error.contains("后台工具已更新"));assert_eq!(c.last,after_open);assert!(guard_reopened(&c).err().expect("writes still need fresh current authority").contains("后台工具已更新"));
        assert_eq!(load(&c,id).unwrap(),doc);verify_old();old_pin.check().unwrap();input_pin.check().unwrap();for pin in package_pins{pin.check().unwrap();}
        if let Ok(output)=std::env::var("MIXTAPE_COMPLETED_UPGRADE_OUTPUT"){
            let output=PathBuf::from(output);data_directory(&output).unwrap();assert!(output.to_string_lossy().to_ascii_lowercase().starts_with("f:"));fs::create_dir(&output).expect("test output must be fresh");
            acquisition::save(&output.join("OPENED_VIEW.json"),&opened).unwrap();
            acquisition::save(&output.join("WORKFLOW_PROOF.json"),&json!({"status":"PASS","fixture":input,"fixture_sha256":input_pin.fact()["sha256"],"record_sha256":fixture["record"]["sha256"],"state":state,"historical_backend_sha256":backends[0].1,"current_backend_sha256":backends[1].1,"old_files_preserved":true,"old_signature_valid":true,"same_source_scope":true,"continuation_authority":false,"source_write":false,"rb_write":false,"network":"NOT_RUN","native_GUI":"NOT_RUN","audio_IO":"readonly source SHA/FileID/size and signed retained evidence; not zero IO","historical_measurement":true,"current_measurement":false,"backend_command_requested":false,"source_quality_accuracy":"NOT_TESTED"})).unwrap();
        }
    }


    fn completed_library_quality_candidate_shape() -> Value {
        json!({"tool":"health","imported_legacy":false,"source_write":false,"rb_write":false,"automatic_apply":false,
            "library_context":{"run":"F:/owned/old-auto","session_sha256":"a".repeat(64),"database_sha256":"b".repeat(64),"inventory":"F:/owned/inventory.json","inventory_sha256":"c".repeat(64),"playlist_ids":["p1","p2"]},
            "report":{"schema":"mixtape.guided-user-report.v1","adapter_task":"audit","source_mode":"library","status":"selected_quality_result","execution_status":"completed","exit_code":0,"overall_complete":false,"production_accepted":false,
                "source_write":false,"rb_write":false,"quality_session":"F:/owned/quality-scan","inventory":"F:/owned/inventory.json","adapter_database_sha256":"b".repeat(64),"adapter_playlist_ids":["p1","p2"],"selected_ids":["2","3"],
                "scope_execution":{"playlist_ids":["p1","p2"],"entire_scope":true,"audio_started":true,"whole_library_complete":false},
                "worklist_scope":{"schema":"mixtape.library-worklist-scope.v1","mode":"playlists","playlist_ids":["p1","p2"],"eligible_ids":["2","3"],"positions":[{"playlist_ref":"p1","ordinal":1,"object_refs":["a"]}]},
                "objects":[{"object_ref":"a","track_id":"2","uuid":"u","path":"F:/source.mp3"}],
                "result":{"schema":"mixtape.health-scan-result.v1","status":"completed","exit_code":0,"source_write":false,"rb_write":false,"requested_paths":["F:/source.mp3"],"items":[{"fact":{"path":"F:/source.mp3"}}]}}})
    }
    #[test]
    fn completed_native_library_quality_is_a_candidate_for_authenticated_readonly_view() {
        assert!(completed_native_library_quality_readonly_eligible(&completed_library_quality_candidate_shape()),
            "RED: a genuine native completed library result needs its own authenticated readonly reader");
    }
    #[test]
    fn completed_library_quality_requires_typed_native_provenance_and_false_write_flags() {
        let valid=completed_library_quality_candidate_shape();
        let mut missing=valid.clone();missing.as_object_mut().unwrap().remove("imported_legacy");assert!(!completed_native_library_quality_readonly_eligible(&missing));
        for value in [Value::Null,json!(true),json!("false"),json!(0)] {
            let mut bad=valid.clone();bad["imported_legacy"]=value;assert!(!completed_native_library_quality_readonly_eligible(&bad));
        }
        for level in ["record","report","result"] {
            for field in ["source_write","rb_write"] {
                for value in [Value::Null,json!(true),json!("false"),json!(0)] {
                    let mut bad=valid.clone();match level {"record"=>bad[field]=value,"report"=>bad["report"][field]=value,_=>bad["report"]["result"][field]=value};
                    assert!(!completed_native_library_quality_readonly_eligible(&bad),"{level}:{field} must remain strictfalse");
                }
            }
        }
    }
    #[test]
    fn library_quality_coverage_partial_or_unanchored_documents_cannot_claim_readonly_measurements() {
        let valid=completed_library_quality_candidate_shape();
        for status in ["historical_quality_coverage","quality_scope_preview","quality_scope_empty","cancelled","partial","verified"] {
            let mut bad=valid.clone();bad["report"]["status"]=json!(status);assert!(!completed_native_library_quality_readonly_eligible(&bad));
        }
        for (field,value) in [("execution_status",json!("partial")),("exit_code",json!("0")),("source_mode",json!("local")),("adapter_task",json!("convert")),("quality_session",Value::Null),("inventory",Value::Null),("result",Value::Null),("automatic_cover",json!({})),("outputs",json!([]))] {
            let mut bad=valid.clone();bad["report"][field]=value;assert!(!completed_native_library_quality_readonly_eligible(&bad));
        }
        for field in ["library_context","tool"] {let mut bad=valid.clone();bad[field]=Value::Null;assert!(!completed_native_library_quality_readonly_eligible(&bad));}
    }

    #[test]
    fn completed_library_quality_prepare_candidate_uses_the_same_readonly_contract() {
        let mut doc=completed_library_quality_candidate_shape();doc["tool"]=json!(Tool::Prepare);doc["report"]["adapter_task"]=json!("localcheck");
        assert!(completed_native_library_quality_readonly_eligible(&doc));doc["report"]["adapter_task"]=json!("audit");assert!(!completed_native_library_quality_readonly_eligible(&doc));
    }
    #[test]
    fn derived_library_quality_session_hash_pair_cannot_rebind_signed_selection_or_inputs() {
        let doc=completed_library_quality_candidate_shape();let inputs=json!({"inventory":{"path":doc["report"]["inventory"],"sha256":"c".repeat(64)},"audit":{"path":"F:/audit.json","sha256":"d".repeat(64)},"historical":{"path":"F:/historical.json","sha256":"e".repeat(64)}});
        let auto=json!({"inventory":inputs["inventory"]});let mut context=json!({"quality_inputs":inputs});context["quality_inputs"]["inventory"]["path"]=json!("F:/prior-copy/inventory.json");
        let q=json!({"schema":"mixtape.quality-session.v1","version":"quality.1","session":doc["report"]["quality_session"],"owned_workdir":Path::new(text(&doc["report"],"quality_session").unwrap()).parent().unwrap(),"empty_scope_completed":false,"playlist_ids":["p1","p2"],"playlist_id":null,"selected_ids":["2","3"],"entire_scope":true,"inputs":auto["inventory"]});
        let mut q=q;q["inputs"]=inputs;
        let digest=huaidj_batch_workflow::hash(&serde_json::to_vec(&q).unwrap());let fact=json!({"sha256":digest});let binding=json!({"quality_session_sha256":digest});
        assert_eq!(validate_library_history_selection(&doc,&q,&binding,&fact,&auto,&context).unwrap(),vec!["p1".to_owned(),"p2".to_owned()]);
        for case in ["selected_ids","playlist_ids","inventory","audit","historical","entire_scope"] {
            let mut bad=q.clone();match case {
                "selected_ids"=>bad[case]=json!(["outside"]),"playlist_ids"=>bad[case]=json!(["p2"]),"entire_scope"=>bad[case]=json!(false),
                _=>bad["inputs"][case]["path"]=json!("F:/other-input.json")
            }
            let new_digest=huaidj_batch_workflow::hash(&serde_json::to_vec(&bad).unwrap());let new_fact=json!({"sha256":new_digest});let new_binding=json!({"quality_session_sha256":new_digest});
            assert!(validate_library_history_selection(&doc,&bad,&new_binding,&new_fact,&auto,&context).is_err(),"derived {case} plus matching hash pair must not rebind authentic inputs or scope");
        }
    }
    #[test]
    #[ignore = "Requires root-pinned actual A13 Health multi-playlist scan and genuine A13/B11 packages; no native window"]
    fn real_completed_multiplaylist_quality_opens_historical_after_backend_upgrade() {
        fn state_json_paths(root:&Path) -> BTreeSet<PathBuf> {
            let mut paths=BTreeSet::new();let mut pending=vec![root.to_owned()];
            while let Some(dir)=pending.pop(){for entry in fs::read_dir(dir).unwrap(){let entry=entry.unwrap();let kind=entry.file_type().unwrap();assert!(!kind.is_symlink());let path=entry.path();if kind.is_dir(){pending.push(path);}else if path.extension().is_some_and(|e|e.eq_ignore_ascii_case("json")){paths.insert(path);}}}
            paths
        }
        fn pinned_fixture(reference:&Value)->ReadOnlyFile {
            let path=PathBuf::from(text(reference,"path").unwrap());data_directory(&path).unwrap();assert!(path.to_string_lossy().to_ascii_lowercase().starts_with("f:"));
            let pin=ReadOnlyFile::open(&path).unwrap();assert_eq!(pin.fact()["sha256"],reference["sha256"]);assert_eq!(pin.fact()["bytes"],reference["bytes"]);pin.check().unwrap();pin
        }
        let input=PathBuf::from(std::env::var("MIXTAPE_LIBRARY_UPGRADE_FIXTURE").expect("actual pinned fixture required"));data_directory(&input).unwrap();assert!(input.to_string_lossy().to_ascii_lowercase().starts_with("f:"));
        let input_pin=ReadOnlyFile::open(&input).unwrap();assert_eq!(input_pin.fact()["sha256"],json!(std::env::var("MIXTAPE_LIBRARY_UPGRADE_FIXTURE_SHA256").expect("root fixture SHA required")));
        let fixture=input_pin.json().unwrap();assert_eq!(fixture["schema"],"mixtape.completed-library-quality-upgrade-fixture.v1");assert_eq!(fixture["key_copied"],false);assert_eq!(fixture["source_write"],false);assert_eq!(fixture["rb_write"],false);assert_eq!(fixture["native_GUI"],"NOT_RUN");
        let state=PathBuf::from(text(&fixture,"state").unwrap());data_directory(&state).unwrap();assert!(state.to_string_lossy().to_ascii_lowercase().starts_with("f:"));
        let output=PathBuf::from(std::env::var("MIXTAPE_LIBRARY_UPGRADE_OUTPUT").expect("fresh F consumer output required"));data_directory(&output).unwrap();assert!(output.to_string_lossy().to_ascii_lowercase().starts_with("f:"));fs::create_dir(&output).expect("consumer output must be fresh");
        let mut retained=vec![];let mut backends=vec![];
        for role in ["A","B"] {
            let package=&fixture["packages"][role];let dir=PathBuf::from(text(package,"package").unwrap());data_directory(&dir).unwrap();assert!(dir.starts_with(releases_root()));
            let manifest_pin=pinned_fixture(&package["manifest"]);let manifest=manifest_pin.json().unwrap();assert_eq!(PathBuf::from(text(&package["manifest"],"path").unwrap()),dir.join("PACKAGE_MANIFEST.json"));
            for name in ["HuaiDJPrepare.exe","HuaiDJLibraryHealth.exe","frontend-runtime.json"] {
                let file=&package["files"][name];let pin=pinned_fixture(file);assert_eq!(PathBuf::from(text(file,"path").unwrap()),dir.join(name));
                let member=manifest["files"].as_array().unwrap().iter().find(|m|m["relative_path"]==name).expect("controller-pinned manifest member");assert_eq!(member["sha256"],file["sha256"]);assert_eq!(member["bytes"],file["bytes"]);
                if name=="HuaiDJPrepare.exe" {backends.push((role,dir.join(name),file["sha256"].clone()));}retained.push(pin);
            }
            let runtime=super::super::startup::Runtime::load(&dir).unwrap();assert_eq!(runtime.readback(Tool::Health).unwrap()["status"],"CONFIGURATION_VERIFIED");retained.push(manifest_pin);
        }
        assert_eq!(backends.len(),2);assert_ne!(backends[0].2,backends[1].2,"distinct genuine package identities, not assumed revision order");
        let old_pin=pinned_fixture(&fixture["old_files"]);let old=old_pin.json().unwrap();assert_eq!(old["schema"],"mixtape.completed-library-quality-old-files.v1");assert_eq!(old["private_anchor_contents_read_or_copied"],false);
        for reference in old["files"].as_array().unwrap() {retained.push(pinned_fixture(reference));}
        let record_pin=pinned_fixture(&fixture["record"]);let id=text(&fixture,"record_id").unwrap();assert_eq!(PathBuf::from(text(&fixture["record"],"path").unwrap()),state.join("最近处理").join(id).join("record.json"));
        let reference_controller=Controller::new(Tool::Health,backends[0].1.clone(),state.clone()).unwrap();let doc=load(&reference_controller,id).unwrap();assert_eq!(doc["tool"],json!(Tool::Health));assert_eq!(doc["imported_legacy"].as_bool(),Some(false));assert_eq!(doc["backend"]["sha256"],backends[0].2);assert_eq!(doc["report"],fixture["completed_report"]);assert_eq!(doc["library_context"],fixture["library_context"]);
        let original=&doc["report"];assert_eq!(original["adapter_task"],"audit");assert_eq!(original["source_mode"],"library");assert_eq!(original["execution_status"],"completed");assert_eq!(original["exit_code"].as_i64(),Some(0));assert_eq!(original["result"]["status"],"completed");assert_eq!(original["source_write"].as_bool(),Some(false));assert_eq!(original["rb_write"].as_bool(),Some(false));
        assert_eq!(original["worklist_scope"]["playlist_ids"],json!(["p1","p2"]));assert_eq!(original["worklist_scope"]["positions"],fixture["placements"]);assert_eq!(original["worklist_scope"]["positions"].as_array().unwrap().len(),5);assert_eq!(original["result"]["items"].as_array().unwrap().len(),2);
        for object in original["objects"].as_array().unwrap() {assert_eq!(object["manual_rating"],object["protected"]["manual_rating"]["value"]);assert_eq!(object["notes"],object["protected"]["notes"]["value"]);assert_eq!(object["version"],object["protected"]["version"]);assert_eq!(object["source_authenticity"],"unknown");}
        // Preserve the actual same-version observation before source expectations.
        // This is archived A13 product output, not a second scan or synthetic result.
        let same_pin=pinned_fixture(&fixture["same_backend_open"]["full_response"]);let same=same_pin.json().unwrap();let same_report=&same["views"].as_array().unwrap().last().unwrap()["report"];
        assert_eq!(same_report["recent_opened"]["verified"],true);assert!(same_report["result"].is_null());assert_eq!(fixture["same_backend_open"]["measurement_result_retained"],false);
        acquisition::save(&output.join("SAME_VERSION_OPEN_OBSERVATION.json"),&json!({"basis":"archived genuine A13 same-version OpenRecent; no repeated backend call","response":fixture["same_backend_open"]["full_response"],"product_verified":true,"measurement_result_retained":false,"record":fixture["record"]})).unwrap();retained.push(same_pin);
        // Mutated private-helper inputs are never saved, signed or treated as
        // valid records. Each contradicts the unchanged authentic proof chain.
        let negative_backend=ReadOnlyFile::open(&backends[1].1).unwrap();let mut rejected=vec![];
        for case in ["scope","protected","snapshot_reference","source_fact","legacy"] {
            let mut bad=doc.clone();match case {
                "scope"=>bad["report"]["scope_execution"]["playlist_ids"]=json!(["p2"]),
                "protected"=>bad["report"]["objects"][0]["protected"]["manual_rating"]["value"]=json!(999),
                "snapshot_reference"=>bad["library_context"]["inventory_sha256"]=json!("0".repeat(64)),
                "source_fact"=>{bad["report"]["result"]["items"][0]["fact"]["sha256"]=json!("0".repeat(64));bad["report"]["objects"][0]["fact"]=bad["report"]["result"]["items"][0]["fact"].clone();},
                _=>bad["imported_legacy"]=json!(true)
            }
            let error=authenticated_completed_library_quality_readonly(&reference_controller,&bad,&negative_backend).err().expect("contradicting historical evidence must be rejected");
            rejected.push(json!({"case":case,"rejected":true,"error":error,"signed_or_saved":false}));
        }
        acquisition::save(&output.join("NEGATIVE_READBACK.json"),&json!({"cases":rejected,"old_signature_not_replaced":true,"source_write":false,"rb_write":false})).unwrap();
        let records_before=dirs(&state.join("最近处理")).unwrap();let mut case_count=0;
        let state_json_before=state_json_paths(&state);
        // B first yields the actual pre-fix backend gate failure without calling
        // Status or creating a new session. GREEN must then support A and B too.
        for index in [1usize,0usize] {
            for current_library in [None,Some(json!({"database_sha256":"controlled-unrelated-current-view","objects":[{"object_ref":"current-only"}],"worklist_scope":{"playlist_ids":["current-only"]}}))] {
                let (role,backend,sha)=&backends[index];let mut c=Controller::new(Tool::Health,backend.clone(),state.clone()).unwrap();c.library=current_library.clone();c.last=Some(json!({"prior_view":"must remain on failed verification"}));let previous=c.last.clone();
                let result=c.perform(Action::OpenRecent{id:id.into()},&|_|{});for pin in &retained {pin.check().unwrap();}record_pin.check().unwrap();
                let case_name=format!("{}-{}",role,if current_library.is_some(){"current"}else{"cold"});
                let observation=json!({"case":case_name,"backend_sha256":sha,"opened":result.is_ok(),"error":result.as_ref().err(),"current_library_preserved":c.library==current_library,"original_result_retained":c.last.as_ref().is_some_and(|r|r["result"]==original["result"]),"view":c.snapshot()});
                acquisition::save(&output.join(format!("{case_name}.json")),&observation).unwrap();
                if result.is_err(){assert_eq!(c.last,previous,"failed compatibility must preserve prior view");assert_eq!(c.library,current_library);}
                result.expect("native completed multi-playlist measurements must reopen readonly with both same and different backend identities");
                let report=c.last.as_ref().unwrap();for field in ["result","objects","placements","playlists","worklist_scope","selected_ids","scope_execution","quality_session","inventory","adapter_database_sha256"] {assert_eq!(report[field],original[field],"preserve original {field}");}
                assert_eq!(c.library,current_library,"historical view must never replace current library");assert_eq!(report["recent_opened"]["verified"],true);assert_eq!(report["recent_opened"]["automatic_processing"],false);assert!(report["recent_opened"]["continuation"].is_null());
                let compatibility=&report["recent_opened"]["readonly_backend_compatibility"];assert_eq!(compatibility["mode"],"authenticated_historical_library_quality_readonly");assert_eq!(compatibility["historical_backend"],doc["backend"]);assert_eq!(compatibility["current_backend"]["sha256"],*sha);assert_eq!(compatibility["historical_measurement"],true);
                for field in ["current_measurement","backend_command_requested","processing_authority","fresh_scan_requested","source_write","rb_write"] {assert_eq!(compatibility[field].as_bool(),Some(false),"{field} grants no processing");}
                assert_eq!(dirs(&state.join("最近处理")).unwrap(),records_before);assert_eq!(load(&c,id).unwrap(),doc);
                assert_eq!(state_json_paths(&state),state_json_before,"readonly open must create no state JSON");
                let status=c.perform(Action::Status{},&|_|{}).expect("normal Status on historical library view must remain readonly and preserve measurements");
                for pin in &retained{pin.check().unwrap();}record_pin.check().unwrap();
                let status_report=c.last.as_ref().unwrap();
                for field in ["result","objects","placements","playlists","worklist_scope","selected_ids","scope_execution","quality_session","inventory","adapter_database_sha256"] {assert_eq!(status_report[field],original[field],"Status preserves original {field}");}
                assert_eq!(c.library,current_library);assert_eq!(c.reopened_task.as_deref(),Some(id));assert_eq!(status_report["recent_opened"]["verified"],true);
                assert_eq!(status_report["recent_opened"]["readonly_backend_compatibility"]["mode"],"authenticated_historical_library_quality_readonly");
                for field in ["current_measurement","backend_command_requested","processing_authority","fresh_scan_requested","source_write","rb_write"] {assert_eq!(status_report["recent_opened"]["readonly_backend_compatibility"][field].as_bool(),Some(false));}
                assert_eq!(state_json_paths(&state),state_json_before,"Status must not create jobs/checkpoints/state JSON");assert_eq!(load(&c,id).unwrap(),doc);
                acquisition::save(&output.join(format!("{case_name}-status.json")),&json!({"status":"PASS","view":status,"full_result_preserved":true,"current_library_preserved":true,"reopened_task":id,"new_state_JSON":false,"backend_command_requested":false})).unwrap();

                if index==1 {let after=c.last.clone();assert!(c.perform(Action::ContinueRecent{},&|_|{}).unwrap_err().contains("后台工具已更新"));assert_eq!(c.last,after);assert!(guard_reopened(&c).err().expect("old processing gate remains strict").contains("后台工具已更新"));}
                case_count+=1;
            }
        }
        assert_eq!(case_count,4);for pin in &retained {pin.check().unwrap();}record_pin.check().unwrap();old_pin.check().unwrap();input_pin.check().unwrap();
        acquisition::save(&output.join("WORKFLOW_PROOF.json"),&json!({"status":"PASS","fixture":input_pin.fact(),"record":fixture["record"],"cases":case_count,"Status_cases":case_count,"new_state_JSON":false,"old_files_preserved":true,"old_signature_valid":true,"playlist_ids":fixture["playlist_ids"],"positions":5,"objects":2,"current_library_preserved":true,"historical_measurement":true,"current_measurement":false,"processing_authority":false,"backend_command_requested":false,"source_write":false,"rb_write":false,"native_GUI":"NOT_RUN","network":"NOT_RUN","quality_accuracy":"NOT_TESTED","audio_IO":"readonly SHA/FileID/size verification; no decode/rescan"})).unwrap();
    }

    fn local_quality_cache_application_version() -> String {
        // The SDK's metadata-only version branch performs no process/file IO.
        let (code, version) = huaidj_audio_prepare::cli(&["--version".into(), "--json".into()]);
        assert_eq!(code, 0);
        assert_eq!(version["schema"], "mixtape.prepare-version.v1");
        version["version"].as_str().unwrap().into()
    }
    fn local_quality_cache_shape_only() -> Value {
        // Policy/type fixture only: no measurements, saved record, signatures,
        // files or audio are created. These declarations never reach a backend.
        let paths = ["F:/typed-local-cache/a.wav", "F:/typed-local-cache/b.flac"];
        let items: Vec<Value> = paths.iter().enumerate().map(|(index, path)| {
            let fact=json!({"path":path,"sha256":"b".repeat(64),"bytes":64,"file_id":format!("typed-{index}")});
            json!({"fact":fact,"cache_reused":false,"taste_rating":null,
                "scan":{"path":path,"status":"success","observed_sha256":"b".repeat(64),"observed_size_bytes":64},
                "scan_report":{"path":format!("F:/typed-local-cache/state/scan/report-{index}.json"),"sha256":"c".repeat(64)},
                "precision_probe":{"path":format!("F:/typed-local-cache/state/scan/precision-{index}.json"),"sha256":"d".repeat(64)},
                "spectrum_process":{"path":format!("F:/typed-local-cache/state/scan/process-{index}.json"),"sha256":"e".repeat(64)},
                "spectrum":{"state":"measured","source_authenticity":"unknown"},
                "spectrum_source":{"path":format!("F:/typed-local-cache/state/scan/pcm-{index}.bin"),"sha256":"f".repeat(64)},
                "quality":{"source_authenticity":"unknown","taste_rating":null}})
        }).collect();
        let objects: Vec<Value> = items.iter().map(|item|json!({"path":item["fact"]["path"],"fact":item["fact"],"scan":item["scan"],"spectrum":item["spectrum"],"quality":item["quality"]})).collect();
        let key_inputs=json!({"key_file":null,"key_database":null});
        let backend=json!({"path":"F:/typed-local-cache/backend.exe","sha256":"a".repeat(64),"bytes":64,"file_id":"typed-backend"});
        let pins=json!([{"path":"F:/typed-local-cache/state/scan/scanned/health-result.json","sha256":"9".repeat(64),"bytes":64,"file_id":"typed-result"}]);
        let result=json!({"schema":"mixtape.health-scan-result.v1","version":local_quality_cache_application_version(),"analysis_version":"spectrum.1","cache_contract_version":"quality-cache.2",
            "status":"completed","exit_code":0,"source_write":false,"rb_write":false,"purchase":false,"source_authenticity":"unknown",
            "tools_sha256":"8".repeat(64),"request_sha256":"7".repeat(64),"items":items,"requested_paths":paths,"fresh_scanner_batches":1,"cache_reused":0});
        let report=json!({"schema":"mixtape.guided-user-report.v1","adapter_task":"localcheck","status":"completed","exit_code":0,"adapter_exit_code":0,
            "session":"F:/typed-local-cache/state/scan","scan_session":"F:/typed-local-cache/state/scan","health_result":"F:/typed-local-cache/state/scan/scanned/health-result.json",
            "source_write":false,"rb_write":false,"objects":objects,"result":result});
        json!({"schema":"mixtape.dj-recent-task.v1","owned_workdir":"F:/typed-local-cache/state","session":"F:/typed-local-cache/state/最近处理/task-typed",
            "task_session":"F:/typed-local-cache/state/scan","tool":"prepare","imported_legacy":false,"library_context":null,
            "automatic_apply":false,"source_write":false,"rb_write":false,"key_inputs":key_inputs,
            "backend":backend,"files":paths,"pins":pins,"report":report})
    }
    #[test]
    fn local_native_quality_cache_accepts_current_completed_ordinary_overlap() {
        let doc=local_quality_cache_shape_only();let paths=vec![PathBuf::from("F:/typed-local-cache/a.wav"),PathBuf::from("F:/typed-local-cache/b.flac")];
        assert!(local_quality_cache_eligible(&doc,&paths,&"a".repeat(64),&local_quality_cache_application_version()),"native completed current-version ordinary history should supply a cache candidate");
        assert_eq!(doc["report"]["result"]["source_authenticity"],"unknown");
    }
    #[test]
    fn local_native_quality_cache_accepts_subset_without_restoring_removed_sources() {
        let doc=local_quality_cache_shape_only();let paths=vec![PathBuf::from("F:/typed-local-cache/b.flac")];let before=paths.clone();
        assert!(local_quality_cache_eligible(&doc,&paths,&"a".repeat(64),&local_quality_cache_application_version()),"a subset may reuse matching items without reopening removed old audio");
        assert_eq!(paths,before);assert_eq!(doc["report"]["result"]["requested_paths"].as_array().unwrap().len(),2);
    }
    #[test]
    fn local_native_quality_cache_accepts_added_file_mixed_with_unchanged_overlap() {
        let doc=local_quality_cache_shape_only();let paths=vec![PathBuf::from("F:/typed-local-cache/a.wav"),PathBuf::from("F:/typed-local-cache/new.ape")];let before=paths.clone();
        assert!(local_quality_cache_eligible(&doc,&paths,&"a".repeat(64),&local_quality_cache_application_version()),"old matching items and newly added fresh items share one exact current selection");
        assert_eq!(paths,before);assert!(!doc["report"]["result"]["requested_paths"].as_array().unwrap().iter().any(|p|p=="F:/typed-local-cache/new.ape"));
    }
    #[test]
    fn local_native_quality_cache_rejects_disjoint_empty_and_duplicate_selection() {
        let doc=local_quality_cache_shape_only();let version=local_quality_cache_application_version();
        for paths in [vec![],vec![PathBuf::from("F:/typed-local-cache/unrelated.mp3")],vec![PathBuf::from("F:/typed-local-cache/a.wav"),PathBuf::from("F:/typed-local-cache/a.wav")]] {
            assert!(!local_quality_cache_eligible(&doc,&paths,&"a".repeat(64),&version));
        }
    }
    #[test]
    fn local_native_quality_cache_rejects_untyped_legacy_partial_writes_versions_and_scope() {
        let valid=local_quality_cache_shape_only();let selected=vec![PathBuf::from("F:/typed-local-cache/a.wav")];let version=local_quality_cache_application_version();
        let reject=|doc:&Value|assert!(!local_quality_cache_eligible(doc,&selected,&"a".repeat(64),&version));
        for field in ["imported_legacy","automatic_apply","source_write","rb_write"] {
            for value in [Value::Null,json!(true),json!("false"),json!(0)] {let mut bad=valid.clone();bad[field]=value;reject(&bad);}
            let mut bad=valid.clone();bad.as_object_mut().unwrap().remove(field);reject(&bad);
        }
        for field in ["source_write","rb_write"] {
            for value in [Value::Null,json!(true),json!("false")] {let mut bad=valid.clone();bad["report"][field]=value.clone();reject(&bad);let mut bad=valid.clone();bad["report"]["result"][field]=value;reject(&bad);}
        }
        for status in ["partial","cancelled","checkpoint","unknown"] {let mut bad=valid.clone();bad["report"]["result"]["status"]=json!(status);reject(&bad);let mut bad=valid.clone();bad["report"]["status"]=json!(status);reject(&bad);}
        for task in ["audit","convert","filecovers","cover","organize"] {let mut bad=valid.clone();bad["report"]["adapter_task"]=json!(task);reject(&bad);}
        for (field,value) in [("schema",json!("foreign.result")),("version",json!("older-or-unknown")),("analysis_version",json!("spectrum.unknown")),("cache_contract_version",json!("quality-cache.1")),("exit_code",json!(4))] {
            let mut bad=valid.clone();bad["report"]["result"][field]=value;reject(&bad);
            let mut bad=valid.clone();bad["report"]["result"].as_object_mut().unwrap().remove(field);reject(&bad);
        }
        for field in ["items","requested_paths"] {let mut bad=valid.clone();bad["report"]["result"][field]=json!([]);reject(&bad);let mut bad=valid.clone();bad["report"]["result"][field]=Value::Null;reject(&bad);}
        let mut bad=valid.clone();bad["backend"]["sha256"]=json!("0".repeat(64));reject(&bad);
        let mut bad=valid.clone();bad["tool"]=json!("health");reject(&bad);
        let mut bad=valid.clone();bad["library_context"]=json!({"inventory":"old-library"});reject(&bad);
        let mut bad=valid.clone();bad["report"]["source_mode"]=json!("library");reject(&bad);
        let mut bad=valid.clone();bad["report"]["quality_session"]=json!("old-library-quality");reject(&bad);
        let mut bad=valid.clone();bad["report"]["outputs"]=json!([{"path":"processing-output.wav"}]);reject(&bad);
        let mut bad=valid.clone();bad["report"]["result"]["requested_paths"]=json!(["F:/typed-local-cache/a.wav","F:/typed-local-cache/a.wav"]);reject(&bad);
        let mut bad=valid.clone();bad["report"]["result"]["items"][0]["fact"]["path"]=json!("F:/typed-local-cache/outside.wav");reject(&bad);
        for field in ["decoded_source","unpack_error"] {let mut bad=valid.clone();bad["report"]["result"]["items"][0][field]=json!({"unsupported_encrypted_origin":true});reject(&bad);}
        let mut bad=valid.clone();bad["report"]["result"]["requested_paths"][0]=json!("F:/typed-local-cache/a.ncm");bad["report"]["result"]["items"][0]["fact"]["path"]=json!("F:/typed-local-cache/a.ncm");bad["files"][0]=json!("F:/typed-local-cache/a.ncm");
        assert!(!local_quality_cache_eligible(&bad,&[PathBuf::from("F:/typed-local-cache/a.ncm")],&"a".repeat(64),&version));
    }
    #[test]
    #[ignore = "Requires root-pinned genuine E14 completed ordinary scan and same .14 backend; no native window"]
    fn real_cold_local_quality_scan_reuses_signed_ordinary_measurement() {
        fn pin_fact(reference:&Value)->(ReadOnlyFile,PathBuf) {
            let path=PathBuf::from(text(reference,"path").unwrap());data_directory(&path).unwrap();assert!(path.to_string_lossy().to_ascii_lowercase().starts_with("f:"));
            let pin=ReadOnlyFile::open(&path).unwrap();assert_eq!(pin.fact()["sha256"],reference["sha256"]);assert_eq!(pin.fact()["bytes"],reference["bytes"]);pin.check().unwrap();(pin,path)
        }
        let input=PathBuf::from(std::env::var("MIXTAPE_LOCAL_QUALITY_CACHE_FIXTURE").expect("root-pinned genuine local scan fixture required"));data_directory(&input).unwrap();assert!(input.to_string_lossy().to_ascii_lowercase().starts_with("f:"));
        let input_pin=ReadOnlyFile::open(&input).unwrap();assert_eq!(input_pin.fact()["sha256"],json!(std::env::var("MIXTAPE_LOCAL_QUALITY_CACHE_FIXTURE_SHA256").expect("fixture SHA required")));
        let fixture=input_pin.json().unwrap();assert_eq!(fixture["schema"],"mixtape.cold-local-quality-cache-fixture.v1");
        for flag in ["key_copied","source_write","rb_write"] {assert_eq!(fixture[flag].as_bool(),Some(false));}assert_eq!(fixture["native_GUI"],"NOT_RUN");
        let state=PathBuf::from(text(&fixture,"state").unwrap());data_directory(&state).unwrap();assert!(state.to_string_lossy().to_ascii_lowercase().starts_with("f:"));
        let output=PathBuf::from(std::env::var("MIXTAPE_LOCAL_QUALITY_CACHE_OUTPUT").expect("fresh F consumer output required"));data_directory(&output).unwrap();assert!(output.to_string_lossy().to_ascii_lowercase().starts_with("f:"));fs::create_dir(&output).expect("consumer output must be fresh");
        let mut retained=vec![];let package=&fixture["package"];let dir=PathBuf::from(text(package,"package").unwrap());data_directory(&dir).unwrap();assert!(dir.starts_with(releases_root()));
        let(manifest_pin,manifest_path)=pin_fact(&package["manifest"]);assert_eq!(manifest_path,dir.join("PACKAGE_MANIFEST.json"));let manifest=manifest_pin.json().unwrap();
        for name in ["HuaiDJPrepare.exe","HuaiDJAudioPrepare.exe","frontend-runtime.json"] {
            let reference=&package["files"][name];let(pin,path)=pin_fact(reference);assert_eq!(path,dir.join(name));let member=manifest["files"].as_array().unwrap().iter().find(|m|m["relative_path"]==name).expect("package-pinned member");assert_eq!(member["sha256"],reference["sha256"]);assert_eq!(member["bytes"],reference["bytes"]);retained.push(pin);
        }
        let runtime=super::super::startup::Runtime::load(&dir).unwrap();assert_eq!(runtime.readback(Tool::Prepare).unwrap()["status"],"CONFIGURATION_VERIFIED");retained.push(manifest_pin);
        assert_eq!(fixture["backend"],package["files"]["HuaiDJPrepare.exe"]);let(backend_pin,backend)=pin_fact(&fixture["backend"]);
        let(source_pin,source)=pin_fact(&fixture["source"]);let(record_pin,record_path)=pin_fact(&fixture["record"]);let id=text(&fixture,"record_id").unwrap();assert_eq!(record_path,state.join("最近处理").join(id).join("record.json"));
        let(expected_pin,expected_path)=pin_fact(&fixture["expected_result"]);let expected=expected_pin.json().unwrap();
        let(old_pin,_)=pin_fact(&fixture["old_files"]);let old=old_pin.json().unwrap();assert_eq!(old["schema"],"mixtape.cold-local-quality-cache-old-files.v1");assert_eq!(old["private_anchor_contents_read_or_copied"].as_bool(),Some(false));
        let protected_root=state.parent().expect("controlled state parent");let mut old_paths=BTreeSet::new();for reference in old["files"].as_array().unwrap() {let(pin,path)=pin_fact(reference);assert!(path==source || path.starts_with(protected_root),"old evidence/output must remain inside the original controlled run");assert!(old_paths.insert(path));retained.push(pin);}
        assert!(old_paths.contains(&source));assert!(old_paths.contains(&record_path));assert!(old_paths.contains(&expected_path));
        let mut c=Controller::new(Tool::Prepare,backend.clone(),state.clone()).unwrap();assert!(c.files.is_empty());assert!(c.last.is_none());assert!(c.library.is_none());assert!(c.reopened_task.is_none());
        let doc=load(&c,id).expect("original genuine root HMAC record must verify");assert_eq!(doc["imported_legacy"].as_bool(),Some(false));assert_eq!(doc["backend"]["sha256"],fixture["backend"]["sha256"]);assert_eq!(doc["tool"],json!(Tool::Prepare));
        verify(&c,&doc).unwrap();
        // In-memory contradictions are never saved or re-signed; the genuine
        // producer record and all old byte pins remain the only provenance.
        let mut wrong_provenance=doc.clone();wrong_provenance["imported_legacy"]=json!(true);assert!(origin::verify_recent_task(&state,record_path.parent().unwrap(),&wrong_provenance).is_err());
        let mut wrong_fact=doc.clone();wrong_fact["report"]["result"]["items"][0]["fact"]["sha256"]=json!("0".repeat(64));assert!(origin::verify_recent_task(&state,record_path.parent().unwrap(),&wrong_fact).is_err());
        acquisition::save(&output.join("NEGATIVE_SIGNATURE_READBACK.json"),&json!({"schema":"mixtape.local-quality-cache-signature-negatives.v1","legacy_claim_rejected":true,"changed_source_fact_rejected":true,"signed_or_saved_as_history":false,"original_signature_valid":true,"private_keys_copied":false})).unwrap();
        let original=&doc["report"];assert_eq!(original["adapter_task"],"localcheck");assert!(original["source_mode"].is_null());assert_eq!(original["health_result"],json!(expected_path));assert_eq!(original["result"],expected);
        assert_eq!(expected["status"],"completed");assert_eq!(expected["requested_paths"],json!([source]));assert_eq!(expected["items"].as_array().unwrap().len(),1);let prior=&expected["items"][0];assert_eq!(prior["fact"],source_pin.fact());assert!(prior["decoded_source"].is_null());assert!(prior["unpack_error"].is_null());
        assert_eq!(original["source_write"].as_bool(),Some(false));assert_eq!(original["rb_write"].as_bool(),Some(false));assert_eq!(expected["source_authenticity"],"unknown");
        c.perform(Action::AddFiles{paths:vec![source.clone()]},&|_|{}).unwrap();assert_eq!(c.files,vec![source.clone()]);assert!(c.library.is_none());assert!(c.last.is_none());assert!(c.reopened_task.is_none());
        let result=c.perform(Action::ScanFiles{selected:vec![0]},&|_|{});
        // Keep factual RED output before cache expectations. New selected-scan
        // jobs/checkpoints are legitimate; only immutable OLD inputs must stay.
        for pin in &retained {pin.check().unwrap();}for pin in [&input_pin,&backend_pin,&source_pin,&record_pin,&expected_pin,&old_pin] {pin.check().unwrap();}
        assert_eq!(load(&c,id).unwrap(),doc);assert_eq!(c.files,vec![source.clone()]);assert!(c.library.is_none());assert!(c.reopened_task.is_none());
        acquisition::save(&output.join("COLD_SCAN_OBSERVATION.json"),&json!({"schema":"mixtape.cold-local-quality-cache-observation.v1","fixture":input_pin.fact(),"record":fixture["record"],"backend":fixture["backend"],"source":source_pin.fact(),"scan_returned":result.is_ok(),"error":result.as_ref().err(),"report":c.last,"view":c.snapshot(),"old_files_preserved":true,"original_signature_valid":true,"current_selection_preserved":true,"library_restored":false,"native_GUI":"NOT_RUN","network":"NOT_RUN"})).unwrap();
        result.expect("normal current selected scan must complete");let report=c.last.as_ref().unwrap();let current=&report["result"];
        assert_eq!(report["schema"],"mixtape.guided-user-report.v1");assert_eq!(report["adapter_task"],"localcheck");assert_eq!(report["status"],"completed");assert_eq!(current["status"],"completed");assert_eq!(current["requested_paths"],json!([source]));assert_eq!(current["items"].as_array().unwrap().len(),1);
        assert_eq!(current["cache_reused"].as_u64(),Some(1),"cold same-source/current-version native scan must automatically reuse retained measurement");
        assert_eq!(current["fresh_scanner_batches"].as_u64(),Some(0),"a verified current exact source hit must not launch a fresh scanner batch");let item=&current["items"][0];assert_eq!(item["cache_reused"].as_bool(),Some(true));
        // RED runs legitimately created newer signed measurements. Confirm
        // the exact cache actually consumed, not an assumed first-history path.
        let scan=PathBuf::from(text(report,"scan_session").unwrap());let new_receipt_pin=ReadOnlyFile::open(&scan.join("scan-receipt.json")).unwrap();let new_receipt=new_receipt_pin.json().unwrap();
        let new_request_pin=ReadOnlyFile::open(Path::new(text(&new_receipt,"request").unwrap())).unwrap();assert_eq!(new_request_pin.fact()["sha256"],current["request_sha256"]);assert_eq!(new_receipt["request_sha256"],current["request_sha256"]);let new_request=new_request_pin.json().unwrap();
        let cache_reference=&new_request["cache"];let selected_cache_pin=ReadOnlyFile::open(Path::new(text(cache_reference,"path").unwrap())).unwrap();assert_eq!(selected_cache_pin.fact()["sha256"],cache_reference["sha256"]);let selected_cache=selected_cache_pin.json().unwrap();
        let cached=selected_cache["items"].as_array().unwrap().iter().find(|i|i["fact"]["path"]==json!(source)).expect("actual consumed cache contains only a current source match");
        let selected_record=dirs(&state.join("最近处理")).unwrap().into_iter().rev().find_map(|dir| {
            let id=dir.file_name()?.to_str()?;let doc=load(&c,id).ok()?;
            (doc["report"]["health_result"]==cache_reference["path"] && doc["report"]["result"]==selected_cache).then_some((dir,doc))
        }).expect("consumed cache must remain bound to a genuine native signed recent record");
        assert_eq!(selected_record.1["imported_legacy"].as_bool(),Some(false));assert_eq!(selected_record.1["backend"]["sha256"],fixture["backend"]["sha256"]);let selected_record_pin=ReadOnlyFile::open(&selected_record.0.join("record.json")).unwrap();checked(origin::verify_recent_task(&state,&selected_record.0,&selected_record.1)).unwrap();
        for field in ["fact","scan","spectrum","quality"] {assert_eq!(item[field],prior[field],"original exact technical evidence {field}");}
        for field in ["fact","scan","spectrum","quality","scan_report","precision_probe","spectrum_process","spectrum_source"] {assert_eq!(item[field],cached[field],"exact consumed signed cache evidence {field}");}
        for pin in [&new_receipt_pin,&new_request_pin,&selected_cache_pin,&selected_record_pin] {pin.check().unwrap();}
        acquisition::save(&output.join("SELECTED_CACHE_BINDING.json"),&json!({"schema":"mixtape.cold-local-quality-cache-selection-proof.v1","cache":cache_reference,"signed_record":selected_record_pin.fact(),"old_signature_valid":true,"original_technical_facts_preserved":true,"actual_retained_references_preserved":true,"current_request":new_request_pin.fact(),"original_record":fixture["record"],"selection_policy":"newest useful trusted current-version native measurement; no first-history path assumption"})).unwrap();
        for field in ["version","analysis_version","cache_contract_version","source_authenticity"] {assert_eq!(current[field],expected[field],"retain verified {field}");}
        assert_eq!(item["taste_rating"],Value::Null);for value in [report,current] {assert_eq!(value["source_write"].as_bool(),Some(false));assert_eq!(value["rb_write"].as_bool(),Some(false));}
        for pin in &retained {pin.check().unwrap();}for pin in [&input_pin,&backend_pin,&source_pin,&record_pin,&expected_pin,&old_pin] {pin.check().unwrap();}assert_eq!(load(&c,id).unwrap(),doc);
        acquisition::save(&output.join("WORKFLOW_PROOF.json"),&json!({"schema":"mixtape.cold-local-quality-cache-proof.v1","status":"PASS","fixture":input_pin.fact(),"record":fixture["record"],"backend":fixture["backend"],"source":source_pin.fact(),"cache_reused":1,"fresh_scanner_batches":0,"old_files_preserved":true,"original_signature_valid":true,"exact_current_selection":true,"original_technical_evidence_preserved":true,"library_restored":false,"source_write":false,"rb_write":false,"purchase":false,"native_GUI":"NOT_RUN","network":"NOT_RUN","quality_accuracy":"NOT_TESTED","audio_IO":"readonly source SHA/FileID/size and retained measurement verification; not zero IO"})).unwrap();
    }

    #[test]
    fn local_cache_metadata_contradictions_cannot_authorize_a_candidate() {
        let valid=local_quality_cache_shape_only();let selected=vec![PathBuf::from("F:/typed-local-cache/a.wav")];let version=local_quality_cache_application_version();
        for case in ["unknown_source_mode","missing_bound_pins","duplicate_pins","missing_file_scope","nonempty_source_holds","untyped_source_holds","cache_only","untyped_cache_only","source_authenticity","missing_precision","wrong_aggregate_reuse"] {
            let mut bad=valid.clone();match case {
                "unknown_source_mode"=>bad["report"]["source_mode"]=json!("not-really-local"),
                "missing_bound_pins"=>bad["pins"]=json!([]),
                "duplicate_pins"=>{let pin=bad["pins"][0].clone();bad["pins"]=json!([pin,pin]);},
                "missing_file_scope"=>bad["files"]=json!([]),
                "nonempty_source_holds"=>bad["report"]["result"]["source_access_holds"]=json!([{"path":"unmeasured"}]),
                "untyped_source_holds"=>bad["report"]["result"]["source_access_holds"]=json!("empty"),
                "cache_only"=>bad["report"]["result"]["cache_only"]=json!(true),
                "untyped_cache_only"=>bad["report"]["result"]["cache_only"]=json!("false"),
                "source_authenticity"=>bad["report"]["result"]["source_authenticity"]=json!("confirmed"),
                "missing_precision"=>bad["report"]["result"]["items"][0]["precision_probe"]=Value::Null,
                _=>bad["report"]["result"]["cache_reused"]=json!(1),
            }
            assert!(!local_quality_cache_eligible(&bad,&selected,&"a".repeat(64),&version),"{case} must preserve ordinary fresh fallback");
        }
    }
    #[test]
    fn local_cache_tool_template_requires_all_current_binary_hashes_and_safe_relative_paths() {
        let mut old=json!({"schema":"mixtape.audio-prepare-tools.v2"});let mut template=old.clone();
        for name in ["conversion_ffmpeg","scanner","scanner_manifest","scan_ffmpeg","scan_ffprobe"] {
            old[name]=json!({"path":format!("F:/type-only-tools/{name}"),"sha256":"a".repeat(64)});template[name]=json!({"path":format!("tools/{name}"),"sha256":"a".repeat(64)});
        }
        assert!(local_quality_cache_tools_match(&old,&template));
        for name in ["conversion_ffmpeg","scanner","scanner_manifest","scan_ffmpeg","scan_ffprobe"] {
            let mut changed=template.clone();changed[name]["sha256"]=json!("b".repeat(64));assert!(!local_quality_cache_tools_match(&old,&changed),"drifted {name} cannot reuse old measurements");
            let mut changed=template.clone();changed[name]["path"]=json!("../outside.exe");assert!(!local_quality_cache_tools_match(&old,&changed));
        }
        let mut changed=old.clone();changed["schema"]=json!("foreign-tools.v1");assert!(!local_quality_cache_tools_match(&changed,&template));
    }
    #[test]
    fn local_cache_evidence_lease_rejects_tamper_and_never_opens_a_blocked_old_source() {
        let c=controller();let path=c.state.join("retained-proof.json");fs::write(&path,b"{\"schema\":\"type-only-proof\",\"value\":1}").unwrap();
        let pin=ReadOnlyFile::open(&path).unwrap();let reference=json!({"path":path,"sha256":pin.fact()["sha256"]});drop(pin);let mut pins=vec![];let empty=BTreeSet::new();
        let value=local_quality_cache_document(&c,&reference,&mut pins,&empty).unwrap();assert_eq!(value["value"],1);for pin in &pins{pin.check().unwrap();}drop(pins);
        fs::write(&path,b"{\"schema\":\"type-only-proof\",\"value\":2}").unwrap();assert!(local_quality_cache_document(&c,&reference,&mut vec![],&empty).unwrap_err().contains("已变化"));
        // Missing, removed old audio still fails at the reference-policy gate,
        // before opening it; this is distinct from a current selected SDK miss.
        let removed=c.state.join("removed-old.wav");let blocked=BTreeSet::from([local_quality_cache_path_key(&removed)]);
        let error=local_quality_cache_pin(&c,&removed,&json!("a".repeat(64)),&mut vec![],&blocked,true).unwrap_err();assert!(error.contains("不能重读"));assert!(!removed.exists());
    }

    #[test]
    fn local_cache_precision_process_requires_exact_sdk_arguments_before_dispatch() {
        let source=json!("F:/type-only-audio.wav");let tool=json!({"path":"F:/type-only-ffprobe.exe"});let expected=local_quality_cache_precision_arguments(&source);
        let valid=json!({"executable":tool["path"],"argv":expected,"exit":0,"reaped":true,"terminated":false});
        assert!(local_quality_cache_process_matches(&valid,&tool,&source,Some(&expected)));
        for case in ["extra_argument","missing_flag","wrong_source","reordered_flags"] {
            let mut bad=valid.clone();match case {
                "extra_argument"=>bad["argv"].as_array_mut().unwrap().push(json!("-unapproved-extra")),
                "missing_flag"=>{bad["argv"].as_array_mut().unwrap().remove(2);},
                "wrong_source"=>bad["argv"][5]=json!("F:/another-source.wav"),
                _=>bad["argv"].as_array_mut().unwrap().swap(0,2),
            }
            assert!(!local_quality_cache_process_matches(&bad,&tool,&source,Some(&expected)),"{case} must skip the candidate before the SDK, even with the same parsed probe/stdout");
        }
    }

    #[test]
    fn local_cache_scanner_manifest_binds_actual_backend_tool_hash_size_and_report_version_context() {
        // Type-only contract evidence, no scanner/package files or measurements.
        let sha=json!("a".repeat(64));let scanner=json!({"sha256":sha,"bytes":64});let manifest=json!({"schema":"urn:mixtape:audio-check:package:1","version":"type-only-current-backend-version","exe_sha256":sha,"exe_size_bytes":64});
        assert_eq!(local_quality_cache_scanner_version(&manifest,&scanner,&sha).unwrap(),"type-only-current-backend-version");
        for (field,value) in [("schema",json!("foreign-package")),("exe_sha256",json!("b".repeat(64))),("exe_size_bytes",json!(65)),("version",Value::Null),("version",json!(" "))] {
            let mut bad=manifest.clone();bad[field]=value;assert!(local_quality_cache_scanner_version(&bad,&scanner,&sha).is_err(),"{field} mismatch must keep the cache ineligible");
        }
        let mut wrong_scanner=scanner.clone();wrong_scanner["sha256"]=json!("b".repeat(64));assert!(local_quality_cache_scanner_version(&manifest,&wrong_scanner,&sha).is_err());
        let mut wrong_scanner=scanner.clone();wrong_scanner["bytes"]=Value::Null;assert!(local_quality_cache_scanner_version(&manifest,&wrong_scanner,&sha).is_err());
    }
}
