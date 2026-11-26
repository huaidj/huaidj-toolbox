//! Explicit single-owned-source execution of a read-only inventory preparation plan.
//! Candidate permissions remain false; execution authority comes from a separately pinned request.
use super::*;
use huaidj_conversion_core::native::Options;
const SCHEMA: &str = "mixtape.prepare-apply-result.v1";
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    path: PathBuf,
    sha256: String,
    bytes: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Authority {
    read_owned_source: bool,
    write_new_owned_output: bool,
    rb_write: bool,
    library_write: bool,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Recovery {
    run: PathBuf,
    result_sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: String,
    object_ref: String,
    plan_sha256: String,
    owned_workdir: PathBuf,
    output: PathBuf,
    source: Source,
    conversion: Options,
    authorization: Authority,
    cancel_marker: Option<PathBuf>,
    recovery_of: Option<Recovery>,
}
fn sha_ok(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
fn bound_document(path: &Path, expected: &str) -> Result<(Lease, Vec<u8>)> {
    if !sha_ok(expected) {
        return Err("invalid_external_sha256".into());
    }
    let pin = Lease::open(path)?;
    let raw = bytes(path)?;
    if hash(&raw) != expected.to_ascii_lowercase() || pin.fact["sha256"] != hash(&raw) {
        return Err("external_document_sha_mismatch".into());
    }
    pin.check()?;
    Ok((pin, raw))
}
fn validate(plan: &Value, req: &Request, plan_sha: &str, cwd: &Path, out: &Path) -> Result<()> {
    if req.schema != "mixtape.prepare-owned-execution-request.v1"
        || !sha_ok(&req.plan_sha256)
        || req.plan_sha256.to_ascii_lowercase() != plan_sha.to_ascii_lowercase()
        || !sha_ok(&req.source.sha256)
        || req.source.bytes == 0
        || req.owned_workdir != cwd
        || req.output != out
        || !req.authorization.read_owned_source
        || !req.authorization.write_new_owned_output
        || req.authorization.rb_write
        || req.authorization.library_write
    {
        return Err("invalid_owned_execution_authority_or_binding".into());
    }
    req.conversion.validate().map_err(|e| e.to_string())?;
    validate_owned_output(cwd, out)?;
    if let Some(marker) = &req.cancel_marker {
        huaidj_conversion_outcome::validate_local_path(marker)?;
        if !marker.starts_with(cwd) || marker == cwd || marker.starts_with(out) {
            return Err("cancel_marker_outside_owned_workdir".into());
        }
        cancelled(Some(marker))?;
    }
    huaidj_conversion_outcome::validate_local_path(&req.source.path)?;
    if req.source.path.starts_with(out) {
        return Err("owned_source_path_scope".into());
    }
    if plan["schema"] != "mixtape.inventory-prepare-plan.v1"
        || plan["mode"] != "convert_and_scan"
        || plan["status"] != "metadata_only_unverified"
        || plan["owned_workdir"] != json!(cwd)
        || plan["planned_output"] != json!(out)
        || plan["can_write"] != false
        || plan["execution_authorized"] != false
        || plan["media_read"] != false
        || plan["source_cas"] != "not_run"
        || plan["conversion_jobs"] != json!([])
        || plan["jobs"] != json!([])
        || plan["items"].as_array().map(Vec::len) != Some(1)
    {
        return Err("readonly_single_prepare_plan_required".into());
    }
    let item = &plan["items"][0];
    let input = &item["original_object"]["input"];
    if item["object_ref"] != req.object_ref
        || input["object_ref"] != req.object_ref
        || input["canonical_file_path"] != json!(&req.source.path)
        || input["expected_before"]["full_sha256"]
            .as_str()
            .map(str::to_ascii_lowercase)
            != Some(req.source.sha256.to_ascii_lowercase())
        || input["expected_before"]["size"] != req.source.bytes
        || item["can_write"] != false
        || item["execution_authorized"] != false
        || item["candidate_verified"] != false
        || item["media_read"] != false
        || item["source_cas"] != "not_run"
    {
        return Err("prepare_object_source_binding_mismatch".into());
    }
    // When a candidate exists, the explicit request cannot silently change its preset.
    let candidate = &item["request_candidate"];
    let conversion = if candidate["schema"] == "mixtape.audio-prepare-request.v2" {
        &candidate["conversion"]
    } else {
        candidate
    };
    if !candidate.is_null()
        && (conversion["preset"]
            != serde_json::to_value(req.conversion.preset).map_err(|e| e.to_string())?
            || conversion["analyze_quality"] != req.conversion.analyze_quality)
    {
        return Err("candidate_conversion_mismatch".into());
    }
    Ok(())
}
fn source_cas(pin: &Lease, source: &Source) -> Result<()> {
    if pin.fact["sha256"] != source.sha256.to_ascii_lowercase() || pin.fact["bytes"] != source.bytes
    {
        return Err("source_cas_mismatch".into());
    }
    pin.check()
}
fn recovery(req: &Request, source: &Lease) -> Result<Value> {
    let Some(previous) = &req.recovery_of else {
        return Ok(Value::Null);
    };
    local_absolute(&previous.run)?;
    if previous.run == req.output || !sha_ok(&previous.result_sha256) {
        return Err("invalid_recovery_reference".into());
    }
    let (pin, raw) = bound_document(
        &previous.run.join("apply-result.json"),
        &previous.result_sha256,
    )?;
    let result: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    if result["schema"] != SCHEMA
        || result["status"] != "cancelled"
        || result["exit_code"] != 5
        || result["side_effects"]["new_owned_root"] != json!(&previous.run)
        || result["source_before"] != source.fact
        || result["source_after"] != source.fact
        || result["source_cas"] != "passed"
        || result["object_ref"] != req.object_ref
        || result["rb_write_authorized"] != false
        || result["library_write_authorized"] != false
    {
        return Err("recovery_requires_bound_cancelled_owned_run".into());
    }
    let native_root = previous.run.join("audio-run");
    if result["native_run"] != json!(&native_root) {
        return Err("recovery_native_scope".into());
    }
    let prior = verify_prepared_run(
        &native_root,
        result["native_result_sha256"]
            .as_str()
            .ok_or("recovery_native_sha")?,
    )?;
    if prior.result != result["native_result"] {
        return Err("recovery_native_binding".into());
    }
    pin.check()?;
    Ok(
        json!({"previous_run":previous.run,"previous_result_sha256":previous.result_sha256,"verification":"cancelled_native_replay","strategy":"new_run_preserve_previous"}),
    )
}
fn copy_intake(source: &Lease, dest: &Path) -> Result<()> {
    let mut read = source.file.try_clone().map_err(|e| e.to_string())?;
    read.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut dest_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(1)
        .open(dest)
        .map_err(|e| e.to_string())?;
    std::io::copy(&mut read, &mut dest_file).map_err(|e| e.to_string())?;
    dest_file.sync_all().map_err(|e| e.to_string())?;
    drop(dest_file);
    let intake = Lease::open(dest)?;
    if intake.fact["sha256"] != source.fact["sha256"]
        || intake.fact["bytes"] != source.fact["bytes"]
    {
        return Err("intake_cas_mismatch".into());
    }
    source.check()
}
fn flags<'a>(args: &'a [String], allowed: &[&str]) -> Result<BTreeMap<&'a str, &'a str>> {
    let mut result = BTreeMap::new();
    let mut json = false;
    let mut at = 2;
    while at < args.len() {
        if args[at] == "--json" {
            if json {
                return Err("duplicate_json".into());
            }
            json = true;
            at += 1;
            continue;
        }
        if !allowed.contains(&args[at].as_str())
            || at + 1 >= args.len()
            || result
                .insert(args[at].as_str(), args[at + 1].as_str())
                .is_some()
        {
            return Err("invalid_or_duplicate_option".into());
        }
        at += 2;
    }
    if !json || result.len() != allowed.len() {
        return Err("missing_option_or_json".into());
    }
    Ok(result)
}
fn response(code: i32, status: &str, extra: Value) -> (i32, Value) {
    let mut v = extra;
    v["schema"] = json!(SCHEMA);
    v["version"] = json!("0.5.5-prepare-apply.3");
    v["status"] = json!(status);
    v["exit_code"] = json!(code);
    v["rb_write_authorized"] = json!(false);
    v["library_write_authorized"] = json!(false);
    v["production_accepted"] = json!(false);
    (code, v)
}
pub(super) fn apply(args: &[String]) -> (i32, Value) {
    let mut created: Option<PathBuf> = None;
    let run = (|| -> Result<(i32, Value)> {
        let f = flags(
            args,
            &[
                "--plan",
                "--plan-sha256",
                "--request",
                "--request-sha256",
                "--tools",
                "--tools-sha256",
                "--out",
            ],
        )?;
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let out = Path::new(f["--out"]);
        validate_owned_output(&cwd, out)?;
        let (plan_pin, plan_raw) = bound_document(Path::new(f["--plan"]), f["--plan-sha256"])?;
        let (req_pin, req_raw) = bound_document(Path::new(f["--request"]), f["--request-sha256"])?;
        let (tool_pin, tool_raw) = bound_document(Path::new(f["--tools"]), f["--tools-sha256"])?;
        let req: Request = serde_json::from_slice(&req_raw).map_err(|e| e.to_string())?;
        let plan: Value = serde_json::from_slice(&plan_raw).map_err(|e| e.to_string())?;
        validate(&plan, &req, f["--plan-sha256"], &cwd, out)?;
        let tools: Value = serde_json::from_slice(&tool_raw).map_err(|e| e.to_string())?;
        if tools["schema"] != "mixtape.audio-prepare-tools.v2" {
            return Err("native_tools_schema_required".into());
        }
        if out.exists() {
            return Ok(response(
                4,
                "conflict",
                json!({"error":"output_exists","side_effects":{"observation":"no_run_started","preexisting_directory":"untouched"}}),
            ));
        }
        // All document SHA and source/object bindings have been checked before media is opened.
        let source = Lease::open(&req.source.path)?;
        source_cas(&source, &req.source)?;
        let recovery_binding = recovery(&req, &source)?;
        let _parent = pin_dirs(out.parent().ok_or("out_parent")?)?;
        fs::create_dir(out).map_err(|e| e.to_string())?;
        created = Some(out.to_path_buf());
        let _out_dirs = pin_dirs(out)?;
        fs::create_dir(out.join("intake")).map_err(|e| e.to_string())?;
        let intake = out
            .join("intake")
            .join(req.source.path.file_name().ok_or("source_file_name")?);
        copy_intake(&source, &intake)?;
        write(&out.join("prepare-plan.json"), &plan_raw)?;
        write(&out.join("execution-request.json"), &req_raw)?;
        write(&out.join("execution-tools.json"), &tool_raw)?;
        let native = json!({"schema":"mixtape.audio-prepare-request.v2","sources":[intake],"conversion":req.conversion});
        save(&out.join("native-request.json"), &native)?;
        let native_root = out.join("audio-run");
        let mut native_args = vec![
            "audio".into(),
            "prepare".into(),
            "--request".into(),
            out.join("native-request.json").display().to_string(),
            "--tools".into(),
            out.join("execution-tools.json").display().to_string(),
            "--out".into(),
            native_root.display().to_string(),
            "--json".into(),
        ];
        if let Some(marker) = &req.cancel_marker {
            native_args.extend(["--cancel-marker".into(), marker.display().to_string()]);
        }
        let (code, native_result) = native_prepare::cli(&native_args);
        source.check()?;
        for pin in [&plan_pin, &req_pin, &tool_pin] {
            pin.check()?;
        }
        let native_sha = if native_root.join("prepare-result.json").is_file() {
            Some(hash(&bytes(&native_root.join("prepare-result.json"))?))
        } else {
            None
        };
        let status = native_result["status"].as_str().unwrap_or("failed");
        let answer = response(
            code,
            status,
            json!({"plan_sha256":hash(&plan_raw),"request_sha256":hash(&req_raw),"tools_sha256":hash(&tool_raw),"object_ref":req.object_ref,"source_before":source.fact,"source_after":source.fact,"source_cas":"passed","intake":intake,"native_run":native_root,"native_result_sha256":native_sha,"native_result":native_result,"plan_permissions_preserved":{"can_write":plan["can_write"],"execution_authorized":plan["execution_authorized"]},"side_effects":{"observation":"run_created","source_write":false,"new_owned_root":out}}),
        );
        let mut answer = answer;
        answer.1["recovery"] = recovery_binding;
        save(&out.join("apply-result.json"), &answer.1)?;
        Ok(answer)
    })();
    match run {
        Ok(answer) => answer,
        Err(error) => {
            let answer = response(
                if created.is_some() { 3 } else { 2 },
                "rejected",
                json!({"error":error,"side_effects":{"observation":if created.is_some(){"owned_root_retained"}else{"no_run_started"},"source_write":false,"owned_root":created}}),
            );
            if let Some(root) = created {
                let _ = save(&root.join("apply-result.json"), &answer.1);
            }
            answer
        }
    }
}
pub(super) fn status(args: &[String]) -> (i32, Value) {
    let run = (|| -> Result<Value> {
        let f = flags(args, &["--run", "--result-sha256"])?;
        let root = Path::new(f["--run"]);
        // This is a read-only replay. Derive its directory only from the externally
        // SHA-bound result and the result's SHA-bound saved execution request.
        // A caller can run status from the unpacked runtime without guessing cwd.
        let result_anchor=ReadOnlyFile::open(&root.join("apply-result.json"))?;
        if result_anchor.fact()["sha256"] != f["--result-sha256"].to_lowercase() {return Err("status_external_sha_mismatch".into());}
        let anchored=result_anchor.json()?;
        let req_anchor=ReadOnlyFile::open(&root.join("execution-request.json"))?;
        if req_anchor.fact()["sha256"]!=anchored["request_sha256"] {return Err("status_request_sha_mismatch".into());}
        let anchored_req:Request=serde_json::from_slice(&req_anchor.raw()?).map_err(|e|e.to_string())?;
        validate_owned_output(&anchored_req.owned_workdir,root)?;
        let _anchored_dirs=pin_dirs(&anchored_req.owned_workdir)?;
        std::env::set_current_dir(&anchored_req.owned_workdir).map_err(|e|e.to_string())?;
        let _dirs = own_dirs(root)?;
        let (result_pin, raw) =
            bound_document(&root.join("apply-result.json"), f["--result-sha256"])?;
        let result: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        if result["schema"] != SCHEMA
            || result["side_effects"]["new_owned_root"] != json!(root)
            || result["source_cas"] != "passed"
            || result["rb_write_authorized"] != false
            || result["library_write_authorized"] != false
            || result["plan_permissions_preserved"]
                != json!({"can_write":false,"execution_authorized":false})
        {
            return Err("apply_status_contract".into());
        }
        let (plan_pin, plan_raw) = bound_document(
            &root.join("prepare-plan.json"),
            result["plan_sha256"].as_str().ok_or("plan_sha")?,
        )?;
        let (req_pin, req_raw) = bound_document(
            &root.join("execution-request.json"),
            result["request_sha256"].as_str().ok_or("request_sha")?,
        )?;
        let (tool_pin, tool_raw) = bound_document(
            &root.join("execution-tools.json"),
            result["tools_sha256"].as_str().ok_or("tools_sha")?,
        )?;
        let req: Request = serde_json::from_slice(&req_raw).map_err(|e| e.to_string())?;
        let plan: Value = serde_json::from_slice(&plan_raw).map_err(|e| e.to_string())?;
        validate(
            &plan,
            &req,
            result["plan_sha256"].as_str().ok_or("plan_sha")?,
            &std::env::current_dir().map_err(|e| e.to_string())?,
            root,
        )?;
        let source = Lease::open(&req.source.path)?;
        source_cas(&source, &req.source)?;
        if result["recovery"] != recovery(&req, &source)? {
            return Err("recovery_status_binding".into());
        }
        if source.fact != result["source_before"] || source.fact != result["source_after"] {
            return Err("source_status_drift".into());
        }
        let native_root = root.join("audio-run");
        if result["native_run"] != json!(&native_root) {
            return Err("native_run_scope".into());
        }
        let native = verify_prepared_run(
            &native_root,
            result["native_result_sha256"]
                .as_str()
                .ok_or("native_result_missing")?,
        )?;
        if native.result != result["native_result"]
            || result["exit_code"] != native.result["exit_code"]
            || result["status"] != native.result["status"]
        {
            return Err("native_status_disagreement".into());
        }
        let native_req: Value = load(&native_root.join("prepare-request.json"))?;
        let intake = root
            .join("intake")
            .join(req.source.path.file_name().ok_or("file_name")?);
        if result["intake"] != json!(&intake)
            || native_req["sources"] != json!([intake])
            || native_req["conversion"]
                != serde_json::to_value(&req.conversion).map_err(|e| e.to_string())?
        {
            return Err("native_request_binding".into());
        }
        let intake_pin = Lease::open(&intake)?;
        source_cas(&intake_pin, &req.source)?;
        if bytes(&native_root.join("prepare-tools.json"))? != tool_raw {
            return Err("native_tools_binding".into());
        }
        for pin in [
            &result_pin,
            &plan_pin,
            &req_pin,
            &tool_pin,
            &source,
            &intake_pin,
        ] {
            pin.check()?;
        }
        result_anchor.check()?; req_anchor.check()?;
        Ok(
            json!({"verified":true,"execution_status":result["status"],"execution_exit_code":result["exit_code"],"ready":native.ready,"run":root,"result_sha256":hash(&raw),"side_effects":{"observation":"readonly_replay","source_write":false}}),
        )
    })();
    match run {
        Ok(v) => response(0, "verified", v),
        Err(e) => response(
            2,
            "rejected",
            json!({"error":e,"side_effects":{"observation":"readonly_replay"}}),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Value, Request) {
        let request = json!({"schema":"mixtape.prepare-owned-execution-request.v1","object_ref":"owned-one","plan_sha256":"a".repeat(64),"owned_workdir":r"C:\owned","output":r"C:\owned\run","source":{"path":r"C:\frozen\one.wav","sha256":"b".repeat(64),"bytes":42},"conversion":{"backend":"native_shared","preset":"Original","sample_rate":null,"cover_policy":"preserve","analyze_quality":false,"device":null},"authorization":{"read_owned_source":true,"write_new_owned_output":true,"rb_write":false,"library_write":false}});
        let plan = json!({"schema":"mixtape.inventory-prepare-plan.v1","mode":"convert_and_scan","status":"metadata_only_unverified","owned_workdir":r"C:\owned","planned_output":r"C:\owned\run","can_write":false,"execution_authorized":false,"media_read":false,"items":[{"object_ref":"owned-one","can_write":false,"execution_authorized":false,"candidate_verified":false,"request_candidate":null,"original_object":{"input":{"object_ref":"owned-one","canonical_file_path":r"C:\frozen\one.wav","expected_before":{"full_sha256":"b".repeat(64),"size":42}}}}]});
        let mut plan = plan;
        plan["source_cas"] = json!("not_run");
        plan["conversion_jobs"] = json!([]);
        plan["jobs"] = json!([]);
        plan["items"][0]["source_cas"] = json!("not_run");
        plan["items"][0]["media_read"] = json!(false);
        (plan, serde_json::from_value(request).unwrap())
    }
    fn check(p: &Value, r: &Request) -> Result<()> {
        validate(
            p,
            r,
            &"a".repeat(64),
            Path::new(r"C:\owned"),
            Path::new(r"C:\owned\run"),
        )
    }
    #[test]
    fn explicit_request_keeps_readonly_plan_false() {
        let (p, r) = fixture();
        assert!(check(&p, &r).is_ok());
        assert_eq!(p["can_write"], false);
    }
    #[test]
    fn local_drive_sources_and_shared_presets_keep_cas_and_output_scope() {
        let (mut p, mut r) = fixture();
        r.source.path = PathBuf::from(r"F:\music\one.wav");
        p["items"][0]["original_object"]["input"]["canonical_file_path"] = json!(&r.source.path);
        for preset in ["Original", "Wav16", "Wav24", "Flac", "Mp3", "M4a", "Aac", "Aiff16", "Ogg", "Opus", "Wma", "Wavpack", "Caf"] {
            r.conversion.preset = serde_json::from_value(json!(preset)).unwrap();
            assert!(check(&p, &r).is_ok(), "{preset}");
        }
        for path in [
            r"\\server\share\one.wav",
            r"F:\music\one.wav:ads",
            r"F:\music\..\one.wav",
            r"C:\owned\run\one.wav",
        ] {
            r.source.path = PathBuf::from(path);
            p["items"][0]["original_object"]["input"]["canonical_file_path"] = json!(path);
            assert!(check(&p, &r).is_err(), "{path}");
        }
    }
    #[test]
    fn wrong_external_plan_sha_rejects() {
        let (p, r) = fixture();
        assert!(validate(
            &p,
            &r,
            &"c".repeat(64),
            Path::new(r"C:\owned"),
            Path::new(r"C:\owned\run")
        )
        .is_err());
    }
    #[test]
    fn source_anchor_path_sha_size_and_object_must_match() {
        let (p, r) = fixture();
        for key in ["canonical_file_path", "object_ref"] {
            let mut x = p.clone();
            x["items"][0]["original_object"]["input"][key] = json!("wrong");
            assert!(check(&x, &r).is_err());
        }
        for key in ["full_sha256", "size"] {
            let mut x = p.clone();
            x["items"][0]["original_object"]["input"]["expected_before"][key] = json!("wrong");
            assert!(check(&x, &r).is_err());
        }
    }
    #[test]
    fn authority_cannot_be_promoted_or_omitted() {
        let (mut p, mut r) = fixture();
        r.authorization.rb_write = true;
        assert!(check(&p, &r).is_err());
        r.authorization.rb_write = false;
        r.authorization.write_new_owned_output = false;
        assert!(check(&p, &r).is_err());
        r.authorization.write_new_owned_output = true;
        p["execution_authorized"] = json!(true);
        assert!(check(&p, &r).is_err());
    }
    #[test]
    fn candidate_preset_drift_rejects() {
        let (mut p, r) = fixture();
        p["items"][0]["request_candidate"] = json!({"preset":"Wav16","analyze_quality":false});
        assert!(check(&p, &r).is_err());
    }
    #[test]
    fn exact_cli_flags_and_sha_shapes_required() {
        assert!(flags(
            &["audio".into(), "apply-plan".into(), "--json".into()],
            &["--plan"]
        )
        .is_err());
        assert!(!sha_ok("x"));
        assert!(!sha_ok(&"z".repeat(64)));
    }
    #[test]
    fn document_and_source_cas_reject_observed_drift_without_output() {
        let root = std::env::temp_dir().join(format!(
            "apply-cas-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let source = root.join("tiny.bin");
        write(&source, b"observed bytes").unwrap();
        assert!(bound_document(&source, &"0".repeat(64))
            .err()
            .unwrap()
            .contains("external_document_sha_mismatch"));
        let pin = Lease::open(&source).unwrap();
        let mut expected = Source {
            path: source.clone(),
            sha256: hash(b"observed bytes"),
            bytes: 14,
        };
        assert!(source_cas(&pin, &expected).is_ok());
        expected.sha256 = hash(b"different bytes");
        assert_eq!(
            source_cas(&pin, &expected).unwrap_err(),
            "source_cas_mismatch"
        );
        assert!(!root.join("output").exists());
        drop(pin);
        // Keep tiny bounded fixture as evidence in task-owned TEMP; no recursive cleanup.
    }
}
