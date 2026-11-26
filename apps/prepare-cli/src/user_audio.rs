//! Thin CLI ergonomics backed entirely by the shared Rust business modules.
use huaidj_audio_prepare::{own_dirs, validate_owned_output, ReadOnlyFile};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, String>;
fn save(p: &Path, v: &Value) -> Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .map_err(|e| e.to_string())?;
    f.write_all(&serde_json::to_vec(v).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())
}
fn read(p: &Path) -> Result<Value> {
    ReadOnlyFile::open(p)?.json()
}
fn hash(p: &Path) -> Result<String> {
    Ok(ReadOnlyFile::open(p)?.fact()["sha256"]
        .as_str()
        .ok_or("sha")?
        .into())
}
fn workspace(p: &Path) -> Result<()> {
    huaidj_conversion_outcome::validate_local_path(p)?;
    huaidj_identity_cover::source_index::no_links(p)?;
    fs::create_dir_all(p).map_err(|e| e.to_string())?;
    std::env::set_current_dir(p).map_err(|e| e.to_string())?;
    let _dirs = own_dirs(p)?;
    Ok(())
}
fn session(work: &Path) -> Result<PathBuf> {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let p = work.join(format!("inputs-{t}-{}", std::process::id()));
    fs::create_dir(&p).map_err(|e| e.to_string())?;
    Ok(p)
}
fn flags(args: &[String]) -> Result<BTreeMap<&str, &str>> {
    let mut f = BTreeMap::new();
    let mut i = 2;
    while i < args.len() {
        let k = args[i].as_str();
        if matches!(k, "--apply" | "--json") {
            if f.insert(k, "").is_some() {
                return Err("duplicate option".into());
            }
            i += 1;
            continue;
        }
        if !matches!(
            k,
            "--source"
                | "--workdir"
                | "--preset"
                | "--tools"
                | "--preview-dir"
                | "--cancel-marker"
                | "--run"
                | "--result-sha256"
                | "--tags"
                | "--artwork"
                | "--reviewed-identity"
                | "--recover-run"
                | "--recover-sha256"
        ) || i + 1 == args.len()
            || f.insert(k, args[i + 1].as_str()).is_some()
        {
            return Err("invalid user audio option".into());
        }
        i += 2;
    }
    if !f.contains_key("--json") {
        return Err("json required".into());
    }
    Ok(f)
}
fn call_apply(dir: &Path) -> Result<(i32, Value)> {
    let q = read(&dir.join("execution-request.json"))?;
    let work = Path::new(q["owned_workdir"].as_str().ok_or("preview workdir")?);
    workspace(work)?;
    validate_owned_output(work, dir)?;
    let plan = dir.join("preview-plan.json");
    let req = dir.join("execution-request.json");
    let tools = dir.join("tools.json");
    let result = huaidj_audio_prepare::cli(&[
        "audio".into(),
        "apply-plan".into(),
        "--plan".into(),
        plan.display().to_string(),
        "--plan-sha256".into(),
        hash(&plan)?,
        "--request".into(),
        req.display().to_string(),
        "--request-sha256".into(),
        hash(&req)?,
        "--tools".into(),
        tools.display().to_string(),
        "--tools-sha256".into(),
        hash(&tools)?,
        "--out".into(),
        q["output"].as_str().ok_or("preview output")?.into(),
        "--json".into(),
    ]);
    let saved = dir.join("execution.json");
    if !saved.exists() {
        save(&saved, &result.1)?;
    }
    Ok(result)
}
fn file(f: &BTreeMap<&str, &str>) -> Result<(i32, Value)> {
    if let Some(p) = f.get("--preview-dir") {
        let dir = Path::new(p);
        let q = read(&dir.join("execution-request.json"))?;
        if f.contains_key("--apply") {
            return call_apply(dir);
        }
        return Ok((
            0,
            json!({"status":"preview","preview_directory":dir,"plan":read(&dir.join("preview-plan.json"))?,"owned_workdir":q["owned_workdir"],"source_write":false,"rb_write":false}),
        ));
    }
    let source = Path::new(*f.get("--source").ok_or("source required")?);
    let work = Path::new(*f.get("--workdir").ok_or("workdir required")?);
    let tp = Path::new(*f.get("--tools").ok_or("tools required")?);
    let preset = f.get("--preset").copied().unwrap_or("Original");
    let options:huaidj_conversion_core::native::Options=serde_json::from_value(json!({"backend":"native_shared","preset":preset,"sample_rate":null,"cover_policy":"preserve","analyze_quality":false,"device":null})).map_err(|e|e.to_string())?;
    options.validate().map_err(|e| e.to_string())?;
    let input = ReadOnlyFile::open(source)?;
    let facts = input.fact();
    let tool_pin = ReadOnlyFile::open(tp)?;
    let tool_json = tool_pin.json()?;
    workspace(work)?;
    let dir = session(work)?;
    save(&dir.join("tools.json"), &tool_json)?;
    let iq = huaidj_library_inventory::local::Request {
        schema: "mixtape.local-inventory-request.v1".into(),
        sources: vec![source.into()],
        roots: vec![],
        max_files: 1,
        cancel_marker: None,
    };
    let (code, inv_result) = huaidj_library_inventory::local::run(
        &iq,
        &dir.join("tools.json"),
        &hash(&dir.join("tools.json"))?,
        &dir.join("inventory-run"),
    )?;
    if code != 0 {
        return Ok((code, inv_result));
    }
    let inv_path = dir.join("inventory-run/inventory.json");
    let inv_pin = ReadOnlyFile::open(&inv_path)?;
    let inv_raw = inv_pin.raw()?;
    let i = huaidj_library_inventory::read_inventory(&inv_raw)?;
    let object = &i.objects[0].input;
    let out = dir.join("prepared-run");
    let o = json!({"schema":"mixtape.inventory-prepare-plan-options.v1","object_refs":[object.object_ref],"mode":"convert_and_scan","preset":preset,"analyze_quality":false,"owned_workdir":work,"planned_output":out});
    save(&dir.join("options.json"), &o)?;
    let raw = serde_json::to_vec(&o).map_err(|e| e.to_string())?;
    let plan = huaidj_library_inventory::prepare_plan::plan(
        &inv_raw,
        &huaidj_library_inventory::hash(&inv_raw),
        &raw,
        &huaidj_library_inventory::hash(&raw),
    )?;
    save(&dir.join("preview-plan.json"), &plan)?;
    let recovery = if let Some(p) = f.get("--recover-run") {
        let p = Path::new(p);
        Some(
            json!({"run":p,"result_sha256":f.get("--recover-sha256").map(|s|s.to_string()).unwrap_or(hash(&p.join("apply-result.json"))?)}),
        )
    } else {
        None
    };
    let q = json!({"schema":"mixtape.prepare-owned-execution-request.v1","object_ref":object.object_ref,"plan_sha256":hash(&dir.join("preview-plan.json"))?,"owned_workdir":work,"output":out,"source":{"path":source,"sha256":facts["sha256"],"bytes":facts["bytes"]},"conversion":options,"authorization":{"read_owned_source":true,"write_new_owned_output":true,"rb_write":false,"library_write":false},"cancel_marker":f.get("--cancel-marker"),"recovery_of":recovery});
    save(&dir.join("execution-request.json"), &q)?;
    input.check()?;
    tool_pin.check()?;
    inv_pin.check()?;
    if f.contains_key("--apply") {
        let (c, mut v) = call_apply(&dir)?;
        v["preview_directory"] = json!(&dir);
        Ok((c, v))
    } else {
        Ok((
            0,
            json!({"status":"preview","preview_directory":dir,"inventory":inv_path,"plan":plan,"execution_authorized":false,"rb_write":false,"source_write":false}),
        ))
    }
}
fn edit(f: &BTreeMap<&str, &str>) -> Result<(i32, Value)> {
    if let Some(p) = f.get("--preview-dir") {
        let dir = Path::new(p);
        let plan = dir.join("edit-plan.json");
        let q = read(&plan)?;
        workspace(Path::new(
            q["request"]["owned_workdir"]
                .as_str()
                .ok_or("edit workdir")?,
        ))?;
        if !f.contains_key("--apply") {
            return Ok((0, q));
        }
        let tools = dir.join("tools.json");
        return Ok(huaidj_audio_prepare::cli(&[
            "audio".into(),
            "edit".into(),
            plan.display().to_string(),
            hash(&plan)?,
            tools.display().to_string(),
            hash(&tools)?,
            "--json".into(),
        ]));
    }
    let source = Path::new(*f.get("--source").ok_or("source required")?);
    let pin = ReadOnlyFile::open(source)?;
    let fact = pin.fact();
    let tags = if let Some(p) = f.get("--tags") {
        read(Path::new(p))?
    } else {
        json!({})
    };
    let art = if let Some(p) = f.get("--artwork") {
        let p = Path::new(p);
        Some(
            json!({"path":p,"sha256":hash(p)?,"reviewed_identity":f.get("--reviewed-identity").ok_or("reviewed-identity required for artwork")?}),
        )
    } else {
        None
    };
    let work = Path::new(*f.get("--workdir").ok_or("workdir required")?);
    let tp = Path::new(*f.get("--tools").ok_or("tools required")?);
    let t = read(tp)?;
    workspace(work)?;
    let dir = session(work)?;
    save(&dir.join("tools.json"), &t)?;
    let q = json!({"schema":"mixtape.audio-edit-request.v1","source":{"path":source,"sha256":fact["sha256"],"bytes":fact["bytes"]},"tags":tags,"artwork":art,"owned_workdir":work,"output":dir.join("edited-run"),"cancel_marker":f.get("--cancel-marker")});
    let request = dir.join("edit-request.json");
    save(&request, &q)?;
    let (c, plan) = huaidj_audio_prepare::cli(&[
        "audio".into(),
        "edit-plan".into(),
        request.display().to_string(),
        hash(&request)?,
        "--json".into(),
    ]);
    if c != 0 {
        return Ok((c, plan));
    }
    save(&dir.join("edit-plan.json"), &plan)?;
    pin.check()?;
    if f.contains_key("--apply") {
        let mut next = f.clone();
        let dp = dir.to_string_lossy().into_owned();
        next.insert("--preview-dir", &dp);
        edit(&next)
    } else {
        Ok((
            0,
            json!({"status":"preview","preview_directory":dir,"plan":plan,"source_write":false,"rb_write":false}),
        ))
    }
}
pub fn cli(args: &[String]) -> (i32, Value) {
    let result = (|| -> Result<(i32, Value)> {
        let f = flags(args)?;
        match args[1].as_str() {
            "file" => file(&f),
            "file-edit" => edit(&f),
            "file-status" => {
                let root = Path::new(*f.get("--run").ok_or("run required")?);
                let sha = f
                    .get("--result-sha256")
                    .map(|s| s.to_string())
                    .unwrap_or(hash(&root.join("apply-result.json"))?);
                Ok(huaidj_audio_prepare::cli(&[
                    "audio".into(),
                    "status".into(),
                    "--run".into(),
                    root.display().to_string(),
                    "--result-sha256".into(),
                    sha,
                    "--json".into(),
                ]))
            }
            _ => Err("audio command".into()),
        }
    })();
    result.unwrap_or_else(|e| {
        (
            2,
            json!({"status":"rejected","error":e,"source_write":false,"rb_write":false}),
        )
    })
}
