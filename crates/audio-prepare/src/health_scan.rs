//! Full-library read-only scanning with native scanner batches and content-bound reuse.
use super::*;
use native_prepare::{scanner_identity, NativeTools};
mod encrypted;
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Ref {
    path: PathBuf,
    sha256: String,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: String,
    #[serde(default)]
    owned_workdir: Option<PathBuf>,
    sources: Vec<PathBuf>,
    #[serde(default)]
    roots: Vec<PathBuf>,
    cache: Option<Ref>,
    cancel_marker: Option<PathBuf>,
    #[serde(default)]
    cache_only: bool,
    #[serde(default)]
    key_file: Option<PathBuf>,
    #[serde(default)]
    key_database: Option<PathBuf>,
}
fn health_workdir(q: &Request, launch: &Path, out: &Path) -> Result<PathBuf> {
    let owned = q.owned_workdir.as_deref().unwrap_or(launch);
    validate_owned_output(owned, out)?;
    for root in &q.roots {
        huaidj_conversion_outcome::validate_local_path(root)?;
        if out.starts_with(root) || root.starts_with(out) {
            return Err("health_output_original_root_overlap".into());
        }
    }
    for source in &q.sources {
        huaidj_conversion_outcome::validate_local_path(source)?;
        if source.starts_with(out) {
            return Err("health_output_original_source_overlap".into());
        }
    }
    Ok(owned.to_path_buf())
}
fn document(p: &Path, expected: &str) -> Result<(Lease, Vec<u8>)> {
    document_limit(p, expected, 32 * 1024 * 1024)
}
fn document_limit(p: &Path, expected: &str, max_bytes: u64) -> Result<(Lease, Vec<u8>)> {
    let pin = Lease::open(p)?;
    if pin.fact["sha256"] != expected.to_lowercase() {
        return Err("external_sha_mismatch".into());
    }
    if pin.fact["bytes"].as_u64().unwrap_or(u64::MAX) > max_bytes {
        return Err("document_limit".into());
    }
    let mut f = pin.file.try_clone().map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    f.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    pin.check()?;
    Ok((pin, raw))
}
fn discover(root: &Path, paths: &mut std::collections::BTreeSet<PathBuf>) -> Result<()> {
    let _pin = pin_dirs(root)?;
    for e in fs::read_dir(root).map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        let p = e.path();
        let m = fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
        if m.file_attributes() & 0x400 != 0 {
            return Err("reparse_in_scan_roots".into());
        }
        if m.is_dir() {
            discover(&p, paths)?
        } else if m.is_file()
            && p.extension().and_then(|s| s.to_str()).is_some_and(|s| {
                matches!(
                    s.to_lowercase().as_str(),
                    "wav" | "flac" | "mp3" | "m4a" | "aac" | "aif" | "aiff" | "ogg" | "opus" | "wma" | "wv" | "caf" | "ape" | "ncm"
                ) || huaidj_conversion_core::dj_unpack::is_encrypted_extension(&s.to_lowercase())
            })
        {
            paths.insert(p);
        }
        if paths.len() > 10000 {
            return Err("library_scan_limit_10000".into());
        }
    }
    Ok(())
}
// An unavailable selected song is a hold, not an invented scan item. Unsafe
// paths, reparse points and identity failures still reject the request.
fn source_file(path: &Path) -> Result<Option<Lease>> {
    huaidj_conversion_outcome::validate_local_path(path)?;
    local_absolute(path)?;
    if fs::symlink_metadata(path).is_ok_and(|meta| !meta.is_file()) {
        return Err("ordinary_single_link_file_required".into());
    }
    match Lease::open(path) {
        Ok(pin) => Ok(Some(pin)),
        Err(reason) if reason == "source_io" => Ok(None),
        Err(reason) if reason.starts_with("pin ") => {
            for parent in path.parent().into_iter().flat_map(Path::ancestors) {
                if let Err(error) = fs::symlink_metadata(parent) {
                    if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied)
                        || matches!(error.raw_os_error(), Some(21 | 32 | 33)) {
                        return Ok(None);
                    }
                }
            }
            Err(reason)
        }
        Err(reason) => Err(reason),
    }
}
fn source_hold(path: &Path) -> Value {
    json!({"path":path,"reason":"source_io","state":"unmeasured","audio_measurement":"not_run","source_authenticity":"unknown"})
}
pub(super) fn cli(args: &[String]) -> (i32, Value) {
    let mut created = None;
    let run = (|| -> Result<(i32, Value)> {
        if args.len() != 13 || args[12] != "--json" {
            return Err("usage: health scan --request JSON --request-sha256 SHA --tools JSON --tools-sha256 SHA --out NEW_DIR --json".into());
        }
        let mut f = BTreeMap::new();
        for pair in args[2..12].chunks_exact(2) {
            if !matches!(
                pair[0].as_str(),
                "--request" | "--request-sha256" | "--tools" | "--tools-sha256" | "--out"
            ) || f.insert(pair[0].as_str(), pair[1].as_str()).is_some()
            {
                return Err("invalid_health_options".into());
            }
        }
        if f.len() != 5 {
            return Err("health_options_missing".into());
        }
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let out = Path::new(f["--out"]);
        let (req_pin, raw) = document(Path::new(f["--request"]), f["--request-sha256"])?;
        let q: Request = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        if q.schema != "mixtape.health-scan-request.v1"
            || q.sources.len() > 10000
            || q.roots.len() > 32
        {
            return Err("invalid_health_request".into());
        }
        let cwd = health_workdir(&q, &cwd, out)?;
        let _owned_dirs = pin_dirs(&cwd)?;
        if out.exists() {
            return Ok((
                4,
                json!({"status":"conflict","error":"output_exists","source_write":false}),
            ));
        }
        if let Some(m) = &q.cancel_marker {
            validate_owned_output(&cwd, m)?;
            if !m.starts_with(&cwd) || m.starts_with(out) {
                return Err("cancel_scope".into());
            }
            cancelled(Some(m))?;
        }
        let (tool_pin, tool_raw) = document(Path::new(f["--tools"]), f["--tools-sha256"])?;
        let tools: NativeTools = serde_json::from_slice(&tool_raw).map_err(|e| e.to_string())?;
        let (scanner, manifest, _) = scanner_identity(&tools)?;
        if tools.schema != "mixtape.audio-prepare-tools.v2"
            || tools.scanner.sha256 != scanner
            || tools.scanner_manifest.sha256 != manifest
            || tools.scan_ffmpeg.sha256
                != "05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740"
            || tools.scan_ffprobe.sha256
                != "51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b"
            || tools.scan_ffmpeg.path.parent() != tools.scan_ffprobe.path.parent()
        {
            return Err("untrusted_health_tools".into());
        }
        let tool_pins = vec![
            tool(&tools.scanner)?,
            tool(&tools.scanner_manifest)?,
            tool(&tools.scan_ffmpeg)?,
            tool(&tools.scan_ffprobe)?,
        ];
        let keys = encrypted::Keys::open(q.key_file.as_deref(), q.key_database.as_deref())?;
        let mut paths: std::collections::BTreeSet<_> = q.sources.iter().cloned().collect();
        for root in &q.roots {
            discover(root, &mut paths)?;
        }
        if paths.is_empty() || paths.len() > 10000 {
            return Err("health_sources_empty_or_limit".into());
        }
        let mut cache = BTreeMap::new();
        let mut cache_pin = None;
        let mut cache_declared_merge = false;
        if let Some(c) = &q.cache {
            // Up to 10,000 success records may exceed 32 MiB; only aggregate caches get this limit.
            let (pin, raw) = document_limit(&c.path, &c.sha256, 128 * 1024 * 1024)?;
            let v: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
            if v["schema"] != "mixtape.health-scan-result.v1"
                || v["tools_sha256"] != hash(&tool_raw)
                || v["analysis_version"] != "spectrum.1"
            {
                return Err("cache_contract_or_tools_changed".into());
            }
            cache_declared_merge = declared_merge(&v);
            validate_version(&v, cache_declared_merge)?;
            for item in v["items"].as_array().ok_or("cache_items")? {
                    let old = cache.insert(
                        item["fact"]["path"]
                            .as_str()
                            .ok_or("cache_path")?
                            .to_owned(),
                        item.clone(),
                    );
                    if old.is_some() { return Err("duplicate_cache_path".into()); }
            }
            if !cache_declared_merge { validate_aggregate(&v, true)?; }
            cache_pin = Some(pin);
        }
        let _dirs = pin_dirs(out.parent().ok_or("out_parent")?)?;
        fs::create_dir(out).map_err(|e| e.to_string())?;
        created = Some(out.to_path_buf());
        let _out = pin_dirs(out)?;
        save(
            &out.join("request.json"),
            &serde_json::from_slice::<Value>(&raw).map_err(|e| e.to_string())?,
        )?;
        let mut items = Vec::new();
        let mut source_access_holds = Vec::new();
        let mut scans = 0usize;
        let mut reused = 0usize;
        let mut stopped = false;
        let paths: Vec<_> = paths.into_iter().collect();
        if q.cache_only {
            let reference=q.cache.as_ref().ok_or("cache_only_requires_saved_cache")?;
            let result=cache_review(&q,&paths,&cache,&tools,cache_declared_merge,reference,out,&cwd,hash(&tool_raw),hash(&raw))?;
            for p in tool_pins.iter().chain([&req_pin,&tool_pin]).chain(cache_pin.iter()){p.check()?;}
            save(&out.join("health-result.json"),&result)?;
            return Ok((result["exit_code"].as_i64().ok_or("cache_review_exit")? as i32,result));
        }
        let decoded_root=out.join("decoded");fs::create_dir(&decoded_root).map_err(|e|e.to_string())?;
        for (batch, group) in paths.chunks(16).enumerate() {
            if cancelled(q.cancel_marker.as_deref())? {
                stopped = true;
                break;
            }
            let mut leases = Vec::new();
            let mut fresh = Vec::new();
            for p in group {
                let Some(pin) = source_file(p)? else {
                    source_access_holds.push(source_hold(p));
                    continue;
                };
                if let Some(item) = cache
                    .get(&p.display().to_string())
                    .filter(|v| v["fact"] == pin.fact)
                {
                    if measurement_incomplete(item) {
                        // scan=success but the spectrum was never measured: this
                        // cached shape has no replayable evidence (derive_item
                        // would report selected_measurement_incomplete_choose_fresh_selected_scan),
                        // so an explicit selected scan recovers it with fresh work
                        // instead of failing the whole batch.
                        fresh.push(pin.fact.clone());
                        leases.push(pin);
                    } else {
                        let mut v = derive_item(item, &pin, &tools, cache_declared_merge)?;
                        if reusable(item) {
                            v["cache_reused"] = json!(true);
                            items.push(v);
                            reused += 1;
                        } else {
                            // A verified failure stays a failure. Explicit local scan may retry it.
                            fresh.push(pin.fact.clone());
                            leases.push(pin);
                        }
                    }
                } else {
                    fresh.push(pin.fact.clone());
                    leases.push(pin);
                }
            }
            if fresh.is_empty() {
                save(&out.join(format!("checkpoint-{batch}.json")), &json!({"schema":"mixtape.health-scan-result.v1","analysis_version":"spectrum.1","cache_contract_version":"quality-cache.2","tools_sha256":hash(&tool_raw),"items":items,"source_access_holds":source_access_holds,"requested_paths":paths,"cache_reused":reused,"source_authenticity":"unknown","source_write":false,"rb_write":false,"purchase":false,"version":VERSION,"status":"checkpoint"}))?;
                continue;
            }
            let b = out.join(format!("batch-{batch}"));
            fs::create_dir(&b).map_err(|e| e.to_string())?;
            let mut measured=vec![];let mut origins=vec![];let mut decoded=vec![];
            for (index,pin) in leases.iter().enumerate() {
                if cancelled(q.cancel_marker.as_deref())? {stopped=true;break;}
                let audio=if let Some(container)=encrypted::kind(pin)? {
                    let dir=decoded_root.join(format!("input-{batch}-{index}"));
                    match encrypted::prepare(pin,&container,&dir,&cwd,out,&keys,q.cancel_marker.as_deref()) {
                        Ok(v)=>Some(v),
                        Err(_) if cancelled(q.cancel_marker.as_deref())?=>{stopped=true;break;},
                        Err(e)=>{
                            items.push(encrypted::failed(pin,&container,&e,&decoded_root.join(format!("error-{batch}-{index}")),&cwd,out,&keys)?);
                            continue;
                        }
                    }
                } else {None};
                measured.push(audio.as_ref().map(|v|v.audio.fact.clone()).unwrap_or_else(||pin.fact.clone()));
                origins.push(index);decoded.push(audio);
            }
            keys.check()?;
            if measured.is_empty() || stopped {
                for p in &leases {p.check()?;}
                save(&out.join(format!("checkpoint-{batch}.json")),&json!({"schema":"mixtape.health-scan-result.v1","analysis_version":"spectrum.1","cache_contract_version":"quality-cache.2","tools_sha256":hash(&tool_raw),"items":items,"source_access_holds":source_access_holds,"requested_paths":paths,"cache_reused":reused,"source_authenticity":"unknown","source_write":false,"rb_write":false,"purchase":false,"version":VERSION,"status":"checkpoint"}))?;
                if stopped {break;}else{continue;}
            }
            let (_job, report) = match native_prepare::scan(
                &tools,
                &b,
                &measured,
                q.cancel_marker.as_deref(),
            ) {
                Ok(r) => r,
                Err(_) if cancelled(q.cancel_marker.as_deref())? => {
                    stopped = true;
                    save(
                        &out.join(format!("checkpoint-{batch}.json")),
                        &json!({"schema":"mixtape.health-scan-result.v1","analysis_version":"spectrum.1","cache_contract_version":"quality-cache.2","tools_sha256":hash(&tool_raw),"items":items,"source_access_holds":source_access_holds,"requested_paths":paths,"cache_reused":reused,"source_authenticity":"unknown","source_write":false,"rb_write":false,"purchase":false,"version":VERSION,"status":"checkpoint"}),
                    )?;
                    break;
                }
                Err(e) => return Err(e),
            };
            scans += 1;
            for (index, fact) in measured.iter().enumerate() {
                if cancelled(q.cancel_marker.as_deref())? {
                    stopped = true;
                    break;
                }
                let scan = report["items"]
                    .as_array()
                    .and_then(|a| a.iter().find(|v| v["path"] == fact["path"]))
                    .ok_or("health_scan_item_binding")?;
                let s = b.join(format!("spectrum-{index}"));
                let spectrum = if scan["status"] == "success" {
                    fs::create_dir(&s).map_err(|e| e.to_string())?;
                    match spectral::analyze(
                        &tools.scan_ffmpeg.path,
                        Path::new(fact["path"].as_str().ok_or("path")?),
                        &s,
                        q.cancel_marker.as_deref(),
                    ) {
                        Ok(v) => v,
                        Err(e) => {
                            json!({"state":"not_measured","error":e,"source_authenticity":"unknown"})
                        }
                    }
                } else {
                    json!({"state":"not_measured","source_authenticity":"unknown"})
                };
                if cancelled(q.cancel_marker.as_deref())? {
                    stopped = true;
                    break;
                }
                let report_path = b.join("scan-run/report.json");
                let pcm_path = s.join("spectral.f32");
                let mut item = json!({"fact":fresh[origins[index]],"scan":scan,"spectrum":spectrum,"scan_report":{"path":report_path,"sha256":hash(&bytes(&report_path)?)},"spectrum_source":{"path":pcm_path,"sha256":spectrum["pcm_sha256"]},"cache_reused":false,"taste_rating":null});
                if let Some(audio)=&decoded[index] {item["decoded_source"]=audio.binding.clone();}
                let probe_result = (|| -> Result<Value> { Ok(if scan["status"] == "success" {
                    let pr = b.join(format!("precision-{index}"));
                    fs::create_dir(&pr).map_err(|e|e.to_string())?;
                    let args=vec!["-v".into(),"error".into(),"-show_streams".into(),"-of".into(),"json".into(), fact["path"].as_str().ok_or("path")?.into()];
                    let (exit, stdout)=native_prepare::bounded_scan(&tools.scan_ffprobe.path,&args,&pr,q.cancel_marker.as_deref())?;
                    if exit != 0 { return Err("precision_probe_failed".into()); }
                    let probe:Value=load(&stdout)?;
                    let evidence=json!({"schema":"mixtape.precision-probe.v1","source_fact":fact,"tool_sha256":tools.scan_ffprobe.sha256,"probe":probe});
                    let pp=pr.join("precision.json");save(&pp,&evidence)?;
                    item["precision_probe"]=json!({"path":pp,"sha256":hash(&bytes(&pp)?)});
                    probe
                } else { Value::Null }) })();
                let probe = match probe_result {
                    Ok(v) => v,
                    Err(_) if cancelled(q.cancel_marker.as_deref())? => { stopped=true;break; },
                    Err(e) => return Err(e),
                };
                if cancelled(q.cancel_marker.as_deref())? { stopped=true;break; }
                let sp=s.join("scan.process.json");if sp.is_file(){item["spectrum_process"]=json!({"path":sp,"sha256":hash(&bytes(&sp)?)});}
                if scan["status"] != "success" { item["spectrum_source"] = Value::Null; }
                item["quality"]=quality::explain(scan,&spectrum,&probe);
                encrypted::explanation(&mut item["quality"],&decoded[index].as_ref().map(|v|v.binding.clone()).unwrap_or(Value::Null));
                items.push(item);
            }
            for audio in decoded.iter().flatten() {audio.audio.check()?;}
            keys.check()?;
            for p in &leases {
                p.check()?;
            }
            let checkpoint = json!({"schema":"mixtape.health-scan-result.v1","analysis_version":"spectrum.1","cache_contract_version":"quality-cache.2","tools_sha256":hash(&tool_raw),"items":items,"source_access_holds":source_access_holds,"requested_paths":paths,"cache_reused":reused,"source_authenticity":"unknown","source_write":false,"rb_write":false,"purchase":false,"version":VERSION,"status":"checkpoint"});
            save(&out.join(format!("checkpoint-{batch}.json")), &checkpoint)?;
            if stopped {
                break;
            }
        }
        for p in tool_pins
            .iter()
            .chain([&req_pin, &tool_pin])
            .chain(cache_pin.iter())
        {
            p.check()?;
        }
        keys.check()?;
        let failures = source_access_holds.len() + items
            .iter()
            .filter(|v| {
                v["scan"]["status"] != "success" || v["spectrum"]["state"] == "not_measured"
            })
            .count();
        let code = if stopped {
            5
        } else if failures > 0 {
            4
        } else {
            0
        };
        let v = json!({"schema":"mixtape.health-scan-result.v1","version":VERSION,"owned_workdir":cwd,"analysis_version":"spectrum.1","cache_contract_version":"quality-cache.2","tools_sha256":hash(&tool_raw),"request_sha256":hash(&raw),"status":if stopped{"cancelled"}else if failures>0{"partial"}else{"completed"},"items":items,"source_access_holds":source_access_holds,"requested_paths":paths,"fresh_scanner_batches":scans,"cache_reused":reused,"source_write":false,"rb_write":false,"purchase":false,"source_authenticity":"unknown","exit_code":code});
        save(&out.join("health-result.json"), &v)?;
        Ok((code, v))
    })();
    match run {
        Ok(r) => r,
        Err(e) => {
            let code = if created.is_some() { 3 } else { 2 };
            let v = json!({"schema":"mixtape.health-scan-result.v1","status":"failed","error":e,"owned_root":created,"source_write":false,"rb_write":false,"exit_code":code});
            if let Some(root) = created {
                let _ = save(&root.join("health-error.json"), &v);
            }
            (code, v)
        }
    }
}

