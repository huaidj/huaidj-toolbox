//! Batch state machine shared by all launchers. No original library or RB writes.
pub mod tag_repair;
use huaidj_audio_prepare::{own_dirs, validate_owned_output, PreparedRun, ReadOnlyFile};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
pub type Result<T> = std::result::Result<T, String>;
pub const VERSION: &str = "0.5.8-key-cover.1";
pub fn hash(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}
pub fn file_hash(p: &Path) -> Result<String> {
    Ok(ReadOnlyFile::open(p)?.fact()["sha256"]
        .as_str()
        .ok_or("sha")?
        .into())
}
pub fn save(p: &Path, v: &Value) -> Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .map_err(|e| e.to_string())?;
    f.write_all(&serde_json::to_vec(v).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())
}
/// Tool template lookup (Q24/M4): a packaged runtime keeps `tool-template.json` beside the
/// executable, while a raw cargo build has none. `MIXTAPE_TOOL_TEMPLATE` names one
/// explicitly (absolute path); relative tool paths always resolve against the template's
/// own folder, so a raw-build EXE can drive a packaged runtime's tools.
///
/// The scanner pair inside the template must still be in the compiled whitelist
/// (`huaidj_audio_prepare::trusted_scanner_pair`): environment variables cannot widen it.
fn tool_template_path(runtime: &Path) -> Result<PathBuf> {
    if let Some(v) = std::env::var_os("MIXTAPE_TOOL_TEMPLATE") {
        if !v.is_empty() {
            let p = PathBuf::from(v);
            if !p.is_absolute() || !p.is_file() {
                return Err(format!(
                    "tool_template_missing: MIXTAPE_TOOL_TEMPLATE 必须指向已存在的绝对路径（当前取值 {}）。",
                    p.display()
                ));
            }
            return Ok(p);
        }
    }
    let p = runtime.join("tool-template.json");
    if !p.is_file() {
        return Err(format!(
            "tool_template_missing: 当前工具目录缺 tool-template.json（{}）；guided 命令需要打包式运行时布局。请从打包布局运行，或设置 MIXTAPE_TOOL_TEMPLATE 指向模板 JSON 的绝对路径。",
            p.display()
        ));
    }
    Ok(p)
}
pub fn tools_init(owned: &Path, out: &Path) -> Result<Value> {
    validate_owned_output(owned, out)?;
    fixed_drive(owned)?;
    huaidj_identity_cover::source_index::no_links(owned)?;
    require(owned.is_dir(), "workdir_must_exist")?;
    std::env::set_current_dir(owned).map_err(|e| e.to_string())?;
    let _dir = own_dirs(out.parent().ok_or("tools_parent")?)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let runtime = exe.parent().ok_or("runtime_parent")?;
    let template = tool_template_path(runtime)?;
    let template_dir = template.parent().ok_or("template_parent")?.to_path_buf();
    let pin = ReadOnlyFile::open(&template)?;
    let mut t = pin.json()?;
    for k in [
        "conversion_ffmpeg",
        "scanner",
        "scanner_manifest",
        "scan_ffmpeg",
        "scan_ffprobe",
    ] {
        let rel = Path::new(string(&t[k], "path")?);
        require(
            !rel.is_absolute()
                && rel
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
            "template_relative_tool_path",
        )?;
        t[k]["path"] = json!(template_dir.join(rel));
    }
    let facts = tool_facts(&t)?;
    save(out, &t)?;
    pin.check()?;
    Ok(
        json!({"status":"completed","tools":out,"tools_sha256":file_hash(out)?,"tool_facts":facts,"media_read":false,"source_write":false,"rb_write":false}),
    )
}
fn bound(p: &Path, s: &str) -> Result<(ReadOnlyFile, Value)> {
    let pin = ReadOnlyFile::open(p)?;
    if pin.fact()["sha256"] != s.to_lowercase() {
        return Err("document_sha_mismatch".into());
    }
    let v = serde_json::from_slice(&pin.raw_limit(32 * 1024 * 1024)?).map_err(|e| e.to_string())?;
    Ok((pin, v))
}
fn string<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(|| format!("missing {k}"))
}
fn path(v: &Value, k: &str) -> Result<PathBuf> {
    Ok(PathBuf::from(string(v, k)?))
}
fn require(v: bool, e: &str) -> Result<()> {
    if v {
        Ok(())
    } else {
        Err(e.into())
    }
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub path: PathBuf,
    pub sha256: String,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Playlist {
    pub path: PathBuf,
    pub sha256: String,
    pub format: String,
    pub name: String,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Artwork {
    pub path: PathBuf,
    pub sha256: String,
    pub reviewed_identity: String,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub source: PathBuf,
    pub source_sha256: String,
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
    pub artwork: Option<Artwork>,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema: String,
    pub sources: Vec<PathBuf>,
    #[serde(default)]
    pub roots: Vec<PathBuf>,
    pub max_files: usize,
    pub owned_workdir: PathBuf,
    pub output: PathBuf,
    pub tools: Document,
    pub preset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<huaidj_conversion_core::Device>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<Document>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_database: Option<Document>,
    #[serde(default)]
    pub playlists: Vec<Playlist>,
    #[serde(default)]
    pub edits: Vec<Edit>,
    pub health: bool,
    pub cancel_marker: Option<PathBuf>,
    pub write_new_owned_outputs: bool,
    pub rb_write: bool,
    pub library_write: bool,
}
fn conversion(q: &Request) -> Value {
    let mut value=json!({"backend":"native_shared","preset":q.preset,"sample_rate":q.sample_rate,"cover_policy":"preserve","analyze_quality":false,"device":q.device});
    if let Some(r)=&q.key_file {value["key_file"]=json!(r.path);}
    if let Some(r)=&q.key_database {value["key_database"]=json!(r.path);}
    value
}
fn provided_key(r:&Document,limit:u64)->Result<ReadOnlyFile>{
    huaidj_conversion_outcome::validate_local_path(&r.path)?;
    let pin=ReadOnlyFile::open(&r.path)?;
    require(pin.fact()["sha256"]==r.sha256.to_lowercase(),"provided_key_content_changed")?;
    require(pin.fact()["bytes"].as_u64().unwrap_or(u64::MAX)<=limit,"provided_key_size_limit")?;
    Ok(pin)
}
fn key_pins(q:&Request)->Result<Vec<ReadOnlyFile>>{
    let mut pins=vec![];
    for (r,limit) in [(&q.key_file,32768),(&q.key_database,128*1024*1024)] {
        if let Some(r)=r {require(!r.path.starts_with(&q.output),"provided_key_inside_output")?;pins.push(provided_key(r,limit)?);}
    }
    Ok(pins)
}
fn validate(q: &Request) -> Result<()> {
    require(
        q.schema == "mixtape.batch-request.v1"
            && q.write_new_owned_outputs
            && !q.rb_write
            && !q.library_write,
        "batch_authority",
    )?;
    require(
        q.max_files > 0
            && q.max_files <= 10000
            && q.sources.len() <= 10000
            && q.roots.len() <= 32
            && q.playlists.len() <= 32
            && q.edits.len() <= 10000,
        "batch_limit",
    )?;
    validate_owned_output(&q.owned_workdir, &q.output)?;
    fixed_drive(&q.owned_workdir)?;
    let options: huaidj_conversion_core::native::Options =
        serde_json::from_value(conversion(q)).map_err(|e| e.to_string())?;
    options.validate().map_err(|e| e.to_string())?;
    for p in &q.sources {
        huaidj_conversion_outcome::validate_local_path(p)?;
        require(!p.starts_with(&q.output), "source_inside_output")?;
    }
    for p in &q.roots {
        huaidj_conversion_outcome::validate_local_path(p)?;
        huaidj_identity_cover::source_index::no_links(p)?;
        require(
            !q.output.starts_with(p) && !p.starts_with(&q.output),
            "root_output_overlap",
        )?;
    }
    if let Some(m) = &q.cancel_marker {
        validate_owned_output(&q.owned_workdir, m)?;
        require(!m.starts_with(&q.output), "marker_inside_output")?;
        huaidj_identity_cover::source_index::no_links(m)?;
    }
    let mut seen = std::collections::BTreeSet::new();
    for e in &q.edits {
        require(
            seen.insert(e.source.to_string_lossy().replace('/', "\\").to_lowercase()),
            "ambiguous_edit_mapping",
        )?;
        require(!e.tags.is_empty() || e.artwork.is_some(), "empty_edit")?;
        if let Some(a) = &e.artwork {
            require(
                huaidj_identity_cover::review::identity_valid(&a.reviewed_identity),
                "unreviewed_artwork",
            )?;
            let pin = ReadOnlyFile::open(&a.path)?;
            require(
                pin.fact()["sha256"] == a.sha256.to_lowercase(),
                "artwork_sha",
            )?;
            pin.raw_limit(20 * 1024 * 1024)?;
        }
    }
    Ok(())
}
fn fixed_drive(p: &Path) -> Result<()> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let s = p.to_string_lossy();
    let mut r: Vec<u16> = format!("{}\\", &s[..2]).encode_utf16().collect();
    r.push(0);
    require(
        unsafe { GetDriveTypeW(r.as_ptr()) } == 3,
        "owned_workdir_requires_fixed_local_drive",
    )
}
fn workspace(q: &Request) -> Result<()> {
    validate(q)?;
    huaidj_identity_cover::source_index::no_links(&q.owned_workdir)?;
    require(q.owned_workdir.is_dir(), "workdir_must_exist")?;
    std::env::set_current_dir(&q.owned_workdir).map_err(|e| e.to_string())?;
    let _d = own_dirs(&q.owned_workdir)?;
    Ok(())
}
fn enumeration(q: &Request) -> Result<Vec<PathBuf>> {
    huaidj_library_inventory::local::enumerate(&huaidj_library_inventory::local::Request {
        schema: "mixtape.local-inventory-request.v1".into(),
        sources: q.sources.clone(),
        roots: q.roots.clone(),
        max_files: q.max_files,
        cancel_marker: None,
    })
}
fn tool_facts(v: &Value) -> Result<Vec<Value>> {
    require(
        v["schema"] == "mixtape.audio-prepare-tools.v2",
        "batch_tools_schema",
    )?;
    let mut facts = Vec::new();
    for k in [
        "conversion_ffmpeg",
        "scanner",
        "scanner_manifest",
        "scan_ffmpeg",
        "scan_ffprobe",
    ] {
        let p = ReadOnlyFile::open(&path(&v[k], "path")?)?;
        require(p.fact()["sha256"] == v[k]["sha256"], "tool_sha")?;
        facts.push(json!({"role":k,"fact":p.fact(),"version":v[k]["version"]}));
    }
    let _ = huaidj_audio_prepare::trusted_scanner_pair(
        string(&v["scanner"], "sha256")?,
        string(&v["scanner_manifest"], "sha256")?,
    )?;
    require(
        v["conversion_ffmpeg"]["sha256"]
            == "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3"
            && v["scan_ffmpeg"]["sha256"]
                == "05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740"
            && v["scan_ffprobe"]["sha256"]
                == "51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b",
        "untrusted_batch_tools",
    )?;
    Ok(facts)
}
fn inventory(raw: &[u8]) -> Result<huaidj_library_inventory::Inventory> {
    let v: Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    if v["schema"] == "mixtape.empty-batch-inventory.v1" {
        return Ok(huaidj_library_inventory::Inventory {
            schema: "empty_batch_unverified".into(),
            module_version: VERSION.into(),
            inventory_sha256: hash(raw),
            sources: vec![],
            source_assertions: v,
            can_write: false,
            objects: vec![],
            placements: vec![],
        });
    }
    huaidj_library_inventory::read_inventory(raw)
}
fn migrations(q: &Request, raw: &[u8]) -> Result<Vec<Value>> {
    let inv = inventory(raw)?;
    let mut out = Vec::new();
    for p in &q.playlists {
        let pin = ReadOnlyFile::open(&p.path)?;
        require(
            pin.fact()["sha256"] == p.sha256.to_lowercase(),
            "playlist_sha",
        )?;
        let bytes = pin.raw_limit(8 * 1024 * 1024)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|e| e.to_string())?
            .trim_start_matches('\u{feff}');
        let v = match p.format.as_str() {
            "m3u" | "m3u8" => huaidj_library_inventory::workflow::playlist(
                &inv,
                &huaidj_library_inventory::workflow::m3u(
                    text,
                    p.path.parent().ok_or("playlist_parent")?,
                    &p.name,
                )?,
            )?,
            "csv" => {
                let parsed = huaidj_library_inventory::playlist_import::csv(text, &p.name)?;
                let mut v =
                    huaidj_library_inventory::workflow::playlist(&inv, &parsed["request"])?;
                v["protected_export"] = parsed["protected_export"].clone();
                v
            }
            "xml" => huaidj_library_inventory::playlist_import::xml(&inv, text)?,
            "json" => huaidj_library_inventory::workflow::playlist(
                &inv,
                &serde_json::from_str(text).map_err(|e| e.to_string())?,
            )?,
            _ => return Err("playlist_format".into()),
        };
        out.push(json!({"source":p,"result":v}));
        pin.check()?;
    }
    Ok(out)
}
fn plan_items(q: &Request, raw: &[u8], facts: &[Value]) -> Result<Vec<Value>> {
    let inv = inventory(raw)?;
    let document_sha = hash(raw);
    let mut out = Vec::new();
    for (at, f) in facts.iter().enumerate() {
        let p = path(f, "path")?;
        let object = inv.objects.iter().find(|o| {
            o.input
                .canonical_file_path
                .eq_ignore_ascii_case(&p.to_string_lossy())
        });
        let selected: Vec<_> = q.edits.iter().filter(|e| e.source == p).collect();
        require(selected.len() <= 1, "ambiguous_edit_mapping")?;
        if let Some(e) = selected.first() {
            require(
                f["sha256"] == e.source_sha256.to_lowercase(),
                "edit_source_sha",
            )?;
        }
        let (reference, plan) = if let Some(o) = object {
            let opt=serde_json::to_vec(&json!({"schema":"mixtape.inventory-prepare-plan-options.v1","object_refs":[o.input.object_ref],"mode":"convert_and_scan","preset":q.preset,"analyze_quality":false,"owned_workdir":q.owned_workdir,"planned_output":q.output.join(format!("item-{at:05}")).join("prepared")})).map_err(|e|e.to_string())?;
            (
                json!(o.input.object_ref),
                huaidj_library_inventory::prepare_plan::plan_from_inventory_unverified(
                    &inv,
                    &document_sha,
                    &opt,
                    &hash(&opt),
                )?,
            )
        } else {
            (Value::Null, Value::Null)
        };
        out.push(json!({"ordinal":at,"source":f,"object_ref":reference,"prepare_plan":plan,"edit":selected.first(),"planning_error":if object.is_none(){Some("inventory_probe_failed")}else{None},"quality":"unknown","rb_identity":"unknown"}));
    }
    for e in &q.edits {
        require(
            facts.iter().any(|f| f["path"] == json!(e.source)),
            "edit_outside_explicit_sources",
        )?;
    }
    Ok(out)
}
pub fn preview(req_path: &Path, req_sha: &str, dir: &Path) -> Result<Value> {
    let (request_pin, request) = bound(req_path, req_sha)?;
    let q: Request = serde_json::from_value(request.clone()).map_err(|e| e.to_string())?;
    workspace(&q)?;
    let key_pins=key_pins(&q)?;
    validate_owned_output(&q.owned_workdir, dir)?;
    require(
        !dir.starts_with(&q.output) && !q.output.starts_with(dir),
        "preview_output_overlap",
    )?;
    require(!dir.exists(), "preview_exists")?;
    let (tools_pin, tools) = bound(&q.tools.path, &q.tools.sha256)?;
    let tf = tool_facts(&tools)?;
    let files = enumeration(&q)?;
    let pins: Vec<_> = files
        .iter()
        .map(|p| ReadOnlyFile::open(p))
        .collect::<Result<_>>()?;
    let facts: Vec<_> = pins.iter().map(|p| p.fact()).collect();
    let _parent = own_dirs(dir.parent().ok_or("preview_parent")?)?;
    fs::create_dir(dir).map_err(|e| e.to_string())?;
    save(&dir.join("request.json"), &request)?;
    save(&dir.join("tools.json"), &tools)?;
    let iq = huaidj_library_inventory::local::Request {
        schema: "mixtape.local-inventory-request.v1".into(),
        sources: files,
        roots: vec![],
        max_files: q.max_files,
        cancel_marker: None,
    };
    let (_, iv) = huaidj_library_inventory::local::run(
        &iq,
        &dir.join("tools.json"),
        &file_hash(&dir.join("tools.json"))?,
        &dir.join("inventory"),
    )?;
    let inventory_path = dir.join("inventory/inventory.json");
    if !inventory_path.exists() {
        save(
            &inventory_path,
            &json!({"schema":"mixtape.empty-batch-inventory.v1","inventory_result":iv,"valid_library_inventory":false,"objects":[],"can_write":false}),
        )?;
    }
    let inv_pin = ReadOnlyFile::open(&inventory_path)?;
    let raw = inv_pin.raw_limit(32 * 1024 * 1024)?;
    let plan = json!({"schema":"mixtape.batch-plan.v1","version":VERSION,"request":request,"request_document_sha256":req_sha.to_lowercase(),"saved_request_sha256":file_hash(&dir.join("request.json"))?,"tools_document":dir.join("tools.json"),"tools_document_sha256":file_hash(&dir.join("tools.json"))?,"external_tools_sha256":q.tools.sha256,"tool_facts":tf,"files":facts,"inventory":inventory_path,"inventory_document_sha256":hash(&raw),"inventory_result":iv,"migrations":migrations(&q,&raw)?,"items":plan_items(&q,&raw,&facts)?,"output":q.output,"owned_workdir":q.owned_workdir,"source_write":false,"rb_write":false,"conversion_started":false,"recovery_of":null});
    require(
        serde_json::to_vec(&plan).map_err(|e| e.to_string())?.len() <= 32 * 1024 * 1024,
        "batch_plan_limit_32MiB_reduce_scope",
    )?;
    save(&dir.join("batch-plan.json"), &plan)?;
    for p in &pins {
        p.check()?;
    }
    for p in &key_pins {p.check()?;}
    request_pin.check()?;
    tools_pin.check()?;
    inv_pin.check()?;
    Ok(
        json!({"status":"preview","plan":dir.join("batch-plan.json"),"plan_sha256":file_hash(&dir.join("batch-plan.json"))?,"item_count":facts.len(),"inventory_errors":iv["errors"],"conversion_started":false,"source_write":false,"rb_write":false}),
    )
}
struct PlanLease {
    q: Request,
    v: Value,
    pins: Vec<ReadOnlyFile>,
}
fn load_plan(p: &Path, s: &str, live: bool) -> Result<PlanLease> {
    let (pin, v) = bound(p, s)?;
    require(
        v["schema"] == "mixtape.batch-plan.v1"
            && v["source_write"] == false
            && v["rb_write"] == false
            && v["conversion_started"] == false,
        "batch_plan_contract",
    )?;
    let q: Request = serde_json::from_value(v["request"].clone()).map_err(|e| e.to_string())?;
    workspace(&q)?;
    require(
        v["output"] == json!(q.output) && v["owned_workdir"] == json!(q.owned_workdir),
        "plan_scope_binding",
    )?;
    let (tp, t) = bound(
        &path(&v, "tools_document")?,
        string(&v, "tools_document_sha256")?,
    )?;
    let (external, et) = bound(&q.tools.path, &q.tools.sha256)?;
    require(
        t == et && json!(tool_facts(&t)?) == v["tool_facts"],
        "tools_plan_drift",
    )?;
    let (ip, _) = bound(
        &path(&v, "inventory")?,
        string(&v, "inventory_document_sha256")?,
    )?;
    let raw = ip.raw_limit(32 * 1024 * 1024)?;
    let facts = v["files"].as_array().ok_or("plan_files")?;
    require(
        json!(plan_items(&q, &raw, facts)?) == v["items"]
            && json!(migrations(&q, &raw)?) == v["migrations"],
        "plan_replay_disagreement",
    )?;
    let mut pins = vec![pin, tp, external, ip];
    if live {
        pins.extend(key_pins(&q)?);
        let files = enumeration(&q)?;
        require(
            files.len() == facts.len()
                && files.iter().zip(facts).all(|(p, f)| json!(p) == f["path"]),
            "source_scope_drift",
        )?;
        for f in facts {
            let p = ReadOnlyFile::open(&path(f, "path")?)?;
            require(p.fact() == *f, "source_fact_drift")?;
            pins.push(p);
        }
    }
    Ok(PlanLease { q, v, pins })
}
pub fn summary(items: &[Value], cancel: bool) -> Value {
    let count = |s: &str| items.iter().filter(|i| i["state"] == s).count();
    let success = count("success");
    let failed = count("failed");
    let not_started = count("not_started");
    let cancelled = count("cancelled");
    let status = if cancel || cancelled > 0 {
        "cancelled"
    } else if failed > 0 || not_started > 0 {
        if success > 0 {
            "partial"
        } else {
            "failed"
        }
    } else {
        "completed"
    };
    json!({"status":status,"success":success,"failed":failed,"not_started":not_started,"cancelled":cancelled,"total":items.len(),"exit_code":match status{"completed"=>0,"cancelled"=>5,"partial"=>4,_=>3}})
}
fn marker(q: &Request) -> Result<bool> {
    if let Some(p) = &q.cancel_marker {
        huaidj_identity_cover::source_index::no_links(p)?;
        if p.exists() {
            let _pin = ReadOnlyFile::open(p)?;
            return Ok(true);
        }
    }
    Ok(false)
}
fn prepare_one(q: &Request, item: &Value, tools: &Path) -> Result<Value> {
    let at = item["ordinal"].as_u64().ok_or("ordinal")?;
    let root = q.output.join(format!("item-{at:05}"));
    fs::create_dir(&root).map_err(|e| e.to_string())?;
    if item["prepare_plan"].is_null() {
        return Ok(
            json!({"ordinal":at,"state":"failed","error":item["planning_error"],"source":item["source"],"object_ref":item["object_ref"]}),
        );
    }
    let pp = root.join("prepare-plan.json");
    save(&pp, &item["prepare_plan"])?;
    let req = json!({"schema":"mixtape.prepare-owned-execution-request.v1","object_ref":item["object_ref"],"plan_sha256":file_hash(&pp)?,"owned_workdir":q.owned_workdir,"output":root.join("prepared"),"source":{"path":item["source"]["path"],"sha256":item["source"]["sha256"],"bytes":item["source"]["bytes"]},"conversion":conversion(q),"authorization":{"read_owned_source":true,"write_new_owned_output":true,"rb_write":false,"library_write":false},"cancel_marker":q.cancel_marker,"recovery_of":null});
    let rp = root.join("execution-request.json");
    save(&rp, &req)?;
    let (code, result) = huaidj_audio_prepare::cli(&[
        "audio".into(),
        "apply-plan".into(),
        "--plan".into(),
        pp.display().to_string(),
        "--plan-sha256".into(),
        file_hash(&pp)?,
        "--request".into(),
        rp.display().to_string(),
        "--request-sha256".into(),
        file_hash(&rp)?,
        "--tools".into(),
        tools.display().to_string(),
        "--tools-sha256".into(),
        file_hash(tools)?,
        "--out".into(),
        root.join("prepared").display().to_string(),
        "--json".into(),
    ]);
    save(&root.join("prepare-call.json"), &result)?;
    let mut row = json!({"ordinal":at,"source":item["source"],"object_ref":item["object_ref"],"state":if code==5{"cancelled"}else{"failed"},"prepare":{"run":root.join("prepared"),"result_sha256":if root.join("prepared/apply-result.json").exists(){Some(file_hash(&root.join("prepared/apply-result.json"))?)}else{None}},"error":result["error"],"exit_code":code,"edit":null,"ready":null,"cover":null});
    if code != 0 {
        return Ok(row);
    }
    let ready = verify_prepare(&row)?;
    let converted = &result["native_result"]["items"][0]["conversion"];
    row["source_quality"] = source_quality(converted);
    row["output_quality"] = provisional_quality(converted,&q.preset);
    require(ready.len() == 1, "single_prepared_output")?;
    let mut final_fact = ready[0].clone();
    if !item["edit"].is_null() {
        let e = &item["edit"];
        let ep = root.join("edit-request.json");
        let er = json!({"schema":"mixtape.audio-edit-request.v1","source":{"path":final_fact["path"],"sha256":final_fact["sha256"],"bytes":final_fact["bytes"]},"tags":e["tags"],"artwork":e["artwork"],"owned_workdir":q.owned_workdir,"output":root.join("edited"),"cancel_marker":q.cancel_marker});
        save(&ep, &er)?;
        let (c, plan) = huaidj_audio_prepare::cli(&[
            "audio".into(),
            "edit-plan".into(),
            ep.display().to_string(),
            file_hash(&ep)?,
            "--json".into(),
        ]);
        if c != 0 {
            return Err(format!("edit-plan: {plan}"));
        }
        let epp = root.join("edit-plan.json");
        save(&epp, &plan)?;
        let (c, edit) = huaidj_audio_prepare::cli(&[
            "audio".into(),
            "edit".into(),
            epp.display().to_string(),
            file_hash(&epp)?,
            tools.display().to_string(),
            file_hash(tools)?,
            "--json".into(),
        ]);
        save(&root.join("edit-call.json"), &edit)?;
        row["edit"] = json!({"run":root.join("edited"),"result_sha256":if root.join("edited/edit-result.json").exists(){Some(file_hash(&root.join("edited/edit-result.json"))?)}else{None}});
        if c != 0 {
            row["state"] = json!(if c == 5 { "cancelled" } else { "failed" });
            row["error"] = json!(edit);
            row["exit_code"] = json!(c);
            return Ok(row);
        }
        let verified = verify_edit(&row, &final_fact, item)?;
        final_fact = verified.ready[0].clone();
    }
    row["ready"] = final_fact;
    row["cover"] = probe_cover(q, &row["ready"], &root)?;
    row["state"] = json!("success");
    row["exit_code"] = json!(0);
    row["error"] = Value::Null;
    Ok(row)
}
fn verify_prepare(row: &Value) -> Result<Vec<Value>> {
    let r = &row["prepare"];
    let (c, v) = huaidj_audio_prepare::cli(&[
        "audio".into(),
        "status".into(),
        "--run".into(),
        path(r, "run")?.display().to_string(),
        "--result-sha256".into(),
        string(r, "result_sha256")?.into(),
        "--json".into(),
    ]);
    require(
        c == 0 && v["verified"] == true && v["execution_exit_code"] == 0,
        "single_status_not_success",
    )?;
    Ok(v["ready"].as_array().ok_or("single_ready")?.clone())
}
fn verify_edit(row: &Value, prepared: &Value, item: &Value) -> Result<PreparedRun> {
    let e = &row["edit"];
    let root = path(e, "run")?;
    let (_pin, v) = bound(&root.join("edit-result.json"), string(e, "result_sha256")?)?;
    require(
        v["schema"] == "mixtape.audio-edit-result.v1"
            && v["exit_code"] == 0
            && v["source_before"] == v["source_after"]
            && v["source_before"]["path"] == prepared["path"]
            && v["source_before"]["sha256"] == prepared["sha256"],
        "edit_status_source",
    )?;
    let (_plan, p) = bound(&root.join("plan.json"), string(&v, "plan_sha256")?)?;
    require(
        p["request"]["source"]["path"] == prepared["path"]
            && p["request"]["source"]["sha256"] == prepared["sha256"]
            && p["request"]["tags"] == item["edit"]["tags"]
            && p["request"]["artwork"] == item["edit"]["artwork"],
        "edit_batch_binding",
    )?;
    let native = path(&v, "native_run")?;
    require(native == root.join("verification"), "edit_native_scope")?;
    let verified =
        huaidj_audio_prepare::verify_prepared_run(&native, string(&v, "native_result_sha256")?)?;
    require(
        verified.result == v["post_scan"]
            && verified.ready.len() == 1
            && verified.ready[0]["sha256"] == v["edit"]["output"]["sha256"],
        "edit_native_binding",
    )?;
    require(
        v["edit"]["pcm_before_sha256"].as_str().is_some()
            && v["edit"]["pcm_before_sha256"] == v["edit"]["pcm_after_sha256"]
            && v["edit"]["requested_tags"] == item["edit"]["tags"],
        "edit_pcm_and_tags_binding",
    )?;
    let original = ReadOnlyFile::open(&path(prepared, "path")?)?;
    require(original.fact() == v["source_before"], "edit_original_drift")?;
    Ok(verified)
}
fn probe_cover(q: &Request, output: &Value, root: &Path) -> Result<Value> {
    let (_t, t) = bound(&q.tools.path, &q.tools.sha256)?;
    let exe = path(&t["scan_ffprobe"], "path")?;
    let p = ReadOnlyFile::open(&exe)?;
    require(
        p.fact()["sha256"] == t["scan_ffprobe"]["sha256"],
        "cover_probe_tool",
    )?;
    let src = ReadOnlyFile::open(&path(output, "path")?)?;
    let got = huaidj_conversion_core::subprocess::background(exe)
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(path(output, "path")?)
        .output()
        .map_err(|e| e.to_string())?;
    let report: Value = serde_json::from_slice(&got.stdout).map_err(|e| e.to_string())?;
    let local = huaidj_conversion_core::native::inspect_local_artwork(&path(output, "path")?)
        .map_err(|e| e.to_string())?;
    let attached = report["streams"]
        .as_array()
        .ok_or("cover_probe_streams")?
        .iter()
        .any(|s| s["disposition"]["attached_pic"] == 1)
        || !local["adts_id3_embedded"].is_null();
    let v = json!({"state":if attached{"embedded_present"}else if !local["retained"].is_null(){"retained_only_missing_embedded"}else{"missing_embedded"},"basis":"pinned_ffprobe_streams_and_bounded_ADTS_ID3_or_portable_cover_link","local_artwork":local,"source_authenticity":"unknown","output_fact":src.fact(),"tool":p.fact(),"exit":got.status.code(),"report":report,"stderr":String::from_utf8_lossy(&got.stderr),"identity_auto_match":false});
    require(got.status.success(), "cover_probe_exit")?;
    save(&root.join("cover-check.json"), &v)?;
    src.check()?;
    p.check()?;
    Ok(
        json!({"document":root.join("cover-check.json"),"sha256":file_hash(&root.join("cover-check.json"))?,"state":v["state"]}),
    )
}
fn health(q: &Request, rows: &[Value], root: &Path, cache: Option<Value>) -> Result<Value> {
    let files: Vec<_> = rows
        .iter()
        .filter(|r| r["state"] == "success")
        .map(|r| r["ready"]["path"].clone())
        .collect();
    if !q.health || files.is_empty() {
        return Ok(
            json!({"status":"not_run","reason":if !q.health{"not_requested"}else{"no_successful_outputs"}}),
        );
    }
    let rp = root.join("health-request.json");
    save(
        &rp,
        &json!({"schema":"mixtape.health-scan-request.v1","owned_workdir":q.owned_workdir,"sources":files,"roots":[],"cache":cache,"cancel_marker":q.cancel_marker}),
    )?;
    let (code, v) = huaidj_audio_prepare::cli(&[
        "health".into(),
        "scan".into(),
        "--request".into(),
        rp.display().to_string(),
        "--request-sha256".into(),
        file_hash(&rp)?,
        "--tools".into(),
        root.join("tools.json").display().to_string(),
        "--tools-sha256".into(),
        file_hash(&root.join("tools.json"))?,
        "--out".into(),
        root.join("health").display().to_string(),
        "--json".into(),
    ]);
    Ok(
        json!({"exit_code":code,"run":root.join("health"),"result_sha256":if root.join("health/health-result.json").is_file(){Some(file_hash(&root.join("health/health-result.json"))?)}else{None},"result":v}),
    )
}
fn execute(p: &Path, s: &str, reused: Option<&VerifiedBatch>) -> Result<Value> {
    let lease = load_plan(p, s, true)?;
    let q = &lease.q;
    require(!q.output.exists(), "batch_output_exists")?;
    let _dirs = own_dirs(q.output.parent().ok_or("output_parent")?)?;
    fs::create_dir(&q.output).map_err(|e| e.to_string())?;
    let _out = own_dirs(&q.output)?;
    let (_tp, t) = bound(
        &path(&lease.v, "tools_document")?,
        string(&lease.v, "tools_document_sha256")?,
    )?;
    save(&q.output.join("tools.json"), &t)?;
    save(&q.output.join("batch-plan.json"), &lease.v)?;
    fs::create_dir(q.output.join("events")).map_err(|e| e.to_string())?;
    let mut rows:Vec<Value>=lease.v["items"].as_array().ok_or("items")?.iter().map(|i|json!({"ordinal":i["ordinal"],"state":"not_started","source":i["source"],"object_ref":i["object_ref"]})).collect();
    let mut stopped = false;
    if let Some(old) = reused {
        for r in old.result["items"].as_array().ok_or("old_items")? {
            if r["state"] == "success" {
                let at = r["ordinal"].as_u64().ok_or("reuse_ordinal")? as usize;
                require(rows[at]["source"] == r["source"], "reuse_source_drift")?;
                rows[at] = r.clone();
                rows[at]["reused_from"] = lease.v["recovery_of"].clone();
            }
        }
    }
    save(
        &q.output.join("events/00000.json"),
        &json!({"schema":"mixtape.batch-checkpoint.v1","plan_sha256":file_hash(&q.output.join("batch-plan.json"))?,"items":rows,"summary":summary(&rows,false)}),
    )?;
    for at in 0..rows.len() {
        if rows[at]["state"] == "success" {
            continue;
        }
        if marker(q)? {
            stopped = true;
            break;
        }
        let item = &lease.v["items"][at];
        rows[at] = match prepare_one(q, item, &q.output.join("tools.json")) {
            Ok(v) => v,
            Err(e) => {
                json!({"ordinal":at,"source":item["source"],"object_ref":item["object_ref"],"state":if marker(q)?{"cancelled"}else{"failed"},"error":e,"ready":null})
            }
        };
        save(
            &q.output.join("events").join(format!("{:05}.json", at + 1)),
            &json!({"schema":"mixtape.batch-checkpoint.v1","plan_sha256":file_hash(&q.output.join("batch-plan.json"))?,"items":rows,"summary":summary(&rows,rows[at]["state"]=="cancelled")}),
        )?;
        if rows[at]["state"] == "cancelled" {
            stopped = true;
            break;
        }
    }
    let cache = reused.and_then(|b| {
        b.result["health"]["result_sha256"]
            .as_str()
            .and_then(|sha| {
                path(&b.result["health"], "run")
                    .ok()
                    .map(|p| json!({"path":p.join("health-result.json"),"sha256":sha}))
            })
    });
    let h = if stopped {
        json!({"status":"not_run","reason":"cancelled"})
    } else {
        health(q, &rows, &q.output, cache)?
    };
    // Describe the actual final copy, including post-tag scan, using existing bound artifacts.
    for row in rows.iter_mut().filter(|r|r["state"]=="success") {
        let (_cp, cover)=bound(&path(&row["cover"],"document")?,string(&row["cover"],"sha256")?)?;
        require(cover["output_fact"]==row["ready"],"final_quality_output_binding")?;
        let (_ap, applied)=bound(&path(&row["prepare"],"run")?.join("apply-result.json"),string(&row["prepare"],"result_sha256")?)?;
        let converted=&applied["native_result"]["items"][0]["conversion"];
        let item=h["result"]["items"].as_array().and_then(|a|a.iter().find(|i|i["fact"]==row["ready"])).cloned().unwrap_or(Value::Null);
        row["output_quality"]=huaidj_audio_prepare::quality::preparation(converted,&cover["report"],&item);
        row["output_quality"]["requested_preset"]=json!(q.preset);
    }
    stopped |= marker(q)? || h["exit_code"] == 5;
    let mut sum = summary(&rows, stopped);
    if !stopped && h["exit_code"].as_i64().is_some_and(|c| c != 0) {
        sum["status"] = json!("partial");
        sum["exit_code"] = json!(4)
    }
    for pin in &lease.pins {
        pin.check()?;
    }
    let result = json!({"schema":"mixtape.batch-result.v1","version":VERSION,"status":sum["status"],"exit_code":sum["exit_code"],"summary":sum,"run":q.output,"owned_workdir":q.owned_workdir,"plan_sha256":file_hash(&q.output.join("batch-plan.json"))?,"tools_sha256":file_hash(&q.output.join("tools.json"))?,"items":rows,"health":h,"recovery_of":lease.v["recovery_of"],"source_write":false,"rb_write":false,"library_write":false,"production_accepted":false});
    save(&q.output.join("batch-result.json"), &result)?;
    Ok(
        json!({"status":result["status"],"exit_code":result["exit_code"],"run":q.output,"result_sha256":file_hash(&q.output.join("batch-result.json"))?,"summary":sum,"health":h,"source_write":false,"rb_write":false}),
    )
}
/// A fresh status replay with live pins; organization accepts this type, never arbitrary paths.
pub struct VerifiedBatch {
    pub result: Value,
    pub plan: Value,
    pub ready: Vec<Value>,
    _pins: Vec<ReadOnlyFile>,
    _native: Vec<PreparedRun>,
}
fn source_quality(converted:&Value)->Value {
    let mut v=huaidj_audio_prepare::quality::explain(&Value::Null,&Value::Null,&converted["output"]["source_probe"]);
    v["input_container"]=converted["output"]["source_container"].clone();
    v["decoded_source_sha256"]=converted["output"]["decoded_source_sha256"].clone();
    v
}
fn provisional_quality(converted:&Value,preset:&str)->Value {
    json!({"requested_preset":preset,"effective_preset":converted["plan"]["EffectivePreset"],"decision":converted["plan"]["Note"],"conversion_streams":converted["output"]["streams"],"measurement_stage":"before_optional_tag_edit","ancestry":"unknown","can_restore_information":false})
}
pub fn verify_run(root: &Path, sha: &str) -> Result<VerifiedBatch> {
    verify_inner(root, sha, 0)
}
fn record(root: &Path, sha: &str) -> Result<(ReadOnlyFile, Value)> {
    let terminal = root.join("batch-result.json");
    if terminal.exists() {
        return bound(&terminal, sha);
    }
    let mut events: Vec<PathBuf> = fs::read_dir(root.join("events"))
        .map_err(|e| e.to_string())?
        .map(|e| e.map(|e| e.path()).map_err(|e| e.to_string()))
        .collect::<Result<_>>()?;
    events.sort();
    let last = events.last().ok_or("no_recoverable_checkpoint")?;
    let (pin, cp) = bound(last, sha)?;
    require(
        cp["schema"] == "mixtape.batch-checkpoint.v1",
        "checkpoint_schema",
    )?;
    let (_plan, plan) = bound(&root.join("batch-plan.json"), string(&cp, "plan_sha256")?)?;
    let rows = cp["items"].as_array().ok_or("checkpoint_items")?;
    let sum = summary(rows, false);
    Ok((
        pin,
        json!({"schema":"mixtape.batch-result.v1","version":VERSION,"status":sum["status"],"exit_code":sum["exit_code"],"summary":sum,"run":root,"owned_workdir":plan["owned_workdir"],"plan_sha256":cp["plan_sha256"],"tools_sha256":file_hash(&root.join("tools.json"))?,"items":rows,"health":{"status":"not_run","reason":"interrupted_checkpoint"},"recovery_of":plan["recovery_of"],"interrupted":true,"checkpoint":last,"source_write":false,"rb_write":false,"library_write":false}),
    ))
}
fn verify_inner(root: &Path, sha: &str, depth: usize) -> Result<VerifiedBatch> {
    require(depth < 32, "recovery_depth_limit")?;
    let (rp, r) = record(root, sha)?;
    require(
        r["schema"] == "mixtape.batch-result.v1"
            && r["source_write"] == false
            && r["rb_write"] == false
            && r["library_write"] == false,
        "batch_result_contract",
    )?;
    let lease = load_plan(
        &root.join("batch-plan.json"),
        string(&r, "plan_sha256")?,
        true,
    )?;
    let q = &lease.q;
    require(
        q.output == root
            && r["run"] == json!(root)
            && r["owned_workdir"] == json!(q.owned_workdir)
            && r["recovery_of"] == lease.v["recovery_of"],
        "batch_result_scope",
    )?;
    let (tp, t) = bound(&root.join("tools.json"), string(&r, "tools_sha256")?)?;
    require(
        json!(tool_facts(&t)?) == lease.v["tool_facts"],
        "saved_tools_drift",
    )?;
    let rows = r["items"].as_array().ok_or("batch_items")?;
    let items = lease.v["items"].as_array().ok_or("plan_items")?;
    require(rows.len() == items.len(), "result_item_count")?;
    let mut pins = lease.pins;
    pins.extend([rp, tp]);
    let mut ready = Vec::new();
    let mut native = Vec::new();
    let old = if !r["recovery_of"].is_null() {
        let b = &r["recovery_of"];
        require(path(b, "run")? != root, "recovery_cycle")?;
        Some(verify_inner(
            &path(b, "run")?,
            string(b, "result_sha256")?,
            depth + 1,
        )?)
    } else {
        None
    };
    for (at, row) in rows.iter().enumerate() {
        require(
            row["ordinal"] == at
                && row["source"] == items[at]["source"]
                && row["object_ref"] == items[at]["object_ref"]
                && matches!(
                    row["state"].as_str(),
                    Some("success" | "failed" | "cancelled" | "not_started")
                ),
            "result_item_binding",
        )?;
        if row["state"] != "success" {
            require(row["ready"].is_null(), "failed_row_has_ready")?;
            // An edit failure can retain truthful source/conversion facts. They
            // still need their own successfully bound preparation, never a final
            // output or fabricated quality from an unsupported conversion.
            if !row["source_quality"].is_null() || !row["output_quality"].is_null() {
                verify_prepare(row)?;
                let (sp,single)=bound(&path(&row["prepare"],"run")?.join("apply-result.json"),string(&row["prepare"],"result_sha256")?)?;
                require(single["source_before"]==row["source"],"failed_quality_source_changed")?;
                let converted=&single["native_result"]["items"][0]["conversion"];
                require(source_quality(converted)==row["source_quality"] && provisional_quality(converted,&q.preset)==row["output_quality"],"failed_quality_explanation_changed")?;
                pins.push(sp);
            }
            continue;
        }
        if !row["reused_from"].is_null() {
            let prev = old.as_ref().ok_or("reuse_without_recovery")?;
            let mut expected = prev.result["items"][at].clone();
            expected["reused_from"] = r["recovery_of"].clone();
            require(expected == *row, "reuse_row_drift")?;
        }
        let pr = verify_prepare(row)?;
        require(pr.len() == 1, "batch_single_ready")?;
        let run = path(&row["prepare"], "run")?;
        let (sp, single) = bound(
            &run.join("apply-result.json"),
            string(&row["prepare"], "result_sha256")?,
        )?;
        if row["reused_from"].is_null() {
            require(
                run == root.join(format!("item-{at:05}/prepared")),
                "prepare_run_scope",
            )?;
        }
        require(
            single["source_before"] == row["source"],
            "prepared_batch_source",
        )?;
        let prepared = huaidj_audio_prepare::verify_prepared_run(
            &path(&single, "native_run")?,
            string(&single, "native_result_sha256")?,
        )?;
        require(prepared.ready == pr, "native_ready_binding")?;
        let converted=&single["native_result"]["items"][0]["conversion"];
        require(source_quality(converted)==row["source_quality"],"prepared_source_quality_changed")?;
        native.push(prepared);
        pins.push(sp);
        let mut fact = pr[0].clone();
        if !items[at]["edit"].is_null() {
            let e = verify_edit(row, &fact, &items[at])?;
            fact = e.ready[0].clone();
            native.push(e)
        } else {
            require(row["edit"].is_null(), "unexpected_edit")?;
        }
        require(fact == row["ready"], "batch_ready_disagreement")?;
        let out = ReadOnlyFile::open(&path(&fact, "path")?)?;
        require(
            out.fact()["sha256"] == fact["sha256"] && out.fact()["bytes"] == fact["bytes"],
            "batch_output_drift",
        )?;
        pins.push(out);
        let (cp, c) = bound(
            &path(&row["cover"], "document")?,
            string(&row["cover"], "sha256")?,
        )?;
        require(
            c["output_fact"] == fact && c["state"] == row["cover"]["state"],
            "cover_binding",
        )?;
        let observed =
            huaidj_conversion_core::native::inspect_local_artwork(&path(&fact, "path")?)
                .map_err(|e| e.to_string())?;
        require(observed == c["local_artwork"], "cover_observation_drift")?;
        if r["interrupted"] == true {
            if row["reused_from"].is_null() {
                require(provisional_quality(converted,&q.preset)==row["output_quality"],"prepared_checkpoint_quality_changed")?;
            }
            // Reused interrupted rows already equal the independently verified old row.
        } else {
            let measured=r["health"]["result"]["items"].as_array().and_then(|a|a.iter().find(|i|i["fact"]==fact)).cloned().unwrap_or(Value::Null);
            let mut expected=huaidj_audio_prepare::quality::preparation(converted,&c["report"],&measured);
            expected["requested_preset"]=json!(q.preset);
            require(expected==row["output_quality"],"prepared_final_quality_changed")?;
        }
        pins.push(cp);
        ready.push(json!({"ordinal":at,"object_ref":row["object_ref"],"source":row["source"],"output":fact,"cover":row["cover"],"original_object":items[at]["prepare_plan"]["items"][0]["original_object"]}));
    }
    let mut sum = summary(rows, r["status"] == "cancelled");
    if r["status"] != "cancelled" && r["health"]["exit_code"].as_i64().is_some_and(|c| c != 0) {
        sum["status"] = json!("partial");
        sum["exit_code"] = json!(4)
    }
    require(
        sum == r["summary"] && r["status"] == sum["status"] && r["exit_code"] == sum["exit_code"],
        "summary_drift",
    )?;
    if !r["health"]["result_sha256"].is_null() {
        let (hp, h) = bound(
            &path(&r["health"], "run")?.join("health-result.json"),
            string(&r["health"], "result_sha256")?,
        )?;
        require(h == r["health"]["result"], "health_binding")?;
        huaidj_audio_prepare::health_scan::verify_selected(&path(&r["health"],"run")?.join("health-result.json"),string(&r["health"],"result_sha256")?,&root.join("tools.json"),string(&r,"tools_sha256")?)?;

        pins.push(hp);
    }
    for p in &pins {
        p.check()?;
    }
    Ok(VerifiedBatch {
        result: r,
        plan: lease.v,
        ready,
        _pins: pins,
        _native: native,
    })
}
fn resume(root: &Path, sha: &str, out: &Path, marker: Option<PathBuf>) -> Result<Value> {
    let old = verify_run(root, sha)?;
    require(
        matches!(
            old.result["status"].as_str(),
            Some("cancelled" | "partial" | "failed")
        ),
        "resume_requires_incomplete_terminal",
    )?;
    let mut q: Request =
        serde_json::from_value(old.plan["request"].clone()).map_err(|e| e.to_string())?;
    q.output = out.into();
    q.cancel_marker = marker;
    workspace(&q)?;
    require(!out.exists(), "resume_output_exists")?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let dir = q.owned_workdir.join(format!("resume-plan-{stamp}"));
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let raw = ReadOnlyFile::open(&path(&old.plan, "inventory")?)?.raw_limit(32 * 1024 * 1024)?;
    let mut plan = old.plan.clone();
    plan["request"] = serde_json::to_value(&q).map_err(|e| e.to_string())?;
    plan["output"] = json!(out);
    plan["items"] = json!(plan_items(
        &q,
        &raw,
        plan["files"].as_array().ok_or("files")?
    )?);
    plan["recovery_of"] = json!({"run":root,"result_sha256":sha});
    save(&dir.join("batch-plan.json"), &plan)?;
    execute(
        &dir.join("batch-plan.json"),
        &file_hash(&dir.join("batch-plan.json"))?,
        Some(&old),
    )
}
pub fn cli(args: &[String]) -> (i32, Value) {
    let result = (|| -> Result<Value> {
        require(
            args.last().map(String::as_str) == Some("--json"),
            "json_required",
        )?;
        match args.get(2).map(String::as_str){
 Some("plan") if args.len()==7=>preview(Path::new(&args[3]),&args[4],Path::new(&args[5])),
 Some("apply") if args.len()==6=>execute(Path::new(&args[3]),&args[4],None),
 Some("status") if args.len()==6=>{let b=verify_run(Path::new(&args[3]),&args[4])?;Ok(json!({"status":"verified","execution_status":b.result["status"],"interrupted":b.result["interrupted"],"checkpoint":b.result["checkpoint"],"summary":b.result["summary"],"ready":b.ready,"result_sha256":args[4],"source_write":false,"rb_write":false}))},
 Some("cancel") if args.len()==6=>{let l=load_plan(Path::new(&args[3]),&args[4],false)?;let m=l.q.cancel_marker.as_ref().ok_or("plan_has_no_cancel_marker")?;require(!l.q.output.join("batch-result.json").exists(),"already_terminal")?;let _dirs=own_dirs(m.parent().ok_or("marker_parent")?)?;save(m,&json!({"schema":"mixtape.batch-cancel-marker.v1","plan_sha256":args[4]}))?;Ok(json!({"status":"cancel_requested","marker":m,"terminal":"await_apply_return_or_status"}))},
 Some("resume") if args.len()==7||args.len()==8=>resume(Path::new(&args[3]),&args[4],Path::new(&args[5]),if args.len()==8{Some(PathBuf::from(&args[6]))}else{None}),
 _=>Err("usage: audio batch plan REQUEST SHA NEW_PREVIEW --json | apply PLAN SHA --json | status RUN SHA --json | cancel PLAN SHA --json | resume RUN SHA NEW_RUN [NEW_MARKER] --json".into())
 }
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
    #[test]
    fn provided_key_document_pins_preview_content_and_preserves_legacy_requests(){
        let root=std::env::temp_dir().join(format!("batch-key-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let file=root.join("provided.key");fs::write(&file,b"public synthetic test key").unwrap();
        let q=json!({"schema":"mixtape.batch-request.v1","sources":[],"max_files":1,"owned_workdir":root,"output":root.join("out"),"tools":{"path":root.join("tools.json"),"sha256":"0".repeat(64)},"preset":"Original","health":true,"cancel_marker":null,"write_new_owned_outputs":true,"rb_write":false,"library_write":false});
        let legacy:Request=serde_json::from_value(q.clone()).unwrap();assert!(key_pins(&legacy).unwrap().is_empty());assert!(conversion(&legacy).get("key_file").is_none());
        let mut keyed=q;keyed["key_file"]=json!({"path":file,"sha256":file_hash(&file).unwrap()});
        let requested:Request=serde_json::from_value(keyed).unwrap();assert_eq!(conversion(&requested)["key_file"],json!(file));
        assert_eq!(key_pins(&requested).unwrap().len(),1);
        fs::write(&file,b"changed synthetic key").unwrap();assert!(key_pins(&requested).err().unwrap().contains("provided_key_content_changed"));
        fs::write(&file,vec![b'a';32769]).unwrap();let doc=Document{path:file.clone(),sha256:file_hash(&file).unwrap()};
        assert!(provided_key(&doc,32768).err().unwrap().contains("provided_key_size_limit"));
    }
    #[test]
    fn mixed_failures_are_partial_and_cancel_keeps_not_started() {
        let i = vec![
            json!({"state":"success"}),
            json!({"state":"failed"}),
            json!({"state":"not_started"}),
        ];
        let v = summary(&i, false);
        assert_eq!(v["status"], "partial");
        assert_eq!(v["success"], 1);
        assert_eq!(v["failed"], 1);
        assert_eq!(v["not_started"], 1);
        assert_eq!(summary(&i, true)["status"], "cancelled");
    }
    #[test]
    fn no_success_failure_is_not_completed() {
        assert_eq!(
            summary(&[json!({"state":"failed"})], false)["status"],
            "failed"
        );
        assert_eq!(
            summary(&[json!({"state":"success"})], false)["exit_code"],
            0
        );
    }
    #[test]
    fn strict_request_rejects_unknown_authority() {
        assert!(serde_json::from_value::<Request>(
            json!({"schema":"mixtape.batch-request.v1","production_write":true})
        )
        .is_err());
    }
    #[test]
    fn tool_template_lookup_reports_the_layout_requirement() {
        if std::env::var_os("MIXTAPE_TOOL_TEMPLATE").is_some() {
            return; // the env override belongs to the invoking shell, not this test
        }
        let root = std::env::temp_dir().join(format!(
            "q24-tool-template-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let err = tool_template_path(&root).unwrap_err();
        assert!(err.contains("tool_template_missing"), "{err}");
        assert!(err.contains("MIXTAPE_TOOL_TEMPLATE"), "{err}");
        assert!(err.contains(&root.display().to_string()), "{err}");
        fs::write(root.join("tool-template.json"), b"{}").unwrap();
        assert_eq!(
            tool_template_path(&root).unwrap(),
            root.join("tool-template.json")
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
