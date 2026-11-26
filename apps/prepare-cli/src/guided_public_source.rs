//! Thin inventory/writer adapter; acquisition and matching stay in shared Rust.
use super::*;
use huaidj_identity_cover::{
    public_source::{
        acquisition as acq, origin,
        transport::{PublicTransport, Route},
    },
    Metadata,
};
fn request(dir: &Path, root: &Path) -> Result<(acq::Request, Value)> {
    origin::load_saved(root, dir).map_err(|e| format!("{}:{}", e.reason, e.stage))
}
fn saved_view(root: &Path, dir: &Path, req: &acq::Request, result: &Value) -> Result<Value> {
    let mut view =
        acq::saved_view(root, dir, req, result).map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    view["desktop_selection_indices"] = json!(crate::desktop::source_selection_indices(&view));
    Ok(view)
}
fn unchanged_failure(v: &Value, recording: &Option<String>, release: &Option<String>) -> bool {
    v["fault"].is_object()
        && !(v["redirect_policy"]!=huaidj_identity_cover::public_source::REDIRECT_POLICY && v["observations"].as_array().into_iter().flatten().any(|o|huaidj_identity_cover::public_source::parser_hold_changed(o["url"].as_str().unwrap_or(""),v["fault"]["stage"].as_str().unwrap_or(""))))
        && !matches!(v["status"].as_str(), Some("cacheMiss" | "cancelled"))
        && v["selected_recording_id"] == json!(recording)
        && v["selected_release_id"] == json!(release)
}
pub(super) fn source(a: &Args, root: &Path) -> Result<Value> {
    let route = Route::parse(a.opt("--route").unwrap_or("offline"))?;
    let mut saved_selection = (None, None);
    let mut previous_source = None;
    let mut inherited_failure = None;
    let (mut target, previous) = if let Some(run) = a.opt("--run") {
        let (saved_root, r, v) = origin::load_saved_read_only(Path::new(run))
            .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
        if let Some(reference)=&r.previous_source {
            inherited_failure=Some(origin::load_saved_read_only(&reference.session).map_err(|e|format!("{}:{}",e.reason,e.stage))?.2);
        }
        if saved_root != root || r.previous_source.is_some() {
            previous_source = Some(
                acq::source_reference(&saved_root, Path::new(run), &r)
                    .map_err(|e| format!("{}:{}", e.reason, e.stage))?,
            );
        }
        saved_selection = (r.recording.clone(), r.release.clone());
        (r.target, Some(v))
    } else {
        let ip = a.path("--inventory")?;
        let i = inventory(&ip)?;
        let chosen = selected(&i, a)?;
        require(
            chosen.len() == 1,
            "public_source_select_one_exact_inventory_object",
        )?;
        let o = chosen[0];
        let raw = row(o);
        let s = |k: &str| raw[k].as_str().map(str::to_string);
        (
            acq::Target {
                track_id: o
                    .input
                    .historical_track_id
                    .clone()
                    .ok_or("source_track_id_required")?,
                uuid: o
                    .input
                    .historical_uuid
                    .clone()
                    .ok_or("source_uuid_required")?,
                raw_path: o.input.canonical_file_path.clone(),
                metadata: Metadata {
                    title: s("title"),
                    artists: s("artist")
                        .filter(|v| !v.trim().is_empty())
                        .into_iter()
                        .collect(),
                    album: s("album"),
                    version: o
                        .input
                        .library_protected
                        .version
                        .value
                        .as_ref()
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    ..Default::default()
                },
                protected: raw,
                inventory: ip.clone(),
                inventory_sha256: sha(&ip)?,
            },
            None,
        )
    };
    if a.opt("--run").is_none() {
        if let Some(ap) = a.opt("--coverage-audit") {
            let audit = read(Path::new(ap))?;
            let cat = target
                .inventory
                .parent()
                .ok_or("inventory_parent")?
                .join("catalog.json");
            let catalog = read(&cat)?;
            require(
                audit["summary"]["schema"] == "MixtapeOfflineCoverCoverageAudit.v1.1"
                    && audit["summary"]["source_DB_sha256"] == catalog["database_sha256"],
                "history_source_audit_snapshot_binding",
            )?;
            let entry = rows(&audit, "missing_references")?
                .iter()
                .find(|r| r["id"] == target.track_id && r["uuid"] == target.uuid)
                .ok_or("history_source_audit_exact_ID_UUID")?;
            require(
                entry["audio_readability"] == "readable_size_matches_snapshot"
                    && entry["metadata"]["title"] == json!(target.metadata.title)
                    && entry["metadata"]["artist"] == json!(target.metadata.artists.join(" & ")),
                "history_source_readability_and_raw_metadata_binding",
            )?;
            target.metadata.duration_ms = entry["metadata"]["seconds"]
                .as_f64()
                .filter(|s| s.is_finite() && *s > 0.0 && *s <= 86400.0)
                .map(|s| (s * 1000.0).round() as u64);
        }
    }
    huaidj_identity_cover::public_source::validate_windows_path(&target.raw_path)?;
    let cache = root.join("public-cover-cache");
    if let Some(p) = a.opt("--cache") {
        let (cached, report) = request(Path::new(p), root)?;
        require(cached.cache == cache, "source_cache_scope_changed")?;
        for observation in report["observations"].as_array().into_iter().flatten() {
            if let Some(expected) = observation["cache_member_sha256"].as_str() {
                let url = text(observation, "url")?;
                let member = cache.join(format!("{}.json", acq::hash(url.as_bytes())));
                require(sha(&member)? == expected, "source_cache_manifest_changed")?;
            }
        }
    }
    let recording = a
        .opt("--recording")
        .map(str::to_string)
        .or(saved_selection.0.clone());
    let release = if let Some(choice)=a.opt("--release-list") {
        require(choice=="yes" && a.opt("--release").is_none() && recording.is_some(),"source_release_list_requires_recording_without_release")?;
        None
    } else {a.opt("--release").map(str::to_string).or_else(||if recording==saved_selection.0{saved_selection.1.clone()}else{None})};
    if route != Route::Offline {
        require(!previous.as_ref().is_some_and(|v| unchanged_failure(v,&recording,&release)), "source_unchanged_failed_selection_open_saved_review_or_distinct_release")?;
        require(!inherited_failure.as_ref().is_some_and(|v|unchanged_failure(v,&recording,&release)),"source_unchanged_failed_selection_open_saved_review_or_distinct_release")?;
    }
    if let Some(id) = &recording {
        require(
            saved_selection.0.as_ref() == Some(id)
                || previous.as_ref().is_some_and(|v| {
                    v["recordings"]
                        .as_array()
                        .is_some_and(|r| r.iter().any(|x| x["recording_id"].as_str() == Some(id)))
                }),
            "source_select_from_saved_search_required",
        )?;
    }
    let dir = unique_dir(root, "public-source")?;
    let marker = a.opt("--cancel-marker").map(PathBuf::from).unwrap_or_else(||dir.join("cancel.json"));
    huaidj_audio_prepare::validate_owned_output(root,&marker)?;
    note(
        marker.parent().ok_or("source_cancel_parent")?,
        "公共封面来源：仅发送标题/艺人检索；原始路径、手工字段及音频不联网",
    )?;
    let req = acq::Request {
        schema: "mixtape.public-cover-request.v1".into(),
        target,
        route: route.clone(),
        cache,
        recording,
        release,
        cancel_marker: marker,
        previous_source,
    };
    save(&dir.join("source-request.json"), &json!(&req))?;
    let v = acq::run(&req, &dir, root, &mut PublicTransport::new(route))
        .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    let view = saved_view(root, &dir, &req, &v)?;
    save(
        &dir.join("source-receipt.json"),
        &json!({"schema":"mixtape.public-cover-receipt.v1","owned_workdir":root,"session":dir,"request_sha256":sha(&dir.join("source-request.json"))?,"result_sha256":sha(&dir.join("source-result.json"))?}),
    )?;
    let summary = format!(
        "公共来源状态：{}。{} 原始失败与来源已保存；原始媒体、手工资料和正式库未写入。",
        v["status"].as_str().unwrap_or("unknown"),
        v["summary_text"].as_str().unwrap_or("")
    );
    let report = json!({"status":v["status"],"inventory":req.target.inventory,"public_source":v,"public_source_view":view,"objects":[req.target.protected],"proxy_configuration":huaidj_identity_cover::public_source::transport::proxy_summary(),"summary_text":summary});
    finish(&dir, report)
}
pub(super) fn control(a: &Args, root: &Path, op: &str) -> Result<Value> {
    let run = a.path("--run")?;
    let (saved_root, req, result) =
        origin::load_saved_read_only(&run).map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    let view = saved_view(&saved_root, &run, &req, &result)?;
    if op == "resume" {
        let mut next = Args::default();
        next.0
            .insert("--run".into(), vec![run.to_string_lossy().into_owned()]);
        next.0.insert(
            "--route".into(),
            vec![a.opt("--route").unwrap_or("offline").into()],
        );
        return source(&next, root);
    }
    if op == "cancel" {
        if saved_root != root {
            return Ok(
                json!({"status":"rejected","exit_code":2,"error":"saved_source_read_only_cancel_use_owned_resumed_job","session":run,"public_source":result,"public_source_view":view,"objects":[req.target.protected],"inventory":req.target.inventory,"source_write":false,"rb_write":false,"summary_text":"旧任务只读；取消只适用于当前工作目录中的在途任务。先离线续跑到新工作目录，再取消该新任务。原记录及选择保留。"}),
            );
        }
        let marker = run.join("cancel.json");
        save(&marker, &json!({"cancel_requested":true}))?;
        return Ok(
            json!({"status":"cancel_requested","session":run,"marker":marker,"public_source":result,"public_source_view":view,"objects":[req.target.protected],"inventory":req.target.inventory,"source_write":false,"rb_write":false,"summary_text":"当前工作目录的来源任务已请求取消；保存选择及原始失败仍保留。"}),
        );
    }
    require(
        op == "status",
        "public_source_restore_not_applicable_use_resume",
    )?;
    Ok(
        json!({"status":result["status"],"inventory":req.target.inventory,"objects":[req.target.protected],"public_source":result,"public_source_view":view,"session":run,"verified_identifier":false,"source_write":false,"rb_write":false,"summary_text":format!("来源证明已只读核验。保存录音{} / 发行{}；展示缓存元数据或未解析/held ID，不替换身份。",req.recording.as_deref().unwrap_or("未选择"),req.release.as_deref().unwrap_or("未选择"))}),
    )
}
pub(super) fn review_status(a: &Args, root: &Path) -> Result<Value> {
    let dir = a.path("--run")?;
    let review = read(&dir.join("source-review.json"))?;
    origin::verify_saved_review(root,&dir,&review).map_err(|e|format!("{}:{}",e.reason,e.stage))?;
    let mut source = Args::default(); source.0.insert("--run".into(),vec![text(&review,"source_session")?.into()]);
    let mut out = control(&source,root,"status")?;
    out["source_session"] = review["source_session"].clone();
    out["session"] = json!(dir);
    out["review"] = review.clone();
    out["status"] = review["decision"].clone(); out["eligible"] = json!(0);
    Ok(out)
}
/// Complete an interrupted envelope from signed acquisition/cache evidence;
/// never fetch again merely because UI presentation failed after acquisition.
pub(super) fn finalize(a:&Args,root:&Path)->Result<Value> {
    let dir=a.path("--run")?;
    huaidj_audio_prepare::validate_owned_output(root,&dir)?;
    if dir.join("source-receipt.json").exists(){return control(a,root,"status");}
    let req:acq::Request=serde_json::from_value(read(&dir.join("source-request.json"))?).map_err(|_|"source_partial_request")?;
    let result=read(&dir.join("source-result.json"))?;
    require(sha(&req.target.inventory)?==req.target.inventory_sha256,"source_partial_inventory_changed")?;
    acq::validate_saved(root,&dir,&req,&result).map_err(|e|format!("{}:{}",e.reason,e.stage))?;
    let view=saved_view(root,&dir,&req,&result)?;
    save(&dir.join("source-receipt.json"),&json!({"schema":"mixtape.public-cover-receipt.v1","owned_workdir":root,"session":dir,"request_sha256":sha(&dir.join("source-request.json"))?,"result_sha256":sha(&dir.join("source-result.json"))?}))?;
    finish(&dir,json!({"status":result["status"],"inventory":req.target.inventory,"objects":[req.target.protected],"public_source":result,"public_source_view":view,"recovered_signed_partial":true,"network_requests":0,"audio_read_attempts":0,"summary_text":"已按原签名、原请求、缓存 HTTPS 证明和图片 SHA 离线完成保存记录；没有重新请求来源。"}))
}
pub(super) fn review(a: &Args, root: &Path) -> Result<Value> {
    let decision = a.get("--decision")?;
    require(
        ["correct", "wrong", "unknown", "held"].contains(&decision),
        "source_review_decision_required",
    )?;
    let artwork_review = cover_review(a)?; // Validate the raw statement before output or role suffix.
    let (req, result) = request(&a.path("--run")?, root)?;
    if decision != "correct" && a.opt("--candidate").is_none() {
        let dir=unique_dir(root,"source-review")?;
        let mut review=json!({"schema":"mixtape.public-cover-review.v1","source_session":a.path("--run")?,"decision":decision,"value":artwork_review,"recording_id":req.recording,"release_id":req.release,"image_id":null,"image_sha256":null,"source_result_sha256":sha(&a.path("--run")?.join("source-result.json"))?,"identity_verification":"manual_review_only","verified_identifier":false,"provider_front_asserted":false,"protected":req.target.protected});
        origin::record_review(root,&dir,&mut review).map_err(|e|format!("{}:{}",e.reason,e.stage))?;
        save(&dir.join("source-review.json"),&review)?;
        let view=saved_view(root,&a.path("--run")?,&req,&result)?;
        return finish(&dir,json!({"status":decision,"review":review,"public_source":result,"public_source_view":view,"source_session":a.path("--run")?,"inventory":req.target.inventory,"eligible":0,"objects":[req.target.protected],"summary_text":"无图来源复核已保存；精确录音/发行选择与原始失败保留。wrong/unknown/held 不读取音频，不生成封面关联。"}));
    }
    let cid = a.get("--candidate")?;
    let images = rows(&result, "images")?;
    let image = images
        .iter()
        .find(|v| v["image_id"].as_str() == Some(cid))
        .ok_or("source_candidate_not_in_saved_result")?;
    require(
        result["assessment"]["state"] != "wrong"
            && image["recording_id"] == json!(req.recording)
            && image["release_id"] == json!(req.release),
        "source_candidate_identity_conflict",
    )?;
    let image_path = PathBuf::from(text(image, "path")?);
    huaidj_audio_prepare::validate_owned_output(root, &image_path)?;
    let image_pin = ReadOnlyFile::open(&image_path)?;
    require(
        image_pin.fact()["sha256"] == image["sha256"],
        "source_image_changed",
    )?;
    require(
        huaidj_identity_cover::validate_image(&image_pin.raw_limit(8 * 1024 * 1024)?).is_some(),
        "source_image_decode_changed",
    )?;
    let i = inventory(&req.target.inventory)?;
    let o = i
        .objects
        .iter()
        .find(|o| {
            o.input.historical_track_id.as_deref() == Some(&req.target.track_id)
                && o.input.historical_uuid.as_deref() == Some(&req.target.uuid)
        })
        .ok_or("source_target_identity_changed")?;
    require(
        row(o) == req.target.protected,
        "source_protected_raw_metadata_changed",
    )?;
    if decision == "correct" {
        let cp = &o.input.source_assertions["original_row"]["ImagePath"];
        require(
            cp.is_null() || cp.as_str() == Some(""),
            "selected_record_already_has_cover_link",
        )?;
        require(
            i.objects
                .iter()
                .filter(|x| key(&x.input.canonical_file_path) == key(&req.target.raw_path))
                .count()
                == 1,
            "shared_audio_identity_held",
        )?;
    }
    let dir = unique_dir(root, "source-review")?;
    let mut review = json!({"schema":"mixtape.public-cover-review.v1","source_session":a.path("--run")?,"decision":decision,"value":artwork_review,"recording_id":req.recording,"release_id":req.release,"image_id":cid,"image_sha256":image["sha256"],"source_result_sha256":sha(&a.path("--run")?.join("source-result.json"))?,"identity_verification":"manual_review_only","verified_identifier":false,"provider_front_asserted":image["provider_front_asserted"],"protected":req.target.protected});
    origin::record_review(root, &dir, &mut review)
        .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    save(&dir.join("source-review.json"), &review)?;
    if decision != "correct" {
        return finish(
            &dir,
            json!({"status":decision,"review":review,"eligible":0,"objects":[req.target.protected],"summary_text":"审阅结果已保存；wrong/unknown/held 不生成隔离库关联计划。"}),
        );
    }
    if result["acquisition_evidence"] != "public_https_or_no_candidate" {
        return finish(
            &dir,
            json!({"status":"held","review":review,"eligible":0,"objects":[req.target.protected],"reason":if result["acquisition_evidence"] == "synthetic_fixture" {"synthetic_provider_fixture_cannot_associate_real_library"}else{"unverified_cache_cannot_associate_real_library"},"summary_text":"合成或来源未核实缓存不能作为真实库外部封面的正确性证据或关联依据。"}),
        );
    }
    let cat = req
        .target
        .inventory
        .parent()
        .ok_or("inventory_parent")?
        .join("catalog.json");
    let catalog = read(&cat)?;
    require(
        i.source_assertions["catalog_sha256"] == json!(sha(&cat)?),
        "inventory_catalog_binding_changed",
    )?;
    let snapshot_pin = ReadOnlyFile::open(Path::new(text(&catalog, "snapshot")?))?;
    require(
        snapshot_pin.fact()["sha256"] == catalog["database_sha256"],
        "catalog_snapshot_changed",
    )?;
    let snapshot = dir.join("input-master.db");
    snapshot_pin.intake_copy(&snapshot)?;
    let audio_pin = ReadOnlyFile::open(Path::new(&req.target.raw_path))?;
    let tp = tools(root, &dir)?;
    let tool = read(&tp)?;
    let ff = PathBuf::from(text(&tool["conversion_ffmpeg"], "path")?);
    require(
        sha(&ff)? == tool["conversion_ffmpeg"]["sha256"],
        "tools_changed",
    )?;
    let copy = dir.join(image_path.file_name().ok_or("source_image_name")?);
    image_pin.intake_copy(&copy)?;
    let qp = dir.join("pilot-request.json");
    save(
        &qp,
        &json!({"schema":"mixtape.isolated-cover-pilot-request.v2","owned_workdir":root,"output":dir.join("isolated-library"),"snapshot":snapshot,"snapshot_sha256":sha(&snapshot)?,"catalog":cat,"catalog_sha256":sha(&cat)?,"ffmpeg":ff,"ffmpeg_sha256":sha(&ff)?,"public_source_context":{"path":dir.join("source-review.json"),"sha256":sha(&dir.join("source-review.json"))?},"tracks":[{"id":req.target.track_id,"uuid":req.target.uuid,"audio":req.target.raw_path,"audio_sha256":audio_pin.fact()["sha256"],"artwork":copy,"artwork_sha256":sha(&copy)?,"reviewed_identity":"preview_only_not_authorized"}]}),
    )?;
    save_cover_preview(
        &dir,
        root,
        json!({"schema":"mixtape.guided-preview.v1","kind":"cover","owned_workdir":root,"session":dir,"plan":qp,"plan_sha256":sha(&qp)?,"output":dir.join("isolated-library"),"cancel_marker":dir.join("cancel.json"),"public_source_review":{"path":dir.join("source-review.json"),"sha256":sha(&dir.join("source-review.json"))?}}),
    )?;
    image_pin.check()?;
    snapshot_pin.check()?;
    audio_pin.check()?;
    let mut raw = req.target.protected;
    raw["image"] = json!(copy);
    raw["binding"] = json!("public_exact_release_manual_review_only");
    raw["state"] = json!("manual_reviewed");
    finish(
        &dir,
        json!({"status":"preview","preview":dir,"preview_sha256":sha(&dir.join("preview-receipt.json"))?,"eligible":1,"objects":[raw],"review":review,"summary_text":"明确的人工发行/图片复核已保存。下一步 apply 仅建立新隔离库，完整沿用 CAS、缺图和重复源保护；verified_identifier=false。"}),
    )
}
#[cfg(test)] mod failure_tests {
    use super::*;
    #[test] fn saved_failure_cannot_retry_same_identity_or_route() {
        let v=json!({"status":"refusal","fault":{"reason":"refusal"},"selected_recording_id":"recording","selected_release_id":"release"});
        assert!(unchanged_failure(&v,&Some("recording".into()),&Some("release".into())));
        assert!(!unchanged_failure(&v,&Some("recording".into()),&Some("other-release".into())));
        for status in ["cacheMiss","cancelled"] {let mut next=v.clone();next["status"]=json!(status);assert!(!unchanged_failure(&next,&Some("recording".into()),&Some("release".into())));}
    }
}