fn cache_item(path:&Path, cache:&BTreeMap<String,Value>,tools:&NativeTools,legacy:bool)->Result<Value> {
    let old=cache.get(&path.display().to_string()).ok_or("cache_no_saved_item")?;
    let pin=Lease::open(path)?;
    if old["fact"]!=pin.fact{return Err("cache_identity_changed".into());}
    let mut item=derive_item(old,&pin,tools,legacy)?;
    item["cache_reused"]=json!(reusable(old));pin.check()?;Ok(item)
}
fn saved_cache_item_equal(derived:&Value,saved:&Value)->Result<bool> {
    // Compare at the same JSON readback boundary as the saved result. The
    // float_roundtrip preserves each computed FFT value exactly; no numerical
    // tolerance or identity relaxation is applied.
    let readback:Value=serde_json::from_slice(&serde_json::to_vec(derived).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
    Ok(readback==*saved)
}
fn declared_merge(v:&Value)->bool {
    v["version"].is_null() && v["child_exit_codes"].as_array().is_some_and(|codes|!codes.is_empty() && codes.len()<=32 && v["workers"].as_u64()==Some(codes.len()as u64) && v["owned_children"].as_array().is_some_and(|children|children.len()==codes.len())) && v["errors"].is_array()
}
fn cache_review(q:&Request,paths:&[PathBuf],cache:&BTreeMap<String,Value>,tools:&NativeTools,legacy:bool,reference:&Ref,out:&Path,cwd:&Path,tools_sha:String,request_sha:String)->Result<Value>{
    let mut items=vec![];let mut holds=vec![];let mut stopped=false;
    for (at,path) in paths.iter().enumerate(){
        if cancelled(q.cancel_marker.as_deref())?{stopped=true;break;}
        match cache_item(path,cache,tools,legacy){Ok(item)=>items.push(item),Err(reason)=>holds.push(json!({"path":path,"reason":reason,"state":"unmeasured","fresh_decode":false}))}
        if (at+1)%16==0 {
            save(&out.join(format!("cache-progress-{}.json",at/16)),&json!({"requested":paths.len(),"processed":at+1,"verified_items":items.len(),"held":holds.len(),"fresh_scanner_batches":0,"cache_only":true}))?;
        }
    }
    let failures=holds.len()+items.iter().filter(|item|!reusable(item)).count();let code=if stopped{5}else if failures>0{4}else{0};
    Ok(json!({"schema":"mixtape.health-scan-result.v1","version":VERSION,"owned_workdir":cwd,"analysis_version":"spectrum.1","cache_contract_version":"quality-cache.2","cache_only":true,"cache_origin":{"path":reference.path,"sha256":reference.sha256,"legacy":legacy},"cache_review_holds":holds,"tools_sha256":tools_sha,"request_sha256":request_sha,"status":if stopped{"cancelled"}else if failures>0{"partial"}else{"completed"},"cache_reused":items.iter().filter(|i|i["cache_reused"]==true).count(),"items":items,"requested_paths":paths,"fresh_scanner_batches":0,"source_write":false,"rb_write":false,"purchase":false,"source_authenticity":"unknown","exit_code":code}))
}

fn validate_version(v:&Value, legacy:bool)->Result<()> {
    let historical = legacy && v["version"].is_null() && (v["cache_contract_version"].is_null() || v["cache_contract_version"] == "quality-cache.1");
    let previous_ordinary=v["version"]=="0.5.11-quality.2" && v["items"].as_array().is_some_and(|a|a.iter().all(|i|i["decoded_source"].is_null()&&i["unpack_error"].is_null()));
    if v["analysis_version"] != "spectrum.1" || (!historical && (v["cache_contract_version"] != "quality-cache.2" || (v["version"] != VERSION && !previous_ordinary))) { return Err("cache_analysis_or_version_changed".into()); }
    Ok(())
}
fn scan_source_binding(scan:&Value,fact:&Value)->Result<()> {
    if scan["path"]!=fact["path"] || (scan["status"]=="success" && (scan["observed_sha256"]!=fact["sha256"] || scan["observed_size_bytes"]!=fact["bytes"])) || (!scan["observed_sha256"].is_null() && scan["observed_sha256"]!=fact["sha256"]) || (!scan["observed_size_bytes"].is_null() && scan["observed_size_bytes"]!=fact["bytes"]) {return Err("cache_scan_source_binding_changed".into());}
    Ok(())
}
fn precision(item:&Value,pin:&Lease,tools:&NativeTools)->Result<Value> {
    if item["precision_probe"].is_null() { return Ok(Value::Null); }
    let r=&item["precision_probe"];
    let (p,raw)=document(Path::new(r["path"].as_str().ok_or("precision_path")?),r["sha256"].as_str().ok_or("precision_sha")?)?;
    let v:Value=serde_json::from_slice(&raw).map_err(|e|e.to_string())?;
    if v["schema"] != "mixtape.precision-probe.v1" || v["source_fact"] != pin.fact || v["tool_sha256"] != tools.scan_ffprobe.sha256 { return Err("precision_binding_changed".into()); }
    let root=Path::new(r["path"].as_str().ok_or("precision_path")?).parent().ok_or("precision_parent")?;
    let process_pin=Lease::open(&root.join("scan.process.json"))?;let process:Value=load(&root.join("scan.process.json"))?;
    let expected=vec!["-v","error","-show_streams","-of","json",pin.fact["path"].as_str().ok_or("precision_source")?];
    if process["executable"]!=json!(tools.scan_ffprobe.path)||process["argv"]!=json!(expected)||process["exit"]!=0||process["reaped"]!=true||process["terminated"]!=false {return Err("precision_process_binding".into());}
    let (stdout_pin,stdout)=document(&root.join("scan.stdout"),process["stdout_sha256"].as_str().ok_or("precision_stdout_sha")?)?;
    let (stderr_pin,_)=document(&root.join("scan.stderr"),process["stderr_sha256"].as_str().ok_or("precision_stderr_sha")?)?;
    let parsed:Value=serde_json::from_slice(&stdout).map_err(|e|e.to_string())?;
    let saved:Value=serde_json::from_slice(&serde_json::to_vec(&parsed).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
    if saved!=v["probe"] {return Err("precision_stdout_binding".into());}
    for l in [&p,&process_pin,&stdout_pin,&stderr_pin]{l.check()?;}Ok(v["probe"].clone())
}
fn verified_report(item: &Value, pin: &Lease, tools: &NativeTools) -> Result<Lease> {
    scan_source_binding(&item["scan"],&pin.fact)?;
    let report_ref = &item["scan_report"];
    let (report_pin, raw) = document(
        Path::new(report_ref["path"].as_str().ok_or("cache_report_path")?),
        report_ref["sha256"].as_str().ok_or("cache_report_sha")?,
    )?;
    let (_, _, scanner_version) = scanner_identity(tools)?;
    let report: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    if report["build"]["version"] != scanner_version || report["package"]["version"] != scanner_version || report["schema"] != "urn:mixtape:audio-check:report:1"
        || report["build"]["sha256"] != tools.scanner.sha256
        || report["package"]["sha256"] != tools.scanner_manifest.sha256
        || !report["items"]
            .as_array()
            .is_some_and(|a| a.contains(&item["scan"]))
    {
        return Err("cache_report_binding".into());
    }
    Ok(report_pin)
}
fn replay(item:&Value,pin:&Lease,tools:&NativeTools,declared_merge:bool)->Result<Value> {
    let report_pin = verified_report(item, pin, tools)?;
    let pcm_ref = &item["spectrum_source"];
    let (pcm_pin, raw) = document(
        Path::new(pcm_ref["path"].as_str().ok_or("cache_pcm_path")?),
        pcm_ref["sha256"].as_str().ok_or("cache_pcm_sha")?,
    )?;
    let pcm_path=Path::new(pcm_ref["path"].as_str().ok_or("cache_pcm_path")?);
    let process_path=pcm_path.parent().ok_or("cache_pcm_parent")?.join("scan.process.json");
    let process_pin=Lease::open(&process_path)?;
    if !item["spectrum_process"].is_null() && (item["spectrum_process"]["path"]!=json!(&process_path) || item["spectrum_process"]["sha256"]!=process_pin.fact["sha256"]) {return Err("cache_spectrum_process_hash_changed".into());}
    let process:Value=load(&process_path)?;
    if process["executable"]!=json!(tools.scan_ffmpeg.path) || process["argv"]!=json!(spectral::arguments(Path::new(pin.fact["path"].as_str().ok_or("cache_source_path")?),pcm_path)) || process["exit"]!=0 || process["reaped"]!=true || process["terminated"]!=false {return Err("cache_spectrum_source_process_changed".into());}
    for (name,field) in [("scan.stdout","stdout_sha256"),("scan.stderr","stderr_sha256")] {let (l,_)=document(&pcm_path.parent().ok_or("cache_pcm_parent")?.join(name),process[field].as_str().ok_or("cache_spectral_process_sha")?)?;l.check()?;}
    process_pin.check()?;
    if raw.len() % 4 != 0 || raw.len() > 44100 * 60 * 4 {
        return Err("cache_pcm_limit".into());
    }
    let samples: Vec<_> = raw
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    if samples.iter().any(|s| !s.is_finite()) { return Err("cache_nonfinite_pcm".into()); }
    let mut measured = spectral::measure(&samples);
    measured["decoded_sample_count"] = json!(samples.len());
    measured["pcm_sha256"] = json!(hash(&raw));
    if !spectral::matches_saved(&measured, &item["spectrum"], declared_merge)?
    {
        return Err("cache_spectrum_binding".into());
    }
    for l in [pin, &pcm_pin, &report_pin] {
        l.check()?;
    }
    let mut v = item.clone();
    // Save the freshly recomputed representation. Carrying parsed
    // legacy numbers forward would accumulate another parser drift.
    v["spectrum"] = measured;
    let probe = precision(item, pin, tools)?;
    v["quality"] = quality::explain(&item["scan"], &item["spectrum"], &probe);
    Ok(v)
}

fn reusable(item: &Value) -> bool {
    item["scan"]["status"] == "success" && matches!(item["spectrum"]["state"].as_str(), Some("measured" | "silent" | "insufficient_samples"))
}
/// Cached shape written when the scanner succeeded but the spectrum was never
/// measured (`spectrum.state` outside the reusable set), for example after a
/// transient `spectral::analyze` failure. `derive_item` has no verified
/// explanation for that shape and refuses it with
/// `selected_measurement_incomplete_choose_fresh_selected_scan`; an explicit
/// selected scan must recover it with fresh work instead of failing the whole
/// batch. Every other non-reusable shape keeps its loud evidence verification.
fn measurement_incomplete(item: &Value) -> bool {
    !reusable(item) && item["unpack_error"].is_null() && item["scan"]["status"] == "success"
}
fn validate_aggregate(v: &Value, checkpoint: bool) -> Result<()> {
    let requested = v["requested_paths"].as_array().ok_or("selected_requested_paths_missing")?;
    let mut paths = std::collections::BTreeSet::new();
    for p in requested {
        if !paths.insert(p.as_str().ok_or("selected_requested_path")?) { return Err("selected_duplicate_requested_path".into()); }
    }
    if paths.is_empty() || paths.len()>10000 { return Err("selected_requested_scope_limit".into()); }
    let items=v["items"].as_array().ok_or("selected_items")?;
    let mut seen=std::collections::BTreeSet::new();
    let mut reused=0u64;
    let mut failures=0usize;
    if v["cache_only"]==true {
        if v["fresh_scanner_batches"]!=0{return Err("cache_only_decoder_started".into());}
        for hold in v["cache_review_holds"].as_array().ok_or("cache_review_holds")? {
            let path=hold["path"].as_str().ok_or("cache_hold_path")?;
            if !paths.contains(path)||!seen.insert(path)||!hold["reason"].is_string(){return Err("cache_review_hold_scope".into());}
            failures+=1;
        }
    }
    if let Some(holds) = v.get("source_access_holds") {
        if v["cache_only"] == true { return Err("source_hold_in_cache_only_result".into()); }
        for hold in holds.as_array().ok_or("source_access_holds")? {
            let path = hold["path"].as_str().ok_or("source_hold_path")?;
            if !paths.contains(path) || !seen.insert(path) || *hold != source_hold(Path::new(path)) {
                return Err("source_access_hold_scope_or_declaration".into());
            }
            failures += 1;
        }
    }
    for item in items {
        let path=item["fact"]["path"].as_str().ok_or("selected_path")?;
        if !paths.contains(path) || !seen.insert(path) { return Err("selected_path_scope_changed".into()); }
        match item["cache_reused"].as_bool() { Some(true)=>reused+=1,Some(false)=>{},None=>return Err("selected_cache_declaration_changed".into()) }
        if !reusable(item) {
            if item["cache_reused"]==true { return Err("selected_failed_cache_promotion".into()); }
            failures+=1;
        }
    }
    if v["cache_reused"].as_u64()!=Some(reused) || v["source_authenticity"]!="unknown" || v["source_write"]!=false || v["rb_write"]!=false || v["purchase"]!=false { return Err("selected_aggregate_declarations_changed".into()); }
    let valid=match v["status"].as_str() {
        Some("checkpoint")=>checkpoint,
        Some("cancelled")=>v["exit_code"]==5,
        Some("completed")=>seen.len()==paths.len() && failures==0 && v["exit_code"]==0,
        Some("partial")=>seen.len()==paths.len() && failures>0 && v["exit_code"]==4,
        _=>false,
    };
    if !valid { return Err("selected_completion_state_changed".into()); }
    Ok(())
}
/// Saved explanations are declarations. Every state needs evidence-derived equality.
fn derive_item(item: &Value, pin: &Lease, tools: &NativeTools, legacy: bool) -> Result<Value> {
    let decoded=if item["decoded_source"].is_null(){None}else{Some(encrypted::verify(item,pin)?)};
    let measured=decoded.as_ref().unwrap_or(pin);
    let mut v = if reusable(item) {
        if !legacy && (item["precision_probe"].is_null() || item["spectrum_process"].is_null()) {
            return Err("selected_measurement_evidence_missing".into());
        }
        replay(item, measured, tools, legacy)?
    } else if !item["unpack_error"].is_null() {
        encrypted::failure(item,pin)?
    } else if item["scan"]["status"] != "success" {
        let report_pin = verified_report(item, measured, tools)?;
        let spectrum = json!({"state":"not_measured","source_authenticity":"unknown"});
        let no_pcm=item["spectrum_source"].is_null() || (legacy && item["spectrum_source"]["sha256"].is_null() && item["spectrum_source"]["path"].is_string());
        if item["spectrum"] != spectrum || !item["precision_probe"].is_null() || !item["spectrum_process"].is_null() || !no_pcm {
            return Err("selected_unmeasured_evidence_changed".into());
        }
        let mut v = item.clone();
        v["spectrum"] = spectrum;
        v["spectrum_source"] = Value::Null;
        v["quality"] = quality::explain(&v["scan"], &v["spectrum"], &Value::Null);
        report_pin.check()?;
        v
    } else {
        // No complete bound PCM/probe permits a verified explanation. Retain original
        // process/error documents and use explicit fresh selected recovery.
        return Err("selected_measurement_incomplete_choose_fresh_selected_scan".into());
    };
    encrypted::explanation(&mut v["quality"],&item["decoded_source"]);
    if (!legacy || !item["quality"].is_null()) && v["quality"] != item["quality"] {
        return Err("selected_quality_explanation_changed".into());
    }
    if !item["taste_rating"].is_null() || !item["cache_reused"].is_boolean() {
        return Err("selected_measurement_declarations_changed".into());
    }
    // Save one fresh serialization of the derived FFT in both output declarations.
    v["quality"]["spectrum"] = v["spectrum"].clone();
    pin.check()?;
    if let Some(decoded)=decoded {decoded.check()?;}
    Ok(v)
}

pub fn verify_selected(result:&Path,result_sha:&str,tools_path:&Path,tools_sha:&str)->Result<Value> {
    let (rp,raw)=document(result,result_sha)?;let v:Value=serde_json::from_slice(&raw).map_err(|e|e.to_string())?;
    let (tp,tr)=document(tools_path,tools_sha)?;let tools:NativeTools=serde_json::from_slice(&tr).map_err(|e|e.to_string())?;
    if v["schema"] != "mixtape.health-scan-result.v1" || v["tools_sha256"] != hash(&tr) {return Err("selected_health_contract_changed".into());}
    validate_version(&v,false)?;validate_aggregate(&v,false)?;scanner_identity(&tools)?;
    if tools.schema != "mixtape.audio-prepare-tools.v2" || tools.scan_ffmpeg.sha256 != "05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740" || tools.scan_ffprobe.sha256 != "51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b" || tools.scan_ffmpeg.path.parent()!=tools.scan_ffprobe.path.parent() {return Err("untrusted_selected_health_tools".into());}

    let tool_pins=vec![tool(&tools.scanner)?,tool(&tools.scanner_manifest)?,tool(&tools.scan_ffmpeg)?,tool(&tools.scan_ffprobe)?];
    let mut seen=std::collections::BTreeSet::new();
    if v["cache_only"]==true {
        let reference=&v["cache_origin"];let (cp,cr)=document_limit(Path::new(reference["path"].as_str().ok_or("cache_origin_path")?),reference["sha256"].as_str().ok_or("cache_origin_sha")?,128*1024*1024)?;
        let source:Value=serde_json::from_slice(&cr).map_err(|e|e.to_string())?;let legacy=reference["legacy"].as_bool().ok_or("cache_origin_legacy")?;
        if legacy!=declared_merge(&source){return Err("cache_origin_legacy_declaration_changed".into());}
        validate_version(&source,legacy)?;
        if !legacy{validate_aggregate(&source,true)?;}
        if source["schema"]!="mixtape.health-scan-result.v1"||source["tools_sha256"]!=v["tools_sha256"] {return Err("cache_origin_tools_changed".into());}
        let mut cache=BTreeMap::new();
        for item in source["items"].as_array().ok_or("cache_origin_items")?{if cache.insert(item["fact"]["path"].as_str().ok_or("cache_origin_item_path")?.to_owned(),item.clone()).is_some(){return Err("cache_origin_duplicate".into());}}
        for item in v["items"].as_array().ok_or("selected_items")? {
            let path=item["fact"]["path"].as_str().ok_or("selected_path")?;
            let derived=cache_item(Path::new(path),&cache,&tools,legacy)?;
            if !saved_cache_item_equal(&derived,item)?{return Err("cache_review_item_changed".into());}
        }
        for hold in v["cache_review_holds"].as_array().ok_or("cache_review_holds")? {
            let reason=cache_item(Path::new(hold["path"].as_str().ok_or("cache_hold_path")?),&cache,&tools,legacy).err().ok_or("cache_hold_now_eligible_refresh_selected_scope")?;
            if hold["reason"]!=reason{return Err("cache_hold_reason_changed".into());}
        }
        for p in tool_pins.iter().chain([&rp,&tp,&cp]){p.check()?;}return Ok(v);
    }
    for hold in v["source_access_holds"].as_array().into_iter().flatten() {
        if source_file(Path::new(hold["path"].as_str().ok_or("source_hold_path")?))?.is_some() {
            return Err("source_hold_now_available_refresh_selected_scope".into());
        }
    }
    for item in v["items"].as_array().ok_or("selected_items")? {
        let path=item["fact"]["path"].as_str().ok_or("selected_path")?;
        if !seen.insert(path) || !v["requested_paths"].as_array().is_some_and(|a|a.contains(&json!(path))) {return Err("selected_path_scope_changed".into());}
        let pin=Lease::open(Path::new(path))?;if pin.fact != item["fact"] {return Err("selected_audio_changed".into());}
        if item["decoded_source"].is_null() {scan_source_binding(&item["scan"],&pin.fact)?;}
        derive_item(item, &pin, &tools, false)?;
        pin.check()?;
    }
    for p in tool_pins.iter().chain([&rp,&tp]) {p.check()?;}
    Ok(v)
}
pub(super) fn verify_cli(args:&[String]) -> (i32,Value) {
    let run=(|| -> Result<Value> {
        if args.len()!=11 || args[10]!="--json" {return Err("usage: health verify --result JSON --result-sha256 SHA --tools JSON --tools-sha256 SHA --json".into());}
        let mut flags=BTreeMap::new();
        for pair in args[2..10].chunks_exact(2) {
            if !matches!(pair[0].as_str(),"--result"|"--result-sha256"|"--tools"|"--tools-sha256") || flags.insert(pair[0].as_str(),pair[1].as_str()).is_some(){return Err("invalid_health_verify_options".into());}
        }
        if flags.len()!=4 {return Err("health_verify_options_missing".into());}
        verify_selected(Path::new(flags["--result"]),flags["--result-sha256"],Path::new(flags["--tools"]),flags["--tools-sha256"])
    })();
    match run {Ok(result)=>(0,json!({"schema":"mixtape.health-verify-result.v1","status":"verified","result":result,"fresh_scanner_batches":0,"source_write":false,"rb_write":false})),
        Err(error)=>(3,json!({"schema":"mixtape.health-verify-result.v1","status":"refused","error":error,"source_write":false,"rb_write":false}))}
}
#[cfg(test)]
mod cache_version_tests {
    use super::*;
    #[test]
    fn unavailable_sources_never_hide_scope_or_claim_measurements() {
        let good = json!({"source_access_holds":[source_hold(Path::new("missing"))],"requested_paths":["missing"],"items":[],"status":"partial","exit_code":4,"cache_reused":0,"fresh_scanner_batches":0,"source_authenticity":"unknown","source_write":false,"rb_write":false,"purchase":false});
        assert!(validate_aggregate(&good,false).is_ok());
        for kind in ["promote","hide","outside","duplicate","measurement","quality","wrong_reason","cache_only"] {
            let mut bad = good.clone();
            match kind {
                "promote" => {bad["status"]=json!("completed");bad["exit_code"]=json!(0);},
                "hide" => bad["source_access_holds"]=json!([]),
                "outside" => bad["source_access_holds"][0]["path"]=json!("another"),
                "duplicate" => bad["source_access_holds"]=json!([source_hold(Path::new("missing")),source_hold(Path::new("missing"))]),
                "measurement" => bad["source_access_holds"][0]["audio_measurement"]=json!("completed"),
                "quality" => bad["source_access_holds"][0]["quality"]=json!({"passed":true}),
                "wrong_reason" => bad["source_access_holds"][0]["reason"]=json!("reparse_directory"),
                _ => {bad["cache_only"]=json!(true);bad["cache_review_holds"]=json!([]);},
            }
            assert!(validate_aggregate(&bad,false).is_err(),"{kind}");
        }
        let mut mixed=good;mixed["requested_paths"]=json!(["missing","readable"]);mixed["items"]=json!([{"fact":{"path":"readable"},"scan":{"status":"success"},"spectrum":{"state":"measured"},"cache_reused":true}]);mixed["cache_reused"]=json!(1);
        assert!(validate_aggregate(&mixed,false).is_ok());
    }
    #[test]
    fn missing_source_is_a_hold_but_invalid_path_still_refuses() {
        let dir=std::env::temp_dir().join(format!("huaidj-access-hold-{}",std::process::id()));
        fs::create_dir(&dir).unwrap();
        assert!(source_file(&dir.join("absent.wav")).unwrap().is_none());
        assert!(source_file(&dir.join("absent-parent").join("absent.wav")).unwrap().is_none());
        assert!(source_file(Path::new("relative.wav")).is_err());
        assert!(source_file(&dir.join("..\\invalid.wav")).is_err());
        assert!(source_file(&dir).is_err());
        fs::remove_dir(&dir).unwrap();
    }
    #[test]
    fn cache_fft_json_readback_keeps_exact_saved_evidence_without_tolerance() {
        for i in 1..10000 {
            let item=json!({"spectrum":{"high_frequency_ratio":i as f64/10007.0},"fact":{"sha256":"fixed-audio"},"cache_reused":true});
            let saved:Value=serde_json::from_slice(&serde_json::to_vec(&item).unwrap()).unwrap();
            assert_eq!(saved,item,"FFT value {i} must survive the JSON boundary exactly");
            assert!(saved_cache_item_equal(&item,&saved).unwrap());
            let mut changed=saved.clone();
            let value=item["spectrum"]["high_frequency_ratio"].as_f64().unwrap();
            changed["spectrum"]["high_frequency_ratio"]=json!(f64::from_bits(value.to_bits()+1));
            assert!(!saved_cache_item_equal(&item,&changed).unwrap(),"one-bit change {i} is not tolerated");
            changed=saved;changed["fact"]["sha256"]=json!("other-audio");
            assert!(!saved_cache_item_equal(&item,&changed).unwrap());
        }
    }
    #[test]
    fn cache_only_holds_are_unmeasured_and_cannot_hide_or_promote_scope() {
        let good=json!({"cache_only":true,"cache_review_holds":[{"path":"one","reason":"cache_identity_changed"}],"requested_paths":["one"],"items":[],"status":"partial","exit_code":4,"cache_reused":0,"fresh_scanner_batches":0,"source_authenticity":"unknown","source_write":false,"rb_write":false,"purchase":false});
        assert!(validate_aggregate(&good,false).is_ok());
        for field in ["status","fresh_scanner_batches","cache_review_holds"] {
            let mut bad=good.clone();bad[field]=match field {"status"=>json!("completed"),"fresh_scanner_batches"=>json!(1),_=>json!([])};
            assert!(validate_aggregate(&bad,false).is_err());
        }
    }
    #[test]
    fn success_from_another_audio_file_cannot_be_attached_to_current_fact() {
        let fact=json!({"path":"C:\\owned\\one.wav","sha256":"one","bytes":100});
        let scan=json!({"path":fact["path"],"status":"success","observed_sha256":fact["sha256"],"observed_size_bytes":100});
        assert!(scan_source_binding(&scan,&fact).is_ok());
        for field in ["path","observed_sha256","observed_size_bytes"] {let mut wrong=scan.clone();wrong[field]=json!("other");assert!(scan_source_binding(&wrong,&fact).is_err());}
    }
    #[test]
    fn unknown_analysis_application_or_cache_contract_invalidates_relation() {
        let good=json!({"analysis_version":"spectrum.1","version":VERSION,"cache_contract_version":"quality-cache.2"});
        assert!(validate_version(&good,false).is_ok());
        for field in ["analysis_version","version","cache_contract_version"] {let mut bad=good.clone();bad[field]=json!("unknown.99");assert!(validate_version(&bad,false).is_err());}
        let mut legacy=good;legacy.as_object_mut().unwrap().remove("version");assert!(validate_version(&legacy,false).is_err());assert!(validate_version(&legacy,true).is_err());legacy["cache_contract_version"]=json!("quality-cache.1");assert!(validate_version(&legacy,true).is_ok());
    }
    #[test]
    fn only_previous_ordinary_cache_can_keep_its_original_version() {
        let mut old=json!({"analysis_version":"spectrum.1","version":"0.5.11-quality.2","cache_contract_version":"quality-cache.2","items":[{"fact":{"path":"ordinary.flac"}}]});
        assert!(validate_version(&old,false).is_ok());
        for field in ["decoded_source","unpack_error"] {old["items"][0][field]=json!({"schema":"new"});assert!(validate_version(&old,false).is_err());old["items"][0].as_object_mut().unwrap().remove(field);}
    }
    #[test]
    fn aggregate_never_promotes_failure_or_hides_unprocessed_requested_paths() {
        let good=json!({"requested_paths":["one","two"],"items":[{"fact":{"path":"one"},"scan":{"status":"success"},"spectrum":{"state":"silent"},"cache_reused":true},{"fact":{"path":"two"},"scan":{"status":"unsupported"},"spectrum":{"state":"not_measured"},"cache_reused":false}],"status":"partial","exit_code":4,"cache_reused":1,"source_authenticity":"unknown","source_write":false,"rb_write":false,"purchase":false});
        assert!(validate_aggregate(&good,false).is_ok());
        for kind in ["promote","hide","duplicate","count","authenticity"] {
            let mut v=good.clone();
            match kind {
                "promote"=>{v["status"]=json!("completed");v["exit_code"]=json!(0);},
                "hide"=>{v["items"].as_array_mut().unwrap().pop();},
                "duplicate"=>{v["requested_paths"]=json!(["one","one"]);},
                "count"=>{v["cache_reused"]=json!(999);},
                _=>{v["source_authenticity"]=json!("invented");},
            }
            assert!(validate_aggregate(&v,false).is_err(),"{kind}");
        }
        let mut cancel=good.clone();cancel["items"]=json!([]);cancel["status"]=json!("cancelled");cancel["exit_code"]=json!(5);cancel["cache_reused"]=json!(0);
        assert!(validate_aggregate(&cancel,false).is_ok());
        cancel["status"]=json!("checkpoint");assert!(validate_aggregate(&cancel,false).is_err());assert!(validate_aggregate(&cancel,true).is_ok());
    }
}
#[cfg(test)]
mod workspace_tests {
    use super::*;
    fn request(extra: Value) -> Request {
        let mut v = json!({"schema":"mixtape.health-scan-request.v1","sources":["F:\\Music\\one.wav"],"roots":[],"cache":null,"cancel_marker":null});
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }
    #[test]
    fn health_from_runtime_uses_explicit_owned_workspace() {
        let q = request(json!({"owned_workdir":"C:\\HealthWork"}));
        let owned = health_workdir(
            &q,
            Path::new("C:\\Unpacked 中文 space"),
            Path::new("C:\\HealthWork\\scan"),
        )
        .unwrap();
        assert_eq!(owned, Path::new("C:\\HealthWork"));
        assert!(health_workdir(
            &q,
            Path::new("C:\\Unpacked 中文 space"),
            Path::new("C:\\elsewhere\\scan")
        )
        .is_err());
    }
    #[test]
    fn legacy_scope_and_source_root_overlap_stay_rejected() {
        let q = request(json!({}));
        assert!(health_workdir(
            &q,
            Path::new("C:\\Launch"),
            Path::new("C:\\HealthWork\\scan")
        )
        .is_err());
        assert_eq!(
            health_workdir(&q, Path::new("C:\\Launch"), Path::new("C:\\Launch\\scan")).unwrap(),
            Path::new("C:\\Launch")
        );
        let q =
            request(json!({"owned_workdir":"C:\\HealthWork","roots":["C:\\HealthWork\\Music"]}));
        assert!(health_workdir(
            &q,
            Path::new("C:\\Launch"),
            Path::new("C:\\HealthWork\\Music\\scan")
        )
        .is_err());
    }
}
#[cfg(test)]
mod selected_cache_recovery_tests {
    use super::*;
    // The end-to-end runs below need an owned scratch root
    // (`MIXTAPE_TEST_DATA_ROOT`) and a machine tools.json fixture that pins the
    // real scanner/ffmpeg tools (`MIXTAPE_SCAN_TOOLS_JSON`). When either is
    // absent the end-to-end tests skip with a note; the classification test
    // only needs the scratch root.

    /// Loud-skip guard for tests that need an owned on-disk scratch root.
    /// Set `MIXTAPE_TEST_DATA_ROOT` to a directory this suite may write into
    /// (example: `D:/mixtape-tests`); unset -> prints a SKIPPED notice and
    /// returns None. `MIXTAPE_TEST_DATA_ROOT_REQUIRED=1` fails instead.
    fn owned_root(case: &str) -> Option<PathBuf> {
        if let Some(value) = std::env::var_os("MIXTAPE_TEST_DATA_ROOT") {
            if !value.is_empty() {
                return Some(PathBuf::from(value));
            }
        }
        if std::env::var_os("MIXTAPE_TEST_DATA_ROOT_REQUIRED").as_deref()
            == Some(std::ffi::OsStr::new("1"))
        {
            panic!(
                "missing MIXTAPE_TEST_DATA_ROOT for {case}: set it to the owned scratch root (example: D:\\mixtape-tests)"
            );
        }
        eprintln!(
            "SKIPPED {case}: MIXTAPE_TEST_DATA_ROOT is not set.\n  \
             Set it to the owned scratch root this suite may write into, e.g.\n    \
             cmd.exe:    set \"MIXTAPE_TEST_DATA_ROOT=D:\\mixtape-tests\"\n    \
             PowerShell: $env:MIXTAPE_TEST_DATA_ROOT = 'D:\\mixtape-tests'\n  \
             With it unset these file-writing tests skip by design; set \
             MIXTAPE_TEST_DATA_ROOT_REQUIRED=1 to fail instead."
        );
        None
    }

    /// Loud-skip path to the machine tools.json fixture (`MIXTAPE_SCAN_TOOLS_JSON`).
    fn tools_json(case: &str) -> Option<PathBuf> {
        match std::env::var_os("MIXTAPE_SCAN_TOOLS_JSON") {
            Some(value) if !value.is_empty() => Some(PathBuf::from(value)),
            _ => {
                eprintln!(
                    "SKIPPED {case}: MIXTAPE_SCAN_TOOLS_JSON is not set (path to the tools.json fixture that pins the real scan tools; example: D:\\mixtape-tests\\tools.json)"
                );
                None
            }
        }
    }

    fn unique_root(tag: &str) -> Option<PathBuf> {
        let base = owned_root("selected_cache_recovery_tests")?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = base.join(format!("{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        Some(root)
    }
    fn synthetic_wav() -> Vec<u8> {
        let (rate, channels) = (44100u32, 2u16);
        let frames = rate * 2;
        let mut pcm = Vec::with_capacity(frames as usize * 4);
        for i in 0..frames {
            let value = (0.4 * 32767.0
                * ((2.0 * std::f64::consts::PI * 440.0 * f64::from(i)) / f64::from(rate)).sin())
                as i16;
            for _ in 0..channels {
                pcm.extend_from_slice(&value.to_le_bytes());
            }
        }
        let block = channels * 2;
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + pcm.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(channels.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * u32::from(block)).to_le_bytes());
        wav.extend(block.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((pcm.len() as u32).to_le_bytes());
        wav.extend(pcm);
        wav
    }
    fn tools_available(case: &str) -> Option<PathBuf> {
        let path = tools_json(case)?;
        let Ok(doc) = load::<Value>(&path) else {
            eprintln!(
                "SKIPPED {case}: MIXTAPE_SCAN_TOOLS_JSON fixture is unreadable at {}",
                path.display()
            );
            return None;
        };
        [
            "conversion_ffmpeg",
            "scanner",
            "scanner_manifest",
            "scan_ffmpeg",
            "scan_ffprobe",
        ]
        .iter()
        .all(|role| {
            doc[role]["path"]
                .as_str()
                .is_some_and(|p| Path::new(p).is_file())
        })
        .then_some(path)
    }
    fn cache_document(tools_sha: &str, wav: &Path, item: Value) -> Value {
        json!({
            "schema": "mixtape.health-scan-result.v1",
            "version": VERSION,
            "analysis_version": "spectrum.1",
            "cache_contract_version": "quality-cache.2",
            "tools_sha256": tools_sha,
            "items": [item],
            "requested_paths": [wav],
            "cache_reused": 0,
            "source_authenticity": "unknown",
            "source_write": false,
            "rb_write": false,
            "purchase": false,
            "status": "checkpoint"
        })
    }
    fn run_cached_scan(root: &Path, wav: &Path, cache: &Value, tools_source: &Path) -> (i32, Value) {
        let tools = root.join("tools.json");
        fs::copy(tools_source, &tools).unwrap();
        let cache_path = root.join("cache.json");
        save(&cache_path, cache).unwrap();
        let request = root.join("request.json");
        save(
            &request,
            &json!({
                "schema": "mixtape.health-scan-request.v1",
                "owned_workdir": root,
                "sources": [wav],
                "roots": [],
                "cache": {"path": cache_path, "sha256": hash(&fs::read(&cache_path).unwrap())},
                "cancel_marker": Value::Null
            }),
        )
        .unwrap();
        cli(&[
            "health".into(),
            "scan".into(),
            "--request".into(),
            request.to_string_lossy().into_owned(),
            "--request-sha256".into(),
            hash(&fs::read(&request).unwrap()),
            "--tools".into(),
            tools.to_string_lossy().into_owned(),
            "--tools-sha256".into(),
            hash(&fs::read(&tools).unwrap()),
            "--out".into(),
            root.join("scan-out").to_string_lossy().into_owned(),
            "--json".into(),
        ])
    }
    #[test]
    fn only_scan_success_without_a_measured_spectrum_is_routed_to_fresh_work() {
        let Some(root) = unique_root("classify") else {
            return;
        };
        let file = root.join("one.wav");
        fs::write(&file, b"owned-test-bytes").unwrap();
        let pin = Lease::open(&file).unwrap();
        let tools: NativeTools = serde_json::from_value(json!({
            "schema": "mixtape.audio-prepare-tools.v2",
            "conversion_ffmpeg": {"path": "C:\\unused\\ffmpeg.exe", "sha256": "0".repeat(64)},
            "scanner": {"path": "C:\\unused\\scanner.exe", "sha256": "0".repeat(64)},
            "scanner_manifest": {"path": "C:\\unused\\manifest.json", "sha256": "0".repeat(64)},
            "scan_ffmpeg": {"path": "C:\\unused\\scan-ffmpeg.exe", "sha256": "0".repeat(64)},
            "scan_ffprobe": {"path": "C:\\unused\\scan-ffprobe.exe", "sha256": "0".repeat(64)}
        }))
        .unwrap();
        let success = json!({"path": pin.fact["path"], "status": "success"});
        let incomplete = json!({"fact": pin.fact, "scan": success, "spectrum": {"state": "not_measured"}});
        assert!(measurement_incomplete(&incomplete));
        // The gated shape is exactly the one derive_item refuses before any
        // evidence work; routing it to a fresh selected scan is the fix.
        assert_eq!(
            derive_item(&incomplete, &pin, &tools, false).unwrap_err().to_string(),
            "selected_measurement_incomplete_choose_fresh_selected_scan"
        );
        // Every other non-reusable shape keeps the loud verification path.
        let unpack_failed = json!({"fact": pin.fact, "scan": success, "spectrum": {"state": "not_measured"}, "unpack_error": {"reason": "bad key"}});
        assert!(!measurement_incomplete(&unpack_failed));
        let scan_failed = json!({"fact": pin.fact, "scan": {"path": pin.fact["path"], "status": "failed"}, "spectrum": {"state": "not_measured"}});
        assert!(!measurement_incomplete(&scan_failed));
        let measured = json!({"fact": pin.fact, "scan": success, "spectrum": {"state": "measured"}});
        assert!(!measurement_incomplete(&measured));
        drop(pin);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn cached_scan_success_without_measured_spectrum_recovers_with_a_fresh_selected_scan() {
        let Some(tools_source) = tools_available(
            "cached_scan_success_without_measured_spectrum_recovers_with_a_fresh_selected_scan",
        ) else {
            return;
        };
        let Some(root) = unique_root("incomplete") else {
            return;
        };
        let wav = root.join("audio.wav");
        fs::write(&wav, synthetic_wav()).unwrap();
        let pin = Lease::open(&wav).unwrap().fact;
        let tools = root.join("tools.json");
        fs::copy(&tools_source, &tools).unwrap();
        let tools_sha = hash(&fs::read(&tools).unwrap());
        let item = json!({
            "fact": pin,
            "scan": {"path": wav, "status": "success", "observed_sha256": pin["sha256"], "observed_size_bytes": pin["bytes"]},
            "spectrum": {"state": "not_measured", "error": "transient spectral fixture failure"},
            "spectrum_source": Value::Null,
            "cache_reused": false,
            "taste_rating": Value::Null
        });
        let (code, result) =
            run_cached_scan(&root, &wav, &cache_document(&tools_sha, &wav, item), &tools_source);
        assert_eq!(
            code, 0,
            "an incomplete cached measurement must not fail the batch: {result}"
        );
        assert_eq!(result["status"], "completed");
        assert_eq!(result["cache_reused"], 0);
        assert_eq!(result["fresh_scanner_batches"], 1);
        let item = &result["items"][0];
        assert_eq!(item["cache_reused"], false);
        assert_eq!(item["scan"]["status"], "success");
        assert_eq!(
            item["spectrum"]["state"], "measured",
            "the fresh selected scan must measure the spectrum"
        );
    }
    #[test]
    fn reusable_looking_cache_without_measurement_evidence_still_fails_loudly() {
        let Some(tools_source) = tools_available(
            "reusable_looking_cache_without_measurement_evidence_still_fails_loudly",
        ) else {
            return;
        };
        let Some(root) = unique_root("evidence") else {
            return;
        };
        let wav = root.join("audio.wav");
        fs::write(&wav, synthetic_wav()).unwrap();
        let pin = Lease::open(&wav).unwrap().fact;
        let tools = root.join("tools.json");
        fs::copy(&tools_source, &tools).unwrap();
        let tools_sha = hash(&fs::read(&tools).unwrap());
        // scan=success with a measured spectrum but no precision probe or
        // spectrum process evidence: derive_item must keep refusing this
        // loudly instead of silently rescanning.
        let item = json!({
            "fact": pin,
            "scan": {"path": wav, "status": "success", "observed_sha256": pin["sha256"], "observed_size_bytes": pin["bytes"]},
            "spectrum": {"state": "measured"},
            "spectrum_source": Value::Null,
            "cache_reused": false,
            "taste_rating": Value::Null
        });
        let (code, result) =
            run_cached_scan(&root, &wav, &cache_document(&tools_sha, &wav, item), &tools_source);
        assert_eq!(code, 3);
        assert_eq!(result["error"], "selected_measurement_evidence_missing");
    }
}
