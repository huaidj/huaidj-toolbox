//! Account for every declared DB object. Blocked/missing/changed paths remain unknown.
use super::*;
use huaidj_audio_prepare::{validate_owned_output, ReadOnlyFile};
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ref {
    path: PathBuf,
    sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: String,
    owned_workdir: PathBuf,
    output: PathBuf,
    tools: Ref,
    cache: Option<Ref>,
    cancel_marker: Option<PathBuf>,
    #[serde(default = "default_workers")]
    workers: usize,
}
fn default_workers() -> usize {
    2
}
struct OwnedWorkers {
    children: Vec<std::process::Child>,
    marker: PathBuf,
}
impl Drop for OwnedWorkers {
    fn drop(&mut self) {
        if self
            .children
            .iter_mut()
            .any(|c| matches!(c.try_wait(), Ok(None)))
        {
            // Cancellation belongs only to children spawned and retained by this request.
            let _ = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&self.marker);
            for child in &mut self.children {
                let _ = child.wait();
            }
        }
    }
}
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
fn key(p: &str) -> String {
    p.replace('/', "\\").to_lowercase()
}
fn scan_parallel(q: &Request, paths: &BTreeMap<String, (String, String)>) -> Result<(i32, Value)> {
    require((1..=4).contains(&q.workers), "health_workers_1_to_4")?;
    let tools = ReadOnlyFile::open(&q.tools.path)?;
    require(
        tools.fact()["sha256"] == q.tools.sha256,
        "tools_document_sha",
    )?;
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let executable_pin = ReadOnlyFile::open(&executable)?;
    let _owned = huaidj_audio_prepare::declared_owned_dirs(&q.owned_workdir, &q.owned_workdir)?;
    std::fs::create_dir(&q.output).map_err(|e| e.to_string())?;
    let _out = huaidj_audio_prepare::declared_owned_dirs(&q.owned_workdir, &q.output)?;
    let count = q.workers.min(paths.len());
    let mut groups = vec![Vec::new(); count];
    for (n, (path, _)) in paths.values().enumerate() {
        groups[n % count].push(path.clone());
    }
    let marker = q
        .cancel_marker
        .clone()
        .unwrap_or_else(|| q.output.with_extension("workers.cancel"));
    validate_owned_output(&q.owned_workdir, &marker)?;
    require(
        !marker.starts_with(&q.output),
        "marker_inside_parallel_output",
    )?;
    let mut children = OwnedWorkers {
        children: vec![],
        marker: marker.clone(),
    };
    let mut launched = vec![];
    for (n, group) in groups.iter().enumerate() {
        let request = q.output.join(format!("part-{n}-request.json"));
        let output = q.output.join(format!("part-{n}"));
        let raw = json!({"schema":"mixtape.health-scan-request.v1","owned_workdir":q.owned_workdir,"sources":group,"roots":[],"cache":q.cache.as_ref().map(|r|json!({"path":r.path,"sha256":r.sha256})),"cancel_marker":marker});
        save(&request, &raw)?;
        let request_sha = ReadOnlyFile::open(&request)?.fact()["sha256"]
            .as_str()
            .ok_or("sha")?
            .to_owned();
        let stdout = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(q.output.join(format!("part-{n}.stdout.json")))
            .map_err(|e| e.to_string())?;
        let stderr = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(q.output.join(format!("part-{n}.stderr.log")))
            .map_err(|e| e.to_string())?;
        let mut command = std::process::Command::new(&executable);
        command
            .args(["health", "scan", "--request"])
            .arg(&request)
            .args(["--request-sha256", &request_sha, "--tools"])
            .arg(&q.tools.path)
            .args(["--tools-sha256", &q.tools.sha256, "--out"])
            .arg(&output)
            .arg("--json")
            .current_dir(&q.owned_workdir)
            .stdout(stdout)
            .stderr(stderr);
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let child = command.spawn().map_err(|e| e.to_string())?;
        launched.push(json!({"pid":child.id(),"executable":executable,"executable_sha256":executable_pin.fact()["sha256"],"output":output,"requested_paths":group.len()}));
        children.children.push(child);
        save(
            &q.output.join(format!("owned-child-{n}.json")),
            launched.last().ok_or("child_identity")?,
        )?;
    }
    save(
        &q.output.join("owned-children.json"),
        &json!({"schema":"mixtape.owned-health-workers.v1","parent_pid":std::process::id(),"children":launched,"no_global_process_control":true}),
    )?;
    let mut codes = vec![];
    for child in &mut children.children {
        codes.push(child.wait().map_err(|e| e.to_string())?.code().unwrap_or(3));
    }
    let mut items = vec![];
    let mut scanned = 0;
    let mut reused = 0;
    let mut errors = vec![];
    for (n, code) in codes.iter().enumerate() {
        let result = q.output.join(format!("part-{n}/health-result.json"));
        let stdout = q.output.join(format!("part-{n}.stdout.json"));
        let p = if result.is_file() { &result } else { &stdout };
        let pin = ReadOnlyFile::open(p)?;
        let v: Value =
            serde_json::from_slice(&pin.raw_limit(32 * 1024 * 1024)?).map_err(|e| e.to_string())?;
        pin.check()?;
        if let Some(rows) = v["items"].as_array() {
            items.extend(rows.iter().cloned());
        }
        scanned += v["fresh_scanner_batches"].as_u64().unwrap_or(0);
        reused += v["cache_reused"].as_u64().unwrap_or(0);
        if !matches!(*code, 0 | 4 | 5) {
            errors.push(json!({"part":n,"exit_code":code,"error":v["error"]}));
        }
    }
    items.sort_by_key(|v| v["fact"]["path"].as_str().unwrap_or("").to_owned());
    let code = if !errors.is_empty() {
        3
    } else if codes.contains(&5) {
        5
    } else if codes.contains(&4) {
        4
    } else {
        0
    };
    let value = json!({"schema":"mixtape.health-scan-result.v1","analysis_version":"spectrum.1","tools_sha256":q.tools.sha256,"status":match code{0=>"completed",5=>"cancelled",4=>"partial",_=>"failed"},"items":items,"requested_paths":paths.values().map(|(p,_)|p).collect::<Vec<_>>(),"workers":count,"fresh_scanner_batches":scanned,"cache_reused":reused,"owned_children":launched,"child_exit_codes":codes,"errors":errors,"source_write":false,"rb_write":false,"source_authenticity":"unknown","exit_code":code});
    tools.check()?;
    executable_pin.check()?;
    save(&q.output.join("health-result.json"), &value)?;
    Ok((code, value))
}
pub fn cli(args: &[String]) -> (i32, Value) {
    let run = (|| -> Result<(i32, Value)> {
        require(
            args.len() == 7 && args[6] == "--json",
            "usage: health declared INVENTORY SHA REQUEST SHA --json",
        )?;
        let inv = ReadOnlyFile::open(Path::new(&args[2]))?;
        require(inv.fact()["sha256"] == args[3], "inventory_sha")?;
        let i = read_inventory(&inv.raw_limit(32 * 1024 * 1024)?)?;
        let req = ReadOnlyFile::open(Path::new(&args[4]))?;
        require(req.fact()["sha256"] == args[5], "request_sha")?;
        let q: Request =
            serde_json::from_slice(&req.raw_limit(1024 * 1024)?).map_err(|e| e.to_string())?;
        require(
            q.schema == "mixtape.declared-health-request.v1",
            "declared_health_schema",
        )?;
        validate_owned_output(&q.owned_workdir, &q.output)?;
        let mut paths = BTreeMap::new();
        for o in &i.objects {
            if let Some(sha) = &o.input.expected_before.full_sha256 {
                let k = key(&o.input.canonical_file_path);
                if let Some((_, old)) = paths.get(&k) {
                    require(old == sha, "same_path_conflicting_inventory_pins")?;
                }
                paths.insert(k, (o.input.canonical_file_path.clone(), sha.clone()));
            }
        }
        require(!paths.is_empty(), "no_safely_pinned_declared_files")?;
        let request_path = q.output.with_extension("health-request.json");
        validate_owned_output(&q.owned_workdir, &request_path)?;
        let raw = json!({"schema":"mixtape.declared-health-plan.v1","inventory_sha256":args[3],"requested_unique_paths":paths.len(),"workers":q.workers,"cancel_marker":q.cancel_marker,"cache":q.cache.as_ref().map(|r|json!({"path":r.path,"sha256":r.sha256}))});
        save(&request_path, &raw)?;
        let (code, result) = scan_parallel(&q, &paths)?;
        let mut coverage = vec![];
        let items = result["items"].as_array();
        let mut indexed = BTreeMap::new();
        if let Some(items) = items {
            for item in items {
                if let Some(path) = item["fact"]["path"].as_str() {
                    indexed.insert(key(path), item);
                }
            }
        }
        for o in &i.objects {
            let path = &o.input.canonical_file_path;
            let expected = &o.input.expected_before.full_sha256;
            let item = indexed.get(&key(path)).copied();
            let bound = item
                .zip(expected.as_ref())
                .is_some_and(|(v, s)| v["fact"]["sha256"] == *s);
            let state = if expected.is_none() {
                "not_scanned_no_safe_file_pin"
            } else if item.is_none() {
                "not_completed"
            } else if !bound {
                "changed_since_inventory_quality_unbound"
            } else if item.is_some_and(|v| v["scan"]["status"] != "success") {
                "scan_failed"
            } else {
                "scanned_same_content"
            };
            coverage.push(json!({"object_ref":o.input.object_ref,"track_id":o.input.historical_track_id,"uuid":o.input.historical_uuid,"path":path,"state":state,"inventory_file_sha256":expected,"quality":if bound{item.map(|v|v["scan"].clone())}else{None},"spectrum_clues":if bound{item.map(|v|v["spectrum"].clone())}else{None},"manual_fields":o.input.library_protected,"source_authenticity":"unknown","quality_used_for_taste":false}));
        }
        inv.check()?;
        req.check()?;
        let completed = coverage
            .iter()
            .filter(|v| v["state"] == "scanned_same_content")
            .count();
        let value = json!({"schema":"mixtape.declared-health-result.v1","status":result["status"],"inventory_sha256":args[3],"scanner_result":q.output.join("health-result.json"),"total_declared_objects":i.objects.len(),"requested_unique_paths":paths.len(),"same_content_scanned_objects":completed,"unverified_objects":i.objects.len()-completed,"objects":coverage,"source_write":false,"rb_write":false,"overall_complete":false,"production_accepted":false});
        if q.output.is_dir() {
            save(&q.output.join("declared-health-result.json"), &value)?;
        }
        Ok((code, value))
    })();
    match run {
        Ok(v) => v,
        Err(e) => (
            2,
            json!({"status":"rejected","error":e,"source_write":false,"rb_write":false}),
        ),
    }
}
