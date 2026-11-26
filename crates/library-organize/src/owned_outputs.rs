//! Organization of verified derived outputs; independent of synthetic SET protocol.
use huaidj_audio_prepare::{own_dirs, validate_owned_output, ReadOnlyFile};
use huaidj_batch_workflow::{file_hash, hash, save, VerifiedBatch};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
use unicode_normalization::UnicodeNormalization;
type Result<T> = std::result::Result<T, String>;
fn require(v: bool, e: &str) -> Result<()> {
    if v {
        Ok(())
    } else {
        Err(e.into())
    }
}
fn s<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(|| format!("missing {k}"))
}
fn p(v: &Value, k: &str) -> Result<PathBuf> {
    Ok(PathBuf::from(s(v, k)?))
}
fn bound(path: &Path, sha: &str) -> Result<(ReadOnlyFile, Value)> {
    let pin = ReadOnlyFile::open(path)?;
    require(
        pin.fact()["sha256"] == sha.to_lowercase(),
        "owned_document_sha",
    )?;
    let v = serde_json::from_slice(&pin.raw_limit(32 * 1024 * 1024)?).map_err(|e| e.to_string())?;
    Ok((pin, v))
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: String,
    batch_run: PathBuf,
    batch_result_sha256: String,
    output: PathBuf,
    folder_mode: String,
    cancel_marker: Option<PathBuf>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    owned_workdir: Option<PathBuf>,
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    additional_batches: Vec<BatchRef>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    selected_outputs: Option<Vec<PathBuf>>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    ordered_playlists: Option<huaidj_batch_workflow::Document>,
}
#[derive(Clone,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
struct BatchRef {run:PathBuf,result_sha256:String}
struct VerifiedGroup {
    batches:Vec<VerifiedBatch>,
    ready:Vec<Value>,
    ordered:Option<Value>,
    _ordered_pin:Option<ReadOnlyFile>,
}
impl std::ops::Deref for VerifiedGroup {
    type Target=VerifiedBatch;
    fn deref(&self)->&VerifiedBatch{&self.batches[0]}
}
fn group(q:&Request)->Result<VerifiedGroup>{
    require(q.additional_batches.len()<=256,"owned_batch_group_limit")?;
    let mut batches=vec![huaidj_batch_workflow::verify_run(&q.batch_run,&q.batch_result_sha256)?];
    let mut runs=std::collections::BTreeSet::from([q.batch_run.clone()]);
    for r in &q.additional_batches {require(runs.insert(r.run.clone()),"owned_duplicate_batch")?;batches.push(huaidj_batch_workflow::verify_run(&r.run,&r.result_sha256)?);}
    let selection=q.selected_outputs.as_ref().map(|v|v.iter().cloned().collect::<std::collections::BTreeSet<_>>());
    if let Some(s)=&selection {require(s.len()==q.selected_outputs.as_ref().unwrap().len(),"owned_duplicate_selected_output")?;}
    let mut ready=Vec::new();let mut seen=std::collections::BTreeSet::new();
    for (index,b) in batches.iter().enumerate(){for r in &b.ready {
        let output=p(&r["output"],"path")?;
        if selection.as_ref().is_some_and(|s|!s.contains(&output)){continue;}
        require(seen.insert(output),"owned_output_has_multiple_batch_bindings")?;
        let mut r=r.clone();if batches.len()>1{r["batch_index"]=json!(index);}ready.push(r);
    }}
    if let Some(s)=selection {require(s.len()==ready.len(),"owned_selected_output_not_verified_success")?;}
    let (ordered_pin,ordered)=if let Some(d)=&q.ordered_playlists {let (pin,v)=bound(&d.path,&d.sha256)?;require(v["schema"]=="mixtape.ordered-prepared-playlists.v1" && v["playlists"].as_array().is_some_and(|v|v.len()<=32),"owned_ordered_playlist_schema")?;(Some(pin),Some(v))}else{(None,None)};
    Ok(VerifiedGroup{batches,ready,ordered,_ordered_pin:ordered_pin})
}
fn owned_root(q:&Request,b:&VerifiedGroup)->Result<PathBuf>{q.owned_workdir.clone().map(Ok).unwrap_or_else(||p(&b.result,"owned_workdir"))}
pub fn clean(s: &str) -> String {
    let mut out: String = s
        .nfc()
        .map(|c| {
            if c < ' ' || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(96)
        .collect();
    out = out.trim().trim_end_matches(['.', ' ']).into();
    if out.is_empty() {
        out = "Unknown".into()
    }
    let base = out.split('.').next().unwrap().to_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit())
    {
        out = format!("_{out}")
    };
    out
}
fn filename(stem: &str, ext: &str, collision: u32, budget: usize) -> Result<String> {
    let suffix = if collision == 1 {
        String::new()
    } else {
        format!("__{collision:04}")
    };
    let fixed = suffix.encode_utf16().count() + ext.encode_utf16().count() + 1;
    require(
        budget >= fixed + 12,
        "organized_path_too_long_choose_flat_or_shorter_workdir",
    )?;
    let limit = budget - fixed;
    let mut shortened = String::new();
    let mut units = 0;
    for ch in stem.chars() {
        if units + ch.len_utf16() > limit {
            break;
        }
        shortened.push(ch);
        units += ch.len_utf16();
    }
    let shortened = shortened.trim_end_matches(['.', ' ']);
    Ok(format!("{shortened}{suffix}.{ext}"))
}
pub fn map_entries(entries: &[Value], copied: &[Value]) -> Vec<Value> {
    entries
        .iter()
        .map(|e| {
            let mut row = e.clone();
            let objects = e["object_refs"].as_array();
            let matches: Vec<_> = copied
                .iter()
                .filter(|c| if e["prepared_output"].is_object(){e["prepared_output"]["path"]==c["derived_output"]["path"] && e["prepared_output"]["sha256"]==c["sha256"]}else{objects.is_some_and(|o| o.contains(&c["object_ref"]))})
                .collect();
            if e["state"] == "matched" && matches.len() == 1 {
                row["state"] = json!("available");
                row["relative_path"] = matches[0]["relative_path"].clone();
                row["output_sha256"] = matches[0]["sha256"].clone();
            } else if e["state"] == "matched" {
                row["state"] = json!("output_unavailable");
                row["reason"] = json!("not_a_successful_verified_batch_output");
            }
            row
        })
        .collect()
}
fn items(q: &Request, b: &VerifiedGroup) -> Result<Vec<Value>> {
    let mut used = BTreeMap::<String, u32>::new();
    let mut out = Vec::new();
    for r in &b.ready {
        let original = &r["original_object"]["input"];
        let tags = &original["file_tags"]["value"];
        let at = r["ordinal"].as_u64().ok_or("ordinal")? as usize;
        let batch_index=r["batch_index"].as_u64().unwrap_or(0) as usize;
        let edit = &b.batches[batch_index].plan["items"][at]["edit"]["tags"];
        let get = |k: &str| edit[k].as_str().or(tags[k].as_str());
        let source = p(&r["source"], "path")?;
        let fallback = source
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("source_stem")?;
        let title = clean(get("title").unwrap_or(fallback));
        let artist = clean(get("artist").unwrap_or("Unknown Artist"));
        let album = clean(get("album").unwrap_or("Unknown Album"));
        let output = p(&r["output"], "path")?;
        let ext = output
            .extension()
            .and_then(|s| s.to_str())
            .ok_or("output_extension")?
            .to_lowercase();
        require(
            matches!(ext.as_str(), "wav" | "mp3" | "flac" | "m4a" | "aac"),
            "ordinary_output_required",
        )?;
        let folder = if q.folder_mode == "artist_album" {
            format!("media/{artist}/{album}")
        } else {
            "media".into()
        };
        let stem = format!("{artist} - {title}");
        let folder_units = q
            .output
            .join(&folder)
            .to_string_lossy()
            .encode_utf16()
            .count();
        let budget = 239usize.saturating_sub(folder_units + 1);
        let key = format!("{folder}/{stem}.{ext}")
            .nfc()
            .collect::<String>()
            .to_lowercase();
        let count = used.entry(key).or_insert(0);
        *count += 1;
        let mut collision = *count;
        let mut name = filename(&stem, &ext, collision, budget)?;
        while used.contains_key(&format!("FINAL/{folder}/{name}").to_lowercase()) {
            collision += 1;
            name = filename(&stem, &ext, collision, budget)?;
        }
        used.insert(format!("FINAL/{folder}/{name}").to_lowercase(), 1);
        let rel = format!("{folder}/{name}");
        let dest = q.output.join(&rel);
        require(
            dest.to_string_lossy().encode_utf16().count() < 240,
            "organized_path_too_long_choose_flat_or_shorter_workdir",
        )?;
        out.push(json!({"ordinal":r["ordinal"],"object_ref":r["object_ref"],"source_original":r["source"],"derived_output":r["output"],"sha256":r["output"]["sha256"],"bytes":r["output"]["bytes"],"relative_path":rel,"destination":dest,"cover":r["cover"],"original_object":r["original_object"],"naming":{"title":title,"artist":artist,"album":album,"collision_index":collision,"unicode":"NFC","case_policy":"case_insensitive_collision_suffix","version_inference":"not_performed"}}));
        if b.batches.len()>1 {let ordinal=out.len()-1;let last=out.last_mut().ok_or("owned_item")?;last["prepared_ordinal"]=last["ordinal"].clone();last["ordinal"]=json!(ordinal);last["batch_index"]=json!(batch_index);}
    }
    Ok(out)
}
fn validate(q: &Request, b: &VerifiedGroup) -> Result<()> {
    let owned = owned_root(q,b)?;
    require(
        q.schema == "mixtape.owned-output-organize-request.v1"
            && matches!(q.folder_mode.as_str(), "flat" | "artist_album"),
        "owned_organize_request",
    )?;
    validate_owned_output(&owned, &q.output)?;
    require(
        !q.output.starts_with(&q.batch_run) && !q.batch_run.starts_with(&q.output),
        "organize_batch_overlap",
    )?;
    for batch in &b.batches {
    let run=p(&batch.result,"run")?;
    require(!q.output.starts_with(&run) && !run.starts_with(&q.output),"organize_additional_batch_overlap")?;
    for f in batch.plan["files"].as_array().ok_or("batch_files")? {
        require(
            !p(f, "path")?.starts_with(&q.output),
            "organize_original_overlap",
        )?;
    }
    for root in batch.plan["request"]["roots"].as_array().ok_or("batch_roots")? {
        let root = Path::new(root.as_str().ok_or("root")?);
        require(
            !q.output.starts_with(root) && !root.starts_with(&q.output),
            "organize_original_root_overlap",
        )?;
    }
    }
    if let Some(m) = &q.cancel_marker {
        validate_owned_output(&owned, m)?;
        require(!m.starts_with(&q.output), "organize_marker_scope")?;
        huaidj_identity_cover::source_index::no_links(m)?;
    }
    Ok(())
}
fn make_plan(q: &Request, b: &VerifiedGroup) -> Result<Value> {
    validate(q, b)?;
    let copied=items(q,b)?;
    if let Some(doc)=&b.ordered {
        for list in doc["playlists"].as_array().ok_or("owned_ordered_lists")? {
            let entries=list["entries"].as_array().ok_or("owned_ordered_entries")?;require(entries.len()<=10000 && list["playlist"].is_string(),"owned_ordered_list_contract")?;
            for (e,m) in entries.iter().zip(map_entries(entries,&copied)) {
                require(e["ordinal"].as_u64().is_some() && ((e["state"]=="matched" && e["prepared_output"].is_object() && m["state"]=="available") || (e["state"]!="matched" && e["prepared_output"].is_null())),"owned_ordered_output_binding")?;
            }
        }
    }
    Ok(
        json!({"schema":"mixtape.owned-output-organize-plan.v1","scope":"status_verified_task_derived_outputs_only","request":q,"batch_status_sha256":hash(&serde_json::to_vec(&b.result).map_err(|e|e.to_string())?),"items":copied,"source_write":false,"rb_write":false,"library_write":false,"safe_copy_protocol":"owned_outputs.v1_create_new_full_hash","legacy_synthetic_protocol":"unchanged","recovery_of":null}),
    )
}
fn plan(req: &Path, sha: &str, dir: &Path) -> Result<Value> {
    let (pin, v) = bound(req, sha)?;
    let q: Request = serde_json::from_value(v).map_err(|e| e.to_string())?;
    let b = group(&q)?;
    validate(&q, &b)?;
    validate_owned_output(&owned_root(&q,&b)?, dir)?;
    require(
        !dir.exists() && !dir.starts_with(&q.output) && !q.output.starts_with(dir),
        "organize_preview_scope",
    )?;
    let _d = own_dirs(dir.parent().ok_or("preview_parent")?)?;
    fs::create_dir(dir).map_err(|e| e.to_string())?;
    save(&dir.join("organize-plan.json"), &make_plan(&q, &b)?)?;
    pin.check()?;
    Ok(
        json!({"status":"preview","plan":dir.join("organize-plan.json"),"plan_sha256":file_hash(&dir.join("organize-plan.json"))?,"item_count":b.ready.len(),"copy_started":false}),
    )
}
fn load(plan: &Path, sha: &str) -> Result<(ReadOnlyFile, Value, Request, VerifiedGroup)> {
    let (pin, v) = bound(plan, sha)?;
    require(
        v["schema"] == "mixtape.owned-output-organize-plan.v1",
        "owned_plan_schema",
    )?;
    let q: Request = serde_json::from_value(v["request"].clone()).map_err(|e| e.to_string())?;
    let b = group(&q)?;
    let mut expected = make_plan(&q, &b)?;
    expected["recovery_of"] = v["recovery_of"].clone();
    require(expected == v, "organize_plan_replay")?;
    Ok((pin, v, q, b))
}
fn stopped(q: &Request) -> Result<bool> {
    if let Some(m) = &q.cancel_marker {
        huaidj_identity_cover::source_index::no_links(m)?;
        if m.exists() {
            let _ = ReadOnlyFile::open(m)?;
            return Ok(true);
        }
    }
    Ok(false)
}
fn csv_cell(v: &str) -> String {
    format!("\"{}\"", v.replace('"', "\"\""))
}
fn write_new(p: &Path, raw: &[u8]) -> Result<Value> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .map_err(|e| e.to_string())?;
    f.write_all(raw).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    let pin = ReadOnlyFile::open(p)?;
    require(pin.fact()["sha256"] == hash(raw), "artifact_readback")?;
    Ok(json!({"path":p,"sha256":hash(raw),"bytes":raw.len()}))
}
fn render(b: &VerifiedGroup, copied: &[Value]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut results = Vec::new();
    let mut sources = Vec::new();
    if let Some(doc)=&b.ordered {results=doc["playlists"].as_array().ok_or("owned_ordered_lists")?.clone();sources.push(json!({"kind":"bound_ordered_prepared_playlists","raw_source_and_identity":"preserved_in_each_entry"}));}
    else {for m in b.plan["migrations"].as_array().ok_or("migrations")? {
        let r = &m["result"];
        if let Some(ps) = r["playlists"].as_array() {
            for p in ps {
                results.push(p.clone());
            }
            sources.push(json!({"source":m["source"],"protected_export":r["protected_export"]}));
        } else {
            results.push(r.clone());
            sources.push(json!({"source":m["source"],"protected_export":r["protected_export"]}));
        }
    }
    }
    if results.is_empty() {
        results.push(json!({"playlist":"All successful outputs","entries":b.ready.iter().enumerate().map(|(at,r)|json!({"ordinal":at,"state":"matched","object_refs":[r["object_ref"]],"requested":{"path":r["source"]["path"]}})).collect::<Vec<_>>()}));
    }
    let mut playlists = Vec::new();
    let mut unresolved = Vec::new();
    let mut artifacts = Vec::new();
    for (at, r) in results.iter().enumerate() {
        let entries = map_entries(r["entries"].as_array().ok_or("playlist_entries")?, copied);
        let file = format!(
            "{:03}-{}.m3u8",
            at + 1,
            clean(r["playlist"].as_str().unwrap_or("Playlist"))
        );
        let mut text = String::from("#EXTM3U\n");
        for e in &entries {
            if e["state"] == "available" {
                text.push_str(s(e, "relative_path")?);
                text.push('\n');
            } else {
                text.push_str(&format!(
                    "#MIXTAPE_UNRESOLVED ordinal={} state={}\n",
                    e["ordinal"],
                    e["state"].as_str().unwrap_or("unknown")
                ));
                let mut u = e.clone();
                u["playlist_index"] = json!(at);
                u["playlist"] = r["playlist"].clone();
                unresolved.push(u);
            }
        }
        artifacts.push((file.clone(), text.into_bytes()));
        playlists.push(json!({"playlist":r["playlist"],"m3u8":file,"entries":entries,"protected_export":r["protected_export"],"order_and_duplicates_preserved":true}));
    }
    let mut csv = String::from("playlist,ordinal,state,requested_json,candidates_json,reason\r\n");
    for r in &unresolved {
        let fields = [
            r["playlist"].as_str().unwrap_or("").to_owned(),
            r["ordinal"].to_string(),
            r["state"].as_str().unwrap_or("unknown").to_owned(),
            r["requested"].to_string(),
            r["candidates"].to_string(),
            r["reason"].as_str().unwrap_or("").to_owned(),
        ];
        csv.push_str(
            &fields
                .iter()
                .map(|x| csv_cell(x))
                .collect::<Vec<_>>()
                .join(","),
        );
        csv.push_str("\r\n");
    }
    artifacts.push(("missing-and-ambiguous.csv".into(), csv.into_bytes()));
    artifacts.push(("missing-and-ambiguous.json".into(),serde_json::to_vec(&json!({"schema":"mixtape.owned-playlist-unresolved.v1","entries":unresolved,"unknown_price_is_zero":false,"purchase":false})).unwrap()));
    artifacts.push(("playlists.json".into(),serde_json::to_vec(&json!({"schema":"mixtape.owned-playlist-delivery.v1","playlists":playlists,"export_sources":sources,"rb_write":false,"original_vs_remix":"preserved_by_batch_identity_and_playlist_candidates"})).unwrap()));
    Ok(artifacts)
}
fn apply(plan_path: &Path, sha: &str) -> Result<Value> {
    let (pin, plan, q, b) = load(plan_path, sha)?;
    require(!q.output.exists(), "organize_output_exists")?;
    let _parent = own_dirs(q.output.parent().ok_or("output_parent")?)?;
    fs::create_dir(&q.output).map_err(|e| e.to_string())?;
    let _d = own_dirs(&q.output)?;
    save(&q.output.join("organize-plan.json"), &plan)?;
    fs::create_dir(q.output.join("events")).map_err(|e| e.to_string())?;
    let mut copied = Vec::new();
    let mut cancel = false;
    let mut error = None;
    for item in plan["items"].as_array().ok_or("items")? {
        if stopped(&q)? {
            cancel = true;
            break;
        }
        let r = (|| -> Result<Value> {
            let source = ReadOnlyFile::open(&p(&item["derived_output"], "path")?)?;
            require(
                source.fact()["sha256"] == item["sha256"]
                    && source.fact()["bytes"] == item["bytes"],
                "copy_source_drift",
            )?;
            let destination = p(item, "destination")?;
            let parent = destination.parent().ok_or("copy_parent")?;
            huaidj_identity_cover::source_index::no_links(parent)?;
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            let _parent = own_dirs(parent)?;
            source.intake_copy(&destination)?;
            let art = huaidj_conversion_core::native::copy_retained_artwork(
                &p(&item["derived_output"], "path")?,
                &destination,
            )
            .map_err(|e| e.to_string())?;
            let (cover_pin, cover) = bound(
                &p(&item["cover"], "document")?,
                s(&item["cover"], "sha256")?,
            )?;
            require(
                art["picture_sha256"] == cover["local_artwork"]["retained"]["sha256"],
                "copy_cover_binding",
            )?;
            cover_pin.check()?;
            let fact = ReadOnlyFile::open(&destination)?.fact();
            require(
                fact["sha256"] == item["sha256"] && fact["bytes"] == item["bytes"],
                "copy_readback",
            )?;
            let mut v = item.clone();
            v["state"] = json!("copied");
            v["destination_fact"] = fact;
            v["artwork_copy"] = art;
            Ok(v)
        })();
        match r {
            Ok(v) => copied.push(v),
            Err(e) => {
                error = Some(e);
                break;
            }
        }
        save(
            &q.output
                .join("events")
                .join(format!("{:05}.json", copied.len())),
            &json!({"schema":"mixtape.owned-copy-checkpoint.v1","plan_sha256":sha,"copied":copied}),
        )?;
    }
    let mut artifacts = Vec::new();
    for (name, raw) in render(&b, &copied)? {
        artifacts.push(write_new(&q.output.join(name), &raw)?);
    }
    pin.check()?;
    let code = if cancel {
        5
    } else if error.is_some() {
        3
    } else {
        0
    };
    let result = json!({"schema":"mixtape.owned-output-manifest.v1","status":if cancel{"cancelled"}else if error.is_some(){"failed"}else{"completed"},"exit_code":code,"run":q.output,"owned_workdir":b.result["owned_workdir"],"plan_sha256":file_hash(&q.output.join("organize-plan.json"))?,"batch_run":q.batch_run,"batch_result_sha256":q.batch_result_sha256,"copied":copied,"requested_count":plan["items"].as_array().unwrap().len(),"artifacts":artifacts,"error":error,"recovery_of":plan["recovery_of"],"source_write":false,"rb_write":false,"library_write":false,"legacy_scope_unchanged":true});
    save(&q.output.join("manifest.json"), &result)?;
    Ok(
        json!({"status":result["status"],"exit_code":code,"run":q.output,"manifest_sha256":file_hash(&q.output.join("manifest.json"))?,"copied":copied.len(),"requested":result["requested_count"],"artifacts":artifacts,"error":error}),
    )
}
fn record(root: &Path, sha: &str) -> Result<(ReadOnlyFile, Value)> {
    if root.join("manifest.json").exists() {
        return bound(&root.join("manifest.json"), sha);
    }
    let mut events: Vec<_> = fs::read_dir(root.join("events"))
        .map_err(|e| e.to_string())?
        .map(|e| e.map(|e| e.path()).map_err(|e| e.to_string()))
        .collect::<Result<_>>()?;
    events.sort();
    let last = events.last().ok_or("no_organization_checkpoint")?;
    let (pin, cp) = bound(last, sha)?;
    require(
        cp["schema"] == "mixtape.owned-copy-checkpoint.v1",
        "organization_checkpoint_schema",
    )?;
    Ok((
        pin,
        json!({"schema":"mixtape.owned-output-manifest.v1","run":root,"plan_sha256":cp["plan_sha256"],"copied":cp["copied"],"status":"failed","exit_code":3,"interrupted":true,"source_write":false,"rb_write":false,"library_write":false,"artifacts":null}),
    ))
}
fn verify(root: &Path, sha: &str) -> Result<Value> {
    let (pin, r) = record(root, sha)?;
    require(
        r["schema"] == "mixtape.owned-output-manifest.v1"
            && r["run"] == json!(root)
            && r["source_write"] == false
            && r["rb_write"] == false
            && r["library_write"] == false,
        "manifest_contract",
    )?;
    let (_plan, plan, q, b) = load(&root.join("organize-plan.json"), s(&r, "plan_sha256")?)?;
    require(q.output == root, "manifest_scope")?;
    let copied = r["copied"].as_array().ok_or("copied")?;
    let planned = plan["items"].as_array().ok_or("planned_items")?;
    require(copied.len() <= planned.len(), "manifest_count")?;
    if r["interrupted"] != true {
        require(
            r["requested_count"] == planned.len()
                && ((r["status"] == "completed"
                    && r["exit_code"] == 0
                    && copied.len() == planned.len())
                    || (r["status"] == "cancelled" && r["exit_code"] == 5)
                    || (r["status"] == "failed" && r["exit_code"] == 3 && !r["error"].is_null())),
            "manifest_terminal_summary",
        )?;
    }
    for (at, item) in copied.iter().enumerate() {
        let expected = &planned[at];
        let mut i = item.clone();
        let fields = i.as_object_mut().ok_or("manifest_item_object_required")?;
        fields.remove("state");
        fields.remove("destination_fact");
        fields.remove("artwork_copy");
        require(
            i == *expected && item["state"] == "copied",
            "manifest_item_binding",
        )?;
        let file = ReadOnlyFile::open(&p(item, "destination")?)?;
        require(
            file.fact() == item["destination_fact"] && file.fact()["sha256"] == expected["sha256"],
            "organized_output_changed",
        )?;
        let (cover_pin, cover) = bound(
            &p(&expected["cover"], "document")?,
            s(&expected["cover"], "sha256")?,
        )?;
        require(
            item["artwork_copy"]["picture_sha256"] == cover["local_artwork"]["retained"]["sha256"],
            "organized_cover_binding",
        )?;
        cover_pin.check()?;
        if !item["artwork_copy"].is_null() {
            let a = &item["artwork_copy"];
            for (key, sha_key) in [("picture", "picture_sha256"), ("link", "link_sha256")] {
                let path = p(a, key)?;
                require(path.starts_with(root), "copied_artwork_scope")?;
                let pin = ReadOnlyFile::open(&path)?;
                require(pin.fact()["sha256"] == a[sha_key], "copied_artwork_changed")?;
            }
            let observed =
                huaidj_conversion_core::native::inspect_local_artwork(&p(item, "destination")?)
                    .map_err(|e| e.to_string())?;
            require(
                observed["retained"]["sha256"] == a["picture_sha256"],
                "copied_artwork_readback",
            )?;
        }
    }
    if r["interrupted"] != true {
        let rendered = render(&b, copied)?;
        let artifacts = r["artifacts"].as_array().ok_or("artifacts")?;
        require(rendered.len() == artifacts.len(), "delivery_artifact_count")?;
        for ((name, raw), a) in rendered.iter().zip(artifacts) {
            require(
                a["path"] == json!(root.join(name)) && a["sha256"] == hash(raw),
                "delivery_artifact_binding",
            )?;
            let pin = ReadOnlyFile::open(&root.join(name))?;
            require(
                pin.fact()["sha256"] == a["sha256"] && pin.raw_limit(32 * 1024 * 1024)? == *raw,
                "delivery_artifact_changed",
            )?;
        }
    }
    pin.check()?;
    Ok(r)
}
fn resume(root: &Path, sha: &str, out: &Path) -> Result<Value> {
    let old = verify(root, sha)?;
    require(
        old["status"] != "completed",
        "organize_resume_requires_incomplete",
    )?;
    let (_, _, mut q, b) = load(&root.join("organize-plan.json"), s(&old, "plan_sha256")?)?;
    q.output = out.into();
    q.cancel_marker = None;
    let mut next = make_plan(&q, &b)?;
    next["recovery_of"] = json!({"run":root,"manifest_sha256":sha,"copied":old["copied"].as_array().unwrap().len(),"strategy":"fresh_directory_create_new_copy_no_old_mutation"});
    let owned = owned_root(&q,&b)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let dir = owned.join(format!("organize-resume-plan-{stamp}"));
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    save(&dir.join("organize-plan.json"), &next)?;
    apply(
        &dir.join("organize-plan.json"),
        &file_hash(&dir.join("organize-plan.json"))?,
    )
}
pub fn cli(args: &[String]) -> (i32, Value) {
    let result = (|| -> Result<Value> {
        require(
            args.last().map(String::as_str) == Some("--json"),
            "json_required",
        )?;
        match args.get(2).map(String::as_str){Some("plan") if args.len()==7=>plan(Path::new(&args[3]),&args[4],Path::new(&args[5])),Some("apply") if args.len()==6=>apply(Path::new(&args[3]),&args[4]),Some("status") if args.len()==6=>{let r=verify(Path::new(&args[3]),&args[4])?;Ok(json!({"status":"verified","execution_status":r["status"],"copied":r["copied"],"artifacts":r["artifacts"],"source_write":false,"rb_write":false}))},Some("resume") if args.len()==7=>resume(Path::new(&args[3]),&args[4],Path::new(&args[5])),_=>Err("usage: library owned plan REQUEST SHA NEW_PREVIEW --json | apply PLAN SHA --json | status RUN SHA --json | resume RUN SHA NEW_RUN --json".into())}
    })();
    match result {
        Ok(v) => (v["exit_code"].as_i64().unwrap_or(0) as i32, v),
        Err(e) => (
            2,
            json!({"status":"rejected","error":e,"source_write":false,"rb_write":false}),
        ),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn ordered_prepared_entries_require_exact_output_path_sha_and_keep_held_positions() {
        let rows=vec![json!({"ordinal":0,"state":"matched","prepared_output":{"path":"C:/owned/a.mp3","sha256":"same"},"requested":{"version":"Extended é"}}),json!({"ordinal":1,"state":"missing","prepared_output":null,"requested":{"title":"未找到"}}),json!({"ordinal":2,"state":"matched","prepared_output":{"path":"C:/owned/a.mp3","sha256":"same"}}),json!({"ordinal":3,"state":"matched","prepared_output":{"path":"C:/owned/a.mp3","sha256":"forged"}})];
        let copies=vec![json!({"object_ref":"some-local-ref","derived_output":{"path":"C:/owned/a.mp3"},"relative_path":"media/a.mp3","sha256":"same"})];
        let out=map_entries(&rows,&copies);assert_eq!(out[0]["state"],"available");assert_eq!(out[2]["relative_path"],out[0]["relative_path"]);assert_eq!(out[1],rows[1]);assert_eq!(out[3]["state"],"output_unavailable");assert_eq!(out[0]["requested"]["version"],"Extended é");
    }
    #[test]
    fn windows_names_are_safe_and_unicode_is_normalized() {
        assert_eq!(clean("NUL"), "_NUL");
        assert_eq!(clean("a:b?c. "), "a_b_c");
        assert_eq!(clean("e\u{301}"), "é");
    }
    #[test]
    fn long_owned_root_shortens_only_derived_filename_and_keeps_unique_suffix() {
        let stem = format!("artist - {}", "曲🙂".repeat(40));
        let first = filename(&stem, "wav", 1, 55).unwrap();
        let second = filename(&stem, "wav", 2, 55).unwrap();
        assert!(first.encode_utf16().count() <= 55);
        assert!(second.encode_utf16().count() <= 55);
        assert_ne!(first, second);
        assert!(second.ends_with("__0002.wav"));
        assert_eq!(
            filename("artist - title", "wav", 1, 100).unwrap(),
            "artist - title.wav"
        );
        assert!(filename(&stem, "wav", 1, 10).is_err());
    }
    #[test]
    fn delivery_preserves_ordinals_duplicates_and_missing() {
        let e = vec![
            json!({"ordinal":0,"state":"matched","object_refs":["a"]}),
            json!({"ordinal":1,"state":"matched","object_refs":["a"]}),
            json!({"ordinal":2,"state":"missing","object_refs":[]}),
        ];
        let c = vec![json!({"object_ref":"a","relative_path":"media/a.wav","sha256":"x"})];
        let m = map_entries(&e, &c);
        assert_eq!(m.len(), 3);
        assert_eq!(m[0]["relative_path"], "media/a.wav");
        assert_eq!(m[1]["relative_path"], "media/a.wav");
        assert_eq!(m[2]["state"], "missing");
    }
}
