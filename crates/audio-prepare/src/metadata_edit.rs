//! Preview and new-owned-output execution of explicit local tag/artwork edits.
use super::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    path: PathBuf,
    sha256: String,
    bytes: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Artwork {
    path: PathBuf,
    sha256: String,
    reviewed_identity: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: String,
    source: Source,
    tags: BTreeMap<String, String>,
    artwork: Option<Artwork>,
    owned_workdir: PathBuf,
    output: PathBuf,
    cancel_marker: Option<PathBuf>,
}
fn parse(raw: &[u8]) -> Result<Request> {
    let q: Request = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    if q.schema != "mixtape.audio-edit-request.v1"
        || (q.tags.is_empty() && q.artwork.is_none())
        || q.tags.len() > 9
        || q.tags.iter().any(|(k, v)| {
            !matches!(
                k.as_str(),
                "title"
                    | "artist"
                    | "album"
                    | "album_artist"
                    | "genre"
                    | "track"
                    | "date"
                    | "comment"
                    | "version"
            ) || v.is_empty()
                || v.len() > 4096
                || v.contains('\0')
        })
    {
        return Err("invalid_audio_edit_request".into());
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    if q.owned_workdir != cwd {
        return Err("edit_workdir_binding".into());
    }
    validate_owned_output(&cwd, &q.output)?;
    huaidj_conversion_outcome::validate_local_path(&q.source.path)?;
    if q.source.path.starts_with(&q.output) || q.source.bytes == 0 {
        return Err("edit_source_scope".into());
    }
    if let Some(a) = &q.artwork {
        if !huaidj_identity_cover::review::identity_valid(&a.reviewed_identity)
            || a.path.starts_with(&q.output)
        {
            return Err("artwork_identity_review_required".into());
        }
    }
    if let Some(m) = &q.cancel_marker {
        if !m.starts_with(&cwd) || m.starts_with(&q.output) {
            return Err("cancel_scope".into());
        }
        cancelled(Some(m))?;
    }
    Ok(q)
}
#[cfg(test)]
mod tag_tests {
    use super::*;
    #[test]
    fn version_in_reviewed_edit_plan_is_preserved() {
        let cwd=std::env::current_dir().unwrap();
        let v=json!({"schema":"mixtape.audio-edit-request.v1","source":{"path":"C:/synthetic.wav","sha256":"0".repeat(64),"bytes":1},"tags":{"version":"混音 é\nExtended"},"artwork":null,"owned_workdir":cwd,"output":cwd.join("tag-test-owned-output"),"cancel_marker":null});
        let q=parse(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert_eq!(q.tags["version"],"混音 é\nExtended");
    }
}
fn bound(p: &Path, sha: &str) -> Result<(Lease, Vec<u8>)> {
    let pin = Lease::open(p)?;
    let raw = bytes(p)?;
    if pin.fact["sha256"] != sha.to_lowercase() {
        return Err("external_sha_mismatch".into());
    }
    Ok((pin, raw))
}
pub(super) fn cli(args: &[String]) -> (i32, Value) {
    let mut created = None;
    let run = (|| -> Result<(i32, Value)> {
        if args.get(1).map(String::as_str) == Some("edit-plan") {
            if args.len() != 5 || args[4] != "--json" {
                return Err("usage: audio edit-plan REQUEST SHA --json".into());
            }
            let (pin, raw) = bound(Path::new(&args[2]), &args[3])?;
            let q = parse(&raw)?;
            pin.check()?;
            return Ok((
                0,
                json!({"schema":"mixtape.audio-edit-plan.v1","request":serde_json::from_slice::<Value>(&raw).map_err(|e|e.to_string())?,"request_sha256":hash(&raw),"changes":{"tags":q.tags,"artwork":q.artwork.as_ref().map(|a|json!({"path":a.path,"sha256":a.sha256,"reviewed_identity":a.reviewed_identity}))},"source_write":false,"rb_write":false,"mode":"new_output_only","media_read":"not_run"}),
            ));
        }
        if args.len() != 7 || args[6] != "--json" {
            return Err("usage: audio edit PLAN SHA TOOLS SHA --json".into());
        }
        let (plan_pin, raw) = bound(Path::new(&args[2]), &args[3])?;
        let plan: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        if plan["schema"] != "mixtape.audio-edit-plan.v1"
            || plan["source_write"] != false
            || plan["rb_write"] != false
        {
            return Err("edit_plan_contract".into());
        }
        let req_raw = serde_json::to_vec(&plan["request"]).map_err(|e| e.to_string())?;
        let q = parse(&req_raw)?;
        let changes = json!({"tags":q.tags,"artwork":q.artwork.as_ref().map(|a|json!({"path":a.path,"sha256":a.sha256,"reviewed_identity":a.reviewed_identity}))});
        if plan["changes"] != changes
            || plan["mode"] != "new_output_only"
            || plan["media_read"] != "not_run"
        {
            return Err("preview_request_disagreement".into());
        }
        if q.output.exists() {
            return Ok((
                4,
                json!({"status":"conflict","error":"output_exists","source_write":false}),
            ));
        }
        let (tool_pin, tools_raw) = bound(Path::new(&args[4]), &args[5])?;
        let tools: native_prepare::NativeTools =
            serde_json::from_slice(&tools_raw).map_err(|e| e.to_string())?;
        if tools.schema != "mixtape.audio-prepare-tools.v2"
            || tools.conversion_ffmpeg.sha256
                != "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3"
        {
            return Err("untrusted_edit_tools".into());
        }
        let ffmpeg = tool(&tools.conversion_ffmpeg)?;
        let source = Lease::open(&q.source.path)?;
        if source.fact["sha256"] != q.source.sha256.to_lowercase()
            || source.fact["bytes"] != q.source.bytes
        {
            return Err("edit_source_cas_mismatch".into());
        }
        let picture = if let Some(a) = &q.artwork {
            let p = Lease::open(&a.path)?;
            if p.fact["sha256"] != a.sha256.to_lowercase() {
                return Err("artwork_sha_mismatch".into());
            }
            Some(p)
        } else {
            None
        };
        let picture_raw = picture
            .as_ref()
            .map(|p| {
                let mut f = p.file.try_clone().map_err(|e| e.to_string())?;
                f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
                let mut b = Vec::new();
                f.take(20 * 1024 * 1024 + 1)
                    .read_to_end(&mut b)
                    .map_err(|e| e.to_string())?;
                Ok::<_, String>(b)
            })
            .transpose()?;
        let _parent = pin_dirs(q.output.parent().ok_or("edit_parent")?)?;
        fs::create_dir(&q.output).map_err(|e| e.to_string())?;
        created = Some(q.output.clone());
        if cancelled(q.cancel_marker.as_deref())? {
            let v = json!({"schema":"mixtape.audio-edit-result.v1","status":"cancelled","exit_code":5,"source_write":false,"rb_write":false});
            save(&q.output.join("edit-result.json"), &v)?;
            return Ok((5, v));
        }
        let edited = match huaidj_conversion_core::native::edit_file(
            &q.source.path,
            &q.output.join("metadata-edit"),
            &tools.conversion_ffmpeg.path,
            &q.tags,
            picture_raw.as_deref(),
            q.cancel_marker.clone(),
        ) {
            Ok(v) => v,
            Err(e) if cancelled(q.cancel_marker.as_deref())? => {
                source.check()?;
                let v = json!({"schema":"mixtape.audio-edit-result.v1","status":"cancelled","exit_code":5,"detail":e.to_string(),"source_before":source.fact,"source_after":source.fact,"owned_root":q.output,"source_write":false,"rb_write":false});
                save(&q.output.join("edit-result.json"), &v)?;
                return Ok((5, v));
            }
            Err(e) => return Err(e.to_string()),
        };
        source.check()?;
        ffmpeg.check()?;
        if let Some(p) = &picture {
            p.check()?;
        }
        // Preserve the externally accepted plan bytes, not a pretty reserialization.
        // Status consumers replay the supplied SHA across the saved plan.
        write(&q.output.join("plan.json"), &raw)?;
        write(&q.output.join("tools.json"), &tools_raw)?;
        let request = q.output.join("verification-request.json");
        save(
            &request,
            &json!({"schema":"mixtape.audio-prepare-request.v2","sources":[edited["output"]["path"]],"conversion":{"backend":"native_shared","preset":"Original","sample_rate":null,"cover_policy":"preserve","analyze_quality":false,"device":null}}),
        )?;
        let native = q.output.join("verification");
        let mut a = vec![
            "audio".into(),
            "prepare".into(),
            "--request".into(),
            request.display().to_string(),
            "--tools".into(),
            q.output.join("tools.json").display().to_string(),
            "--out".into(),
            native.display().to_string(),
            "--json".into(),
        ];
        if let Some(m) = &q.cancel_marker {
            a.extend(["--cancel-marker".into(), m.display().to_string()]);
        }
        let (code, scan) = native_prepare::cli(&a);
        for p in [&source, &ffmpeg, &plan_pin, &tool_pin] {
            p.check()?;
        }
        let v = json!({"schema":"mixtape.audio-edit-result.v1","version":"0.5.6-user-library.1","status":scan["status"],"exit_code":code,"plan_sha256":hash(&raw),"source_before":source.fact,"source_after":source.fact,"edit":edited,"post_scan":scan,"native_run":native,"native_result_sha256":hash(&bytes(&native.join("prepare-result.json"))?),"source_write":false,"rb_write":false,"library_write":false});
        save(&q.output.join("edit-result.json"), &v)?;
        Ok((code, v))
    })();
    match run {
        Ok(r) => r,
        Err(e) => {
            let code = if created.is_some() { 3 } else { 2 };
            let v = json!({"schema":"mixtape.audio-edit-result.v1","status":"failed","error":e,"exit_code":code,"owned_root":created,"source_write":false,"rb_write":false});
            if let Some(p) = created {
                let _ = save(&p.join("edit-error.json"), &v);
            }
            (code, v)
        }
    }
}
