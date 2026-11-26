//! Saved orchestration over actual local inventory, explicit review and shared batch.
use super::*;
use huaidj_batch_workflow::tag_repair::{self as model, Decision, FieldEdit};
fn reference(p: &Path) -> Result<Value> {
    Ok(json!({"path":p,"sha256":sha(p)?}))
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PreparationConfig {
    preset: String,
    selected_keys: Vec<String>,
}
fn preset(q: &Value) -> Result<&str> {
    let p=match q.get("preset"){None=>"Original",Some(v)=>v.as_str().ok_or("tag_preparation_preset")?};
    require(crate::desktop::PRESETS.iter().any(|(k,_)|*k==p),"tag_preparation_preset")?;
    Ok(p)
}
fn measurement_stage(output:&Value)->&'static str {
    if output["scan_status"].is_null() {
        "final_copy_probe; batch health incomplete or cancelled; no health pass inferred"
    } else {
        "final_owned_output_after_optional_tag_edit_and_batch_health"
    }
}
fn configuration_history(current: &Value, parent: &Value) -> Result<()> {
    // Accepted legacy sessions have no conversion configuration input.
    if current.get("preset").is_none() {
        require(parent.get("preset").is_none(),"tag_config_cannot_downgrade")?;
        return Ok(());
    }
    let mut p=preset(parent)?.to_owned();
    let mut keys=parent["selected_keys"].clone();
    if !current["config_input"].is_null() {
        let c:PreparationConfig=serde_json::from_value(pinned(&current["config_input"])?).map_err(|e|e.to_string())?;
        require(!c.selected_keys.is_empty() && c.selected_keys.iter().collect::<BTreeSet<_>>().len()==c.selected_keys.len(),"tag_config_selection")?;
        p=c.preset; keys=json!(c.selected_keys);
    }
    require(preset(current)?==p && current["selected_keys"]==keys,"tag_config_history_changed")
}
fn attach_head(q: &mut Value, root: &Path, dir: &Path) {
    if q["task_head"].is_null() {
        q["task_head"]=json!({"path":dir.join("task-head.json"),"owned_workdir":root});
    }
}
fn advance_head(q: &Value) -> Result<()> {
    let h=&q["task_head"];
    let path=Path::new(text(h,"path")?);
    huaidj_audio_prepare::validate_owned_output(Path::new(text(h,"owned_workdir")?),path)?;
    let prior=if path.exists(){Some(ReadOnlyFile::open(path)?)}else{None};
    let tmp=path.with_extension(format!("next-{}.json",std::process::id()));
    save(&tmp,&json!({"schema":"mixtape.preparation-head.v1","session":reference(&Path::new(text(q,"session")?).join("tag-session.json"))?}))?;
    if let Some(pin)=prior {pin.check()?; drop(pin);}
    fs::rename(tmp,path).map_err(|e|e.to_string())
}
pub(super) fn current_preview(q: &Value) -> Result<()> {
    if q["task_head"].is_null() {return Ok(());}
    let h=read(Path::new(text(&q["task_head"],"path")?))?;
    require(h["schema"]=="mixtape.preparation-head.v1" && h["session"]==reference(&Path::new(text(q,"session")?).join("tag-session.json"))?,"tag_stale_preparation_preview")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn artwork_preview_rejects_changed_image_source_and_external_path() {
        use base64::Engine;
        let root = std::env::temp_dir().join(format!("tag-artwork-preview-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();
        let path = root.join("cover.png");
        let bytes = base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jc1sAAAAASUVORK5CYII=").unwrap();
        fs::write(&path, &bytes).unwrap();
        let preview = json!({"status":"observed","path":path,"sha256":sha(&path).unwrap(),"source_sha256":"audio-sha","verified_identifier":false,"role":"source_image"});
        assert_eq!(verified_artwork_preview(&root,&preview,&json!("audio-sha")).unwrap(),Some(path.to_string_lossy().into_owned()));
        assert!(verified_artwork_preview(&root,&preview,&json!("different-audio")).is_err());
        assert!(verified_artwork_preview(&root.join("other"),&preview,&json!("audio-sha")).is_err());
        let mut wrong = preview.clone(); wrong["verified_identifier"] = json!(true);
        assert!(verified_artwork_preview(&root,&wrong,&json!("audio-sha")).is_err());
        fs::write(&path,b"changed").unwrap();
        assert!(verified_artwork_preview(&root,&preview,&json!("audio-sha")).unwrap_err().contains("changed"));
        wrong["verified_identifier"] = json!(false); wrong["sha256"] = json!(sha(&path).unwrap());
        assert!(verified_artwork_preview(&root,&wrong,&json!("audio-sha")).unwrap_err().contains("not_image"));
        assert_eq!(verified_artwork_preview(&root,&json!({"status":"held"}),&json!("audio-sha")).unwrap(),None);
        fs::remove_file(path).unwrap(); fs::remove_dir(root).unwrap();
    }
    #[test]
    fn review_cannot_replace_the_saved_artwork_preview_input() {
        let root = std::env::temp_dir().join(format!("tag-preview-input-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap(); let path = root.join("base.json");
        let base = json!({"schema":"mixtape.tag-session.v1","session":"audit","parent":null,"decisions":[],"review_input":null,"artwork_previews":{"path":"saved-previews","sha256":"original"}});
        save(&path,&base).unwrap();
        let mut next=base.clone(); next["session"]=json!("review"); next["parent"]=reference(&path).unwrap();
        review_history(&next).unwrap(); next["artwork_previews"]["sha256"]=json!("replacement");
        assert!(review_history(&next).unwrap_err().contains("inputs_changed"));
        fs::remove_file(path).unwrap(); fs::remove_dir(root).unwrap();
    }
    #[test]
    fn old_cancelled_stage_projection_preserves_all_other_frozen_assertions() {
        let item=json!({"key":"owned-copy","retained":true,"before_tags":{"title":"keep"},"preparation":{"final_output":{"scan_status":null},"measurement_stage":"final_copy_probe; batch health incomplete or cancelled; no health pass inferred"}});
        let current=json!({"items":[item.clone()],"objects":[{"tag_result":item}]});
        let mut saved=current.clone();
        for slot in ["/items/0/preparation/measurement_stage","/objects/0/tag_result/preparation/measurement_stage"] {*saved.pointer_mut(slot).unwrap()=json!("final_owned_output_after_optional_tag_edit_and_batch_health");}
        let (projected,count)=saved_measurement_projection(&current,&saved).unwrap();assert_eq!(count,1);assert_eq!(projected,saved);
        saved["items"][0]["before_tags"]["title"]=json!("tampered");assert_ne!(saved_measurement_projection(&current,&saved).unwrap().0,saved);
        let mut measured=current.clone();measured["items"][0]["preparation"]["final_output"]["scan_status"]=json!("success");
        assert_ne!(saved_measurement_projection(&measured,&saved).unwrap().0,saved);
    }
    #[test]
    fn known_codec_in_cancelled_checkpoint_does_not_imply_final_health_scan() {
        let probe=json!({"codec":"mp3","sample_rate_hz":44100,"scan_status":null});
        assert!(measurement_stage(&probe).contains("no health pass inferred"));
        assert_eq!(measurement_stage(&json!({"codec":"mp3","scan_status":"success"})),"final_owned_output_after_optional_tag_edit_and_batch_health");
    }
    #[test]
    fn old_sessions_default_original_but_cannot_erase_new_configuration() {
        let old=json!({"selected_keys":[]});assert_eq!(preset(&old).unwrap(),"Original");
        assert!(preset(&json!({"preset":"unsupported"})).is_err());
        assert!(preset(&json!({"preset":null})).is_err());
        assert!(configuration_history(&old,&json!({"preset":"Mp3","selected_keys":[]})).is_err());
    }
    #[test]
    fn changed_revision_invalidates_previous_execution_preview() {
        let root=std::env::temp_dir().join(format!("preparation-head-{}",std::process::id()));fs::create_dir_all(&root).unwrap();
        let a=root.join("a");let b=root.join("b");fs::create_dir_all(&a).unwrap();fs::create_dir_all(&b).unwrap();
        let mut first=json!({"session":a});attach_head(&mut first,&root,&a);save(&a.join("tag-session.json"),&first).unwrap();advance_head(&first).unwrap();current_preview(&first).unwrap();
        let mut second=first.clone();second["session"]=json!(b);save(&b.join("tag-session.json"),&second).unwrap();advance_head(&second).unwrap();current_preview(&second).unwrap();assert!(current_preview(&first).unwrap_err().contains("stale"));
        for p in [a.join("tag-session.json"),b.join("tag-session.json"),a.join("task-head.json")]{fs::remove_file(p).unwrap();}fs::remove_dir(a).unwrap();fs::remove_dir(b).unwrap();fs::remove_dir(root).unwrap();
    }
    #[test]
    fn preparation_config_requires_explicit_bound_input() {
        let root=std::env::temp_dir().join(format!("preparation-config-{}",std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let base=json!({"schema":"mixtape.tag-session.v1","session":"audit","parent":null,"decisions":[],"review_input":null,"preset":"Original","selected_keys":[],"config_input":null});
        let bp=root.join("base.json"); save(&bp,&base).unwrap();
        let mut next=base.clone(); next["session"]=json!("preview");next["parent"]=reference(&bp).unwrap();next["preset"]=json!("Mp3");next["selected_keys"]=json!(["曲 é"]);
        assert!(review_history(&next).is_err(),"cached config without explicit input must be rejected");
        let cp=root.join("config.json");save(&cp,&json!({"preset":"Mp3","selected_keys":["曲 é"]})).unwrap();next["config_input"]=reference(&cp).unwrap();review_history(&next).unwrap();
        next["preset"]=json!("Flac");assert!(review_history(&next).is_err());
        fs::remove_file(cp).unwrap();fs::remove_file(bp).unwrap();fs::remove_dir(root).unwrap();
    }
    #[test]
    fn saved_review_input_replays_and_rehashed_decision_is_rejected() {
        let root = std::env::temp_dir().join(format!(
            "tag-review-history-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let base = json!({"schema":"mixtape.tag-session.v1","session":"audit","parent":null,"decisions":[],"review_input":null});
        let bp = root.join("base.json");
        save(&bp, &base).unwrap();
        let d = Decision {
            key: "a".into(),
            action: "repair".into(),
            statement: "本人已核对".into(),
            fields: BTreeMap::from([(
                "version".into(),
                FieldEdit {
                    value: "混音 é\nExtended".into(),
                    origin: "user_entered".into(),
                },
            )]),
            artwork: None,
            cover_origin: None,
        };
        let dp = root.join("review.json");
        save(&dp, &json!(d)).unwrap();
        let mut q = json!({"schema":"mixtape.tag-session.v1","session":"review","parent":reference(&bp).unwrap(),"review_input":reference(&dp).unwrap(),"decisions":[d]});
        review_history(&q).unwrap();
        q["decisions"][0]["fields"]["version"]["value"] =
            json!("invented user-entered-looking cached value");
        assert!(review_history(&q)
            .unwrap_err()
            .contains("decisions_changed"));
        fs::remove_file(dp).unwrap();
        fs::remove_file(bp).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
fn pinned(r: &Value) -> Result<Value> {
    let p = Path::new(text(r, "path")?);
    require(sha(p)? == r["sha256"], "tag_document_changed")?;
    read(p)
}
fn cover_observation(p: &Path, tools: &Value) -> Result<Value> {
    let local =
        huaidj_conversion_core::native::inspect_local_artwork(p).map_err(|e| e.to_string())?;
    if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ncm")) {
        let pin = ReadOnlyFile::open(p)?;
        let mut f = huaidj_identity_cover::source_index::read_lease(p)?;
        let n = huaidj_identity_cover::inspect_ncm(
            &mut f,
            pin.fact()["bytes"].as_u64().ok_or("tag_cover_size")?,
        )?;
        pin.check()?;
        return Ok(
            json!({"local":local,"source_format":{"container":"NCM","encoding_observation":"header_only_not_decoded","codec":null},"ncm_header":{"state":n.status,"sha256":n.cover_sha256,"mime":n.cover_mime,"width":n.cover_width,"height":n.cover_height,"validation":n.cover_validation},"verified_identifier":false,"role":"source_image"}),
        );
    }
    let fp = Path::new(text(&tools["scan_ffprobe"], "path")?);
    require(
        sha(fp)? == tools["scan_ffprobe"]["sha256"]
            && tools["scan_ffprobe"]["sha256"]
                == "51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b",
        "tag_cover_probe_tool",
    )?;
    let probe = huaidj_conversion_core::native::probe_file(fp, p).map_err(|e| e.to_string())?;
    let images=rows(&probe,"streams")?.iter().filter(|s|s["disposition"]["attached_pic"]==1).map(|s|json!({"codec":s["codec_name"],"width":s["width"],"height":s["height"],"tags":s["tags"],"attached_pic":true})).collect::<Vec<_>>();
    let measured=huaidj_audio_prepare::quality::explain(&Value::Null,&Value::Null,&probe);
    Ok(
        json!({"local":local,"source_format":format_facts(&measured),"embedded_picture_streams":images,"verified_identifier":false,"role":"source_image"}),
    )
}
pub(super) fn load(dir: &Path, expected: Option<&str>) -> Result<Value> {
    let p = dir.join("tag-session.json");
    let pin = ReadOnlyFile::open(&p)?;
    if let Some(s) = expected {
        require(pin.fact()["sha256"] == s, "tag_session_changed")?;
    }
    let q = pin.json()?;
    require(
        q["schema"] == "mixtape.tag-session.v1"
            && q["session"] == json!(dir)
            && q["source_write"] == false
            && q["rb_write"] == false,
        "tag_session_contract",
    )?;
    let root = Path::new(text(&q, "owned_workdir")?);
    huaidj_audio_prepare::validate_owned_output(root, dir)?;
    review_history(&q)?;
    let _ = view(&q, false)?;
    pin.check()?;
    Ok(q)
}
fn review_history(q: &Value) -> Result<()> {
    let mut current = q.clone();
    let mut seen = BTreeSet::new();
    for _ in 0..10001 {
        require(
            seen.insert(text(&current, "session")?.to_string()),
            "tag_review_history_cycle",
        )?;
        if current["parent"].is_null() {
            require(
                current["decisions"] == json!([]) && current["review_input"].is_null(),
                "tag_audit_cannot_invent_review",
            )?;
            if current.get("preset").is_some() {
                require(preset(&current)?=="Original" && current["selected_keys"]==json!([]) && current["config_input"].is_null(),"tag_audit_config")?;
            }
            if !current["task_head"].is_null() {
                require(current["task_head"]["path"]==json!(Path::new(text(&current,"session")?).join("task-head.json")) && current["task_head"]["owned_workdir"]==current["owned_workdir"],"tag_head_audit_binding")?;
            }
            return Ok(());
        }
        let parent = pinned(&current["parent"])?;
        require(
            parent["schema"] == "mixtape.tag-session.v1",
            "tag_review_parent_schema",
        )?;
        configuration_history(&current,&parent)?;
        if !parent["task_head"].is_null() {
            require(current["task_head"]==parent["task_head"],"tag_head_history_changed")?;
        } else if !current["task_head"].is_null() {
            require(current["task_head"]["path"]==json!(Path::new(text(&current,"session")?).join("task-head.json")) && current["task_head"]["owned_workdir"]==current["owned_workdir"],"tag_head_upgrade_binding")?;
        }
        for k in [
            "local_inventory",
            "cover_observations",
            "artwork_previews",
            "audit_result",
            "tools",
            "library",
            "library_selected",
            "sources",
            "playlist_input",
        ] {
            require(current[k] == parent[k], "tag_review_history_inputs_changed")?;
        }
        let mut expected: Vec<Decision> =
            serde_json::from_value(parent["decisions"].clone()).map_err(|e| e.to_string())?;
        if !current["review_input"].is_null() {
            let d: Decision = serde_json::from_value(pinned(&current["review_input"])?)
                .map_err(|e| e.to_string())?;
            model::validate(&d)?;
            expected.retain(|v| v.key != d.key);
            expected.push(d);
        }
        require(
            json!(expected) == current["decisions"],
            "tag_review_history_decisions_changed",
        )?;
        current = parent;
    }
    Err("tag_review_history_limit".into())
}
fn local(q: &Value) -> Result<inv::Inventory> {
    if q["local_inventory"].is_null() {
        let result = pinned(&q["audit_result"])?;
        require(result["objects"] == 0, "tag_empty_audit_binding")?;
        return Ok(inv::Inventory {
            schema: "tag_empty_audit_not_inventory".into(),
            module_version: inv::VERSION.into(),
            inventory_sha256: String::new(),
            sources: vec![],
            source_assertions: result,
            can_write: false,
            objects: vec![],
            placements: vec![],
        });
    }
    let r = &q["local_inventory"];
    let _ = pinned(r)?;
    inventory(Path::new(text(r, "path")?))
}
fn view(q: &Value, live: bool) -> Result<Value> {
    let requested=preset(q)?;
    let i = local(q)?;
    let lib = if q["library"].is_null() {
        None
    } else {
        let _ = pinned(&q["library"])?;
        Some(inventory(Path::new(text(&q["library"], "path")?))?)
    };
    let ids: Vec<String> =
        serde_json::from_value(q["library_selected"].clone()).map_err(|e| e.to_string())?;
    let decisions: Vec<Decision> =
        serde_json::from_value(q["decisions"].clone()).map_err(|e| e.to_string())?;
    let mut objects = model::reviewed(model::derive(&i, lib.as_ref(), &ids)?, &decisions)?;
    let cover = pinned(&q["cover_observations"])?;
    let previews = if q["artwork_previews"].is_null() { None } else { Some(pinned(&q["artwork_previews"])?) };
    for r in &mut objects {
        let path = PathBuf::from(text(r, "path")?);
        let p = path.as_path();
        r["cover_before"] = cover[text(r, "key")?].clone();
        r["source_format"]=r["cover_before"]["source_format"].clone();
        r["requested_preset"]=json!(requested);
        if let Some(previews) = &previews {
            let preview = &previews[text(r, "key")?];
            r["image"] = json!(verified_artwork_preview(Path::new(text(q, "owned_workdir")?), preview, &r["source_sha256"])?);
            r["artwork_preview"] = preview.clone();
        }
        if live {
            let pin = ReadOnlyFile::open(p)?;
            require(
                pin.fact()["sha256"] == r["source_sha256"]
                    && pin.fact()["bytes"] == r["source_bytes"],
                "tag_source_changed",
            )?;
            let tools = pinned(&q["tools"])?;
            let ff = Path::new(text(&tools["conversion_ffmpeg"], "path")?);
            require(
                sha(ff)? == tools["conversion_ffmpeg"]["sha256"],
                "tag_tools_changed",
            )?;
            if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ncm")) {
                require(
                    json!(huaidj_conversion_core::metadata::read(ff, p, true)
                        .map_err(|e| e.to_string())?)
                        == r["observed_tags"],
                    "tag_actual_observation_changed",
                )?;
            } else {
                let mut f = huaidj_identity_cover::source_index::read_lease(p)?;
                let n = huaidj_identity_cover::inspect_ncm(
                    &mut f,
                    r["source_bytes"].as_u64().ok_or("tag_size")?,
                )?;
                let mut tags = BTreeMap::new();
                for (k, v) in [
                    ("title", n.metadata.title),
                    ("album", n.metadata.album),
                    ("version", n.metadata.version),
                ] {
                    if let Some(v) = v {
                        tags.insert(k.to_string(), v);
                    }
                }
                if !n.metadata.artists.is_empty() {
                    tags.insert("artist".into(), n.metadata.artists.join(" / "));
                }
                require(
                    json!(tags) == r["observed_tags"],
                    "tag_actual_ncm_observation_changed",
                )?;
            }
            let mut actual_cover=cover_observation(p,&tools)?;
            if r["cover_before"].get("source_format").is_none(){actual_cover.as_object_mut().ok_or("tag_cover_document")?.remove("source_format");}
            require(
                actual_cover == r["cover_before"],
                "tag_source_cover_changed",
            )?;
            pin.check()?;
        }
    }
    let mut counts = BTreeMap::<String, usize>::new();
    for r in &objects {
        *counts.entry(text(r, "state")?.into()).or_default() += 1;
    }
    let mut result=
        json!({"status":"tag_audit_review","requested_preset":requested,"selected_keys":q["selected_keys"],"objects":objects,"counts":counts,"audit_errors":pinned(&q["audit_result"])?["errors"],"session":q["session"],"tag_session":q["session"],"session_sha256":sha(&Path::new(text(q,"session")?).join("tag-session.json"))?,"source_write":false,"rb_write":false,"production_accepted":false,
        "summary_text":format!("逐曲标签体检：{} 个实际观察文件；决定 {:?}。文件标签与手工保护信息并列，文件名仅候选。明确选择并保存 repair/keep 才能准备新副本；hold 和未审阅保持暂缓。",objects.len(),counts)});
    if !q["playlist_input"].is_null(){result["playlist_positions"]=json!(playlist::positions(q,&objects,&[])?);result["summary_text"]=json!(format!("保存歌单 {} 个原始位置，{} 份明确音频观察；顺序/重复/缺曲/暂缓逐项保留。先逐曲保存决定，再选择输出格式准备，完成后生成 relative SET。",rows(&result,"playlist_positions")?.len(),objects.len()));}
    Ok(result)
}
fn verified_artwork_preview(root: &Path, preview: &Value, source_sha: &Value) -> Result<Option<String>> {
    if preview["status"] != "observed" { return Ok(None); }
    require(preview["source_sha256"] == *source_sha && preview["verified_identifier"] == false && preview["role"] == "source_image", "tag_artwork_preview_binding")?;
    let path = Path::new(text(preview, "path")?);
    huaidj_audio_prepare::validate_owned_output(root, path)?;
    let pin = ReadOnlyFile::open(path)?;
    require(pin.fact()["sha256"] == preview["sha256"], "tag_artwork_preview_changed")?;
    let bytes = pin.raw_limit(20 * 1024 * 1024)?;
    require(huaidj_identity_cover::validate_image(&bytes).is_some(), "tag_artwork_preview_not_image")?;
    pin.check()?;
    Ok(Some(path.to_string_lossy().into_owned()))
}
pub(super) fn audit(a: &Args, root: &Path) -> Result<Value> {
    require(a.many("--root").is_empty(), "tag_audit_explicit_files_only")?;
    let dir = unique_dir(root, "tags")?;
    note(&dir, "读取明确范围的实际标签，原音频和库只读")?;
    let tp = tools(root, &dir)?;
    let mut sources = a.many("--source");
    let mut ids = Vec::new();
    let playlist_input=playlist::input(a)?;
    let scope=playlist_input.as_ref().map(playlist::derive).transpose()?;
    let library = if let Some(scope)=&scope {
        sources=serde_json::from_value(scope["sources"].clone()).map_err(|e|e.to_string())?;
        ids=serde_json::from_value(scope["library_selected"].clone()).map_err(|e|e.to_string())?;
        Some(scope["inventory"].clone())
    }else if let Some(p) = a.opt("--inventory") {
        let ip = Path::new(p);
        let i = inventory(ip)?;
        if !a.many("--track-id").is_empty() || a.opt("--playlist-id").is_some() {
            for o in selected(&i, a)? {
                sources.push(o.input.canonical_file_path.clone());
                ids.push(o.input.object_ref.clone());
            }
        }
        Some(reference(ip)?)
    } else {
        require(
            a.many("--track-id").is_empty(),
            "tag_library_ids_require_inventory",
        )?;
        None
    };
    require(
        (!sources.is_empty() || scope.is_some()) && sources.len() <= 10000,
        "tag_explicit_scope_required",
    )?;
    ids.sort();
    ids.dedup();
    let req = inv::local::Request {
        schema: "mixtape.local-inventory-request.v1".into(),
        sources: sources.iter().map(PathBuf::from).collect(),
        roots: vec![],
        max_files: 10000,
        cancel_marker: Some(dir.join("cancel.json")),
    };
    let (code, result) = if sources.is_empty(){(4,json!({"status":"held","objects":0,"errors":[],"audio_read":"not_run_no_eligible_selected_source","source_write":false}))}else{inv::local::run(&req, &tp, &sha(&tp)?, &dir.join("observed"))?};
    let ip = dir.join("observed/inventory.json");
    let objects = if ip.exists() {
        inventory(&ip)?.objects
    } else {
        vec![]
    };
    let mut covers = serde_json::Map::new();
    let mut previews = serde_json::Map::new();
    let tool_doc = read(&tp)?;
    let preview_dir = dir.join("artwork-preview");
    fs::create_dir(&preview_dir).map_err(|e| e.to_string())?;
    let _preview_lease = huaidj_audio_prepare::own_dirs(&preview_dir)?;
    let ff = Path::new(text(&tool_doc["conversion_ffmpeg"], "path")?);
    require(sha(ff)? == tool_doc["conversion_ffmpeg"]["sha256"], "tag_tools_changed")?;
    for o in &objects {
        let p = Path::new(&o.input.canonical_file_path);
        let pin = ReadOnlyFile::open(p)?;
        require(
            pin.fact()["sha256"] == json!(o.input.expected_before.full_sha256),
            "tag_audit_source_changed",
        )?;
        let observation = cover_observation(p, &tool_doc)?;
        let has_picture = observation["ncm_header"]["state"] == "cover_found" || observation["embedded_picture_streams"].as_array().is_some_and(|s| !s.is_empty()) || !observation["local"]["retained"].is_null() || !observation["local"]["adts_id3_embedded"].is_null();
        if has_picture {
            let preview = match huaidj_conversion_core::native::archive_observed_artwork(ff, p, &preview_dir) {
                Ok(Some(v)) => v,
                Ok(None) => json!({"status":"missing","verified_identifier":false}),
                Err(e) => json!({"status":"held","error":e.to_string(),"verified_identifier":false}),
            };
            previews.insert(o.input.object_ref.clone(), preview);
        }
        covers.insert(o.input.object_ref.clone(), observation);
        pin.check()?;
    }
    let cp = dir.join("cover-observations.json");
    save(&cp, &json!(covers))?;
    let pp = dir.join("artwork-previews.json");
    save(&pp, &json!(previews))?;
    let rp = dir.join("audit-result.json");
    save(&rp, &result)?;
    let mut q = json!({"schema":"mixtape.tag-session.v1","owned_workdir":root,"session":dir,"local_inventory":if ip.exists(){Some(reference(&ip)?)}else{None},"cover_observations":reference(&cp)?,"audit_result":reference(&rp)?,"tools":reference(&tp)?,"library":library,"library_selected":ids,"sources":sources,"decisions":[],"preset":"Original","config_input":null,"selected_keys":[],"retained":[],"recovery_of":null,"parent":null,"review_input":null,"source_write":false,"rb_write":false});
    q["artwork_previews"] = reference(&pp)?;
    if let Some(input)=playlist_input {let path=dir.join("playlist-input.json");save(&path,&input)?;q["playlist_input"]=reference(&path)?;}
    attach_head(&mut q,root,&dir);
    save(&dir.join("tag-session.json"), &q)?;
    advance_head(&q)?;
    let mut v = view(&q, false)?;
    v["audit_exit_code"] = json!(code);
    v["audit_status"] = result["status"].clone();
    finish(&dir, v)
}
fn cover_check(d: &Decision, row: &Value) -> Result<()> {
    model::validate(d)?;
    if let Some(a) = &d.artwork {
        let pin = ReadOnlyFile::open(&a.path)?;
        require(pin.fact()["sha256"] == a.sha256, "tag_artwork_changed")?;
        require(
            huaidj_identity_cover::validate_image(&pin.raw_limit(8 * 1024 * 1024)?).is_some(),
            "tag_artwork_not_image",
        )?;
        let o = d.cover_origin.as_ref().ok_or("tag_art_origin")?;
        if o["kind"] == "saved_public_image" {
            let dir = Path::new(text(o, "session")?);
            let (_, req, result) =
                huaidj_identity_cover::public_source::origin::load_saved_read_only(dir)
                    .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
            require(
                req.recording.is_some() && req.release.is_some(),
                "tag_public_exact_recording_release_required",
            )?;
            let image = rows(&result, "images")?
                .iter()
                .find(|v| v["image_id"] == o["candidate"])
                .ok_or("tag_public_image_missing")?;
            require(
                image["path"] == json!(a.path)
                    && image["sha256"] == a.sha256
                    && image["recording_id"] == json!(req.recording)
                    && image["release_id"] == json!(req.release)
                    && result["assessment"]["state"] != "wrong",
                "tag_public_image_binding",
            )?;
            require(
                row["path"] == req.target.raw_path
                    && row["library_identity"]["track_id"] == req.target.track_id
                    && row["library_identity"]["uuid"] == req.target.uuid,
                "tag_public_target_identity",
            )?;
            require(
                row["protected"] == req.target.protected["protected"],
                "tag_public_protected_changed",
            )?;
        }
        pin.check()?;
    }
    Ok(())
}
pub(super) fn review(a: &Args, root: &Path) -> Result<Value> {
    let run = a.path("--run")?;
    let old = load(&run, Some(a.get("--session-sha")?))?;
    let old_view = view(&old, false)?;
    let d: Decision = if let Some(p) = a.opt("--input") {
        serde_json::from_value(read(Path::new(p))?).map_err(|e| e.to_string())?
    } else {
        let keys = a.many("--track-id");
        require(keys.len() == 1, "tag_review_one_exact_key")?;
        let fields = model::FIELDS
            .iter()
            .filter_map(|k| {
                a.opt(&format!("--{k}")).map(|value| {
                    (
                        k.to_string(),
                        FieldEdit {
                            value: value.into(),
                            origin: "user_entered".into(),
                        },
                    )
                })
            })
            .collect();
        let mut artwork = None;
        let mut origin = None;
        if let Some(p) = a.opt("--artwork") {
            require(
                a.opt("--role").unwrap_or("source_image") == "source_image",
                "tag_cover_source_image_only",
            )?;
            artwork = Some(huaidj_batch_workflow::Artwork {
                path: PathBuf::from(p),
                sha256: sha(Path::new(p))?,
                reviewed_identity: a.get("--review")?.into(),
            });
            origin = Some(
                json!({"kind":"explicit_local_image","role":"source_image","verified_identifier":false,"identity_verification":"manual_review_only"}),
            );
        }
        if let Some(p) = a.opt("--source-session") {
            require(artwork.is_none(), "tag_choose_local_or_public_image")?;
            let (_, _, result) =
                huaidj_identity_cover::public_source::origin::load_saved_read_only(Path::new(p))
                    .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
            let cid = a.get("--candidate")?;
            let im = rows(&result, "images")?
                .iter()
                .find(|v| v["image_id"] == cid)
                .ok_or("tag_public_image_missing")?;
            artwork = Some(huaidj_batch_workflow::Artwork {
                path: PathBuf::from(text(im, "path")?),
                sha256: text(im, "sha256")?.into(),
                reviewed_identity: a.get("--review")?.into(),
            });
            origin = Some(
                json!({"kind":"saved_public_image","session":p,"candidate":cid,"role":"source_image","verified_identifier":false,"identity_verification":"manual_review_only"}),
            );
        }
        Decision {
            key: keys[0].clone(),
            action: a.opt("--decision").unwrap_or("repair").into(),
            statement: a.get("--review")?.into(),
            fields,
            artwork,
            cover_origin: origin,
        }
    };
    let row = rows(&old_view, "objects")?
        .iter()
        .find(|r| r["key"] == d.key)
        .ok_or("tag_review_key_missing")?;
    cover_check(&d, row)?;
    let mut decisions: Vec<Decision> =
        serde_json::from_value(old["decisions"].clone()).map_err(|e| e.to_string())?;
    decisions.retain(|v| v.key != d.key);
    decisions.push(d.clone());
    let dir = unique_dir(root, "tags-review")?;
    let mut q = old;
    q["owned_workdir"] = json!(root);
    q["session"] = json!(dir);
    q["parent"] = reference(&run.join("tag-session.json"))?;
    q["decisions"] = json!(decisions);
    q["preset"]=json!(preset(&q)?);
    q["config_input"]=Value::Null;
    q["retained"] = json!([]);
    q["recovery_of"] = Value::Null;
    save(&dir.join("review-input.json"), &json!(d))?;
    q["review_input"] = reference(&dir.join("review-input.json"))?;
    attach_head(&mut q,root,&dir);
    save(&dir.join("tag-session.json"), &q)?;
    advance_head(&q)?;
    finish(&dir, view(&q, false)?)
}
fn batch_request(q: &Value, root: &Path, dir: &Path, keys: &[String], tp: &Path) -> Result<Value> {
    let v = view(q, true)?;
    let mut sources = Vec::<Value>::new();
    let mut edits = Vec::<Value>::new();
    let mut seen = BTreeSet::new();
    for k in keys {
        require(seen.insert(k), "duplicate_tag_selection")?;
        let r = rows(&v, "objects")?
            .iter()
            .find(|r| r["key"] == *k)
            .ok_or("tag_selection_missing")?;
        require(
            matches!(r["state"].as_str(), Some("repair" | "keep")),
            "tag_selected_not_reviewed",
        )?;
        let d: Decision =
            serde_json::from_value(r["decision"].clone()).map_err(|e| e.to_string())?;
        cover_check(&d, r)?;
        sources.push(r["path"].clone());
        if d.action == "repair" {
            edits.push(json!({"source":r["path"],"source_sha256":r["source_sha256"],"tags":d.fields.iter().map(|(k,v)|(k.clone(),v.value.clone())).collect::<BTreeMap<_,_>>(),"artwork":d.artwork}));
        }
    }
    require(!sources.is_empty(), "tag_select_reviewed_items")?;
    let playlists=playlist::batch_playlists(q,dir,keys,rows(&v,"objects")?)?;
    Ok(
        json!({"schema":"mixtape.batch-request.v1","sources":sources,"roots":[],"max_files":10000,"owned_workdir":root,"output":dir.join("prepared"),"tools":{"path":tp,"sha256":sha(tp)?},"preset":preset(q)?,"playlists":playlists,"edits":edits,"health":true,"cancel_marker":dir.join("cancel.json"),"write_new_owned_outputs":true,"rb_write":false,"library_write":false}),
    )
}
fn create_preview(mut q: Value, root: &Path, keys: Vec<String>) -> Result<Value> {
    let dir = unique_dir(root, "tags-prepare")?;
    q["owned_workdir"] = json!(root);
    q["session"] = json!(dir);
    q["selected_keys"] = json!(keys);
    q["review_input"] = Value::Null;
    q["preset"]=json!(preset(&q)?);
    let cp=dir.join("preparation-input.json");
    save(&cp,&json!({"preset":q["preset"],"selected_keys":keys}))?;
    q["config_input"]=reference(&cp)?;
    attach_head(&mut q,root,&dir);
    let retained: BTreeSet<String> = rows(&q, "retained")?
        .iter()
        .map(|r| text(r, "key").map(str::to_owned))
        .collect::<Result<_>>()?;
    let active: Vec<_> = keys
        .iter()
        .filter(|k| !retained.contains(*k))
        .cloned()
        .collect();
    save(&dir.join("tag-session.json"), &q)?;
    let tp = tools(root, &dir)?;
    let req = batch_request(&q, root, &dir, &active, &tp)?;
    let rp = dir.join("batch-request.json");
    save(&rp, &req)?;
    let core = huaidj_batch_workflow::preview(&rp, &sha(&rp)?, &dir.join("preview"))?;
    let pp = dir.join("preview/batch-plan.json");
    let receipt = json!({"schema":"mixtape.guided-preview.v1","kind":"tag_batch","owned_workdir":root,"session":dir,"plan":pp,"plan_sha256":sha(&pp)?,"output":dir.join("prepared"),"cancel_marker":dir.join("cancel.json"),"tag_session":reference(&dir.join("tag-session.json"))?});
    save(&dir.join("preview-receipt.json"), &receipt)?;
    advance_head(&q)?;
    let mut v = view(&q, false)?;
    v["status"] = json!("preview");
    v["preview"] = json!(dir);
    v["preview_sha256"] = json!(sha(&dir.join("preview-receipt.json"))?);
    v["core_preview"] = core;
    v["summary_text"]=json!(format!("已选 {} 曲，{} 曲已成功保留，本次处理 {} 曲；请求 {} 新副本，逐曲标签/封面，转换后编辑 PCM 与最终扫描分别核对。有损转换不要求原件 PCM 相等，也不恢复信息。",keys.len(),retained.len(),active.len(),preset(&q)?));
    finish(&dir, v)
}
pub(super) fn preview(a: &Args, root: &Path) -> Result<Value> {
    let run = a.path("--run")?;
    let mut q = load(&run, Some(a.get("--session-sha")?))?;
    q["parent"] = reference(&run.join("tag-session.json"))?;
    q["retained"] = json!([]);
    q["preset"]=json!(a.opt("--preset").unwrap_or(preset(&q)?));
    let keys=if a.many("--track-id").is_empty(){serde_json::from_value(q["selected_keys"].clone()).map_err(|e|e.to_string())?}else{a.many("--track-id")};
    create_preview(q, root, keys)
}
pub(super) fn apply(dir: &Path, r: &Value) -> Result<(i32, Value)> {
    let q = load(dir, Some(text(&r["tag_session"], "sha256")?))?;
    current_preview(&q)?;
    require(
        r["tag_session"]["path"] == json!(dir.join("tag-session.json")),
        "tag_preview_session_binding",
    )?;
    let keys: Vec<String> =
        serde_json::from_value(q["selected_keys"].clone()).map_err(|e| e.to_string())?;
    let retained: BTreeSet<String> = rows(&q, "retained")?
        .iter()
        .map(|v| text(v, "key").map(str::to_owned))
        .collect::<Result<_>>()?;
    let active: Vec<_> = keys.into_iter().filter(|k| !retained.contains(k)).collect();
    let req = batch_request(
        &q,
        Path::new(text(r, "owned_workdir")?),
        dir,
        &active,
        &dir.join("tools.json"),
    )?;
    let plan = read(Path::new(text(r, "plan")?))?;
    require(plan["request"] == req, "tag_review_batch_disagreement")?;
    verify_retained(&q)?;
    Ok(huaidj_batch_workflow::cli(&strings(&[
        "audio",
        "batch",
        "apply",
        text(r, "plan")?,
        text(r, "plan_sha256")?,
        "--json",
    ])))
}
fn verify_retained(q: &Value) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for r in rows(q, "retained")? {
        require(seen.insert(text(r, "key")?), "tag_recovery_duplicate")?;
        let b = huaidj_batch_workflow::verify_run(
            Path::new(text(r, "run")?),
            text(r, "result_sha256")?,
        )?;
        let row = rows(&b.result, "items")?
            .iter()
            .find(|v| v["source"]["path"] == r["source"] && v["state"] == "success")
            .ok_or("tag_retained_not_success")?;
        let source = rows(&view(q, false)?, "objects")?
            .iter()
            .find(|v| v["key"] == r["key"])
            .cloned()
            .ok_or("tag_retained_key")?;
        require(
            row["source"]["sha256"] == source["source_sha256"]
                && r["decision"] == source["decision"],
            "tag_retained_source_or_decision_changed",
        )?;
        let d: Decision =
            serde_json::from_value(source["decision"].clone()).map_err(|e| e.to_string())?;
        cover_check(&d, &source)?;
        require(
            b.plan["request"]["preset"] == preset(q)?,
            "tag_retained_preset",
        )?;
        let expected = if d.action == "repair" {
            json!({"source":source["path"],"source_sha256":source["source_sha256"],"tags":d.fields.iter().map(|(k,v)|(k.clone(),v.value.clone())).collect::<BTreeMap<_,_>>(),"artwork":d.artwork})
        } else {
            Value::Null
        };
        let edits = rows(&b.plan["request"], "edits")?;
        let actual = edits
            .iter()
            .find(|e| e["source"] == source["path"])
            .cloned()
            .unwrap_or(Value::Null);
        require(
            actual == expected,
            "tag_retained_edit_decision_disagreement",
        )?;
        out.push(json!({"key":r["key"],"row":row,"retained":true,"batch_evidence":reference(&Path::new(text(r,"run")?).join("batch-result.json"))?}));
    }
    Ok(out)
}
fn final_rows(q: &Value, b: &Value) -> Result<Vec<Value>> {
    let mut out = verify_retained(q)?;
    let audit = view(q, false)?;
    for r in rows(b, "items")? {
        let src = rows(&audit, "objects")?
            .iter()
            .find(|v| v["path"] == r["source"]["path"])
            .ok_or("tag_final_source")?;
        out.push(json!({"key":src["key"],"row":r,"retained":false,"batch_evidence":reference(&Path::new(text(b,"run")?).join("batch-result.json"))?}));
    }
    for r in &mut out {
        let src = rows(&audit, "objects")?
            .iter()
            .find(|v| v["key"] == r["key"])
            .ok_or("tag_final_key")?;
        r["before_tags"] = src["observed_tags"].clone();
        r["cover_before"] = src["cover_before"].clone();
        r["decision"] = src["decision"].clone();
        r["preparation"]=json!({"requested_preset":preset(q)?,"effective_preset":r["row"]["output_quality"]["effective_preset"],"source_format":format_facts(&r["row"]["source_quality"]),"source_container":r["row"]["source_quality"]["input_container"],"final_output":format_facts(&r["row"]["output_quality"]["final_output"]),"ancestry":r["row"]["output_quality"]["ancestry"],"can_restore_information":false,"source_to_output_pcm_equality_required":false,"integrity_domains":"conversion verifies requested format and decode; metadata/cover edit compares converted-input PCM against edited output; finalscan observes final copy"});
        if r["row"]["state"] == "success" {
            let output = PathBuf::from(text(&r["row"]["ready"], "path")?);
            let tools = pinned(&q["tools"])?;
            let ff = Path::new(text(&tools["conversion_ffmpeg"], "path")?);
            r["after_tags"] = json!(huaidj_conversion_core::metadata::read(ff, &output, true)
                .map_err(|e| e.to_string())?);
            r["cover_after"] = cover_observation(&output, &tools)?;
            if r["preparation"]["final_output"]["codec"].is_null() {
                r["preparation"]["final_output"]=r["cover_after"]["source_format"].clone();
            }
            r["preparation"]["measurement_stage"]=json!(measurement_stage(&r["preparation"]["final_output"]));
            if !r["row"]["edit"].is_null() {
                let ep = Path::new(text(&r["row"]["edit"], "run")?).join("edit-result.json");
                let edit = read(&ep)?;
                r["pcm_before_sha256"] = edit["edit"]["pcm_before_sha256"].clone();
                r["pcm_after_sha256"] = edit["edit"]["pcm_after_sha256"].clone();
                r["tag_edit_result"] = reference(&ep)?;
                require(!r["pcm_before_sha256"].is_null() && r["pcm_before_sha256"]==r["pcm_after_sha256"],"tag_edit_pcm_changed")?;
                r["edit_pcm_domain"]=json!({"before":edit["edit"]["source"],"after":edit["edit"]["output"]["path"],"encoding":"pcm_f64le_first_audio_stream","conversion_precedes_edit":true});
            } else {
                r["copy_mode"] = json!(format!("{} prepared copy; no metadata edits; verified finalscan",preset(q)?));
            }
            let pp=Path::new(text(&r["row"]["prepare"],"run")?).join("apply-result.json");
            let prepared=read(&pp)?;
            let converted=&prepared["native_result"]["items"][0]["conversion"];
            r["conversion_output"]=json!({"path":converted["output"]["path"],"sha256":converted["output"]["sha256"]});
            r["preparation_evidence"]=reference(&pp)?;
        }
        // The detailed quality/scanner document stays in the verified batch,
        // bound by its result SHA. Do not reserialize floating measurements
        // into a second independently compared report.
        let row = r["row"].clone();
        r["row"] = json!({"source":row["source"],"state":row["state"],"ready":row["ready"],"prepare":row["prepare"],"edit":row["edit"],"cover":row["cover"],"error":row["error"],"ordinal":row["ordinal"],"object_ref":row["object_ref"]});
    }
    Ok(out)
}
fn format_facts(q: &Value) -> Value {
    json!({"codec":q["codec"],"encoding_family":q["encoding_family"],"sample_rate_hz":q["sample_rate_hz"],"channels":q["channels"],"stored_precision_bits":q["stored_precision_bits"],"decode_status":q["decode_status"],"pcm_status":q["pcm_status"],"scan_status":q["scan_status"]})
}
pub(super) fn control(a: &Args, root: &Path, op: &str) -> Result<Value> {
    let dir = a.path("--run")?;
    let q = load(&dir, a.opt("--session-sha"))?;
    if op == "cancel" {
        let oldroot = Path::new(text(&q, "owned_workdir")?);
        require(root == oldroot, "tag_cancel_owner_scope")?;
        let marker = dir.join("cancel.json");
        if !marker.exists() {
            save(&marker, &json!({"requested":true}))?;
        }
        let mut v = view(&q, false)?;
        v["status"] = json!("cancel_requested");
        return Ok(v);
    }
    let ep = dir.join("execution.json");
    if !ep.exists() {
        if op == "resume" {
            if q["local_inventory"].is_null() && q["playlist_input"].is_null() {
                let mut retry = Args::default();
                retry.0.insert(
                    "--source".into(),
                    serde_json::from_value(q["sources"].clone()).map_err(|e| e.to_string())?,
                );
                if !q["library"].is_null() {
                    retry.0.insert(
                        "--inventory".into(),
                        vec![text(&q["library"], "path")?.into()],
                    );
                    retry.0.insert(
                        "--track-id".into(),
                        serde_json::from_value(q["library_selected"].clone())
                            .map_err(|e| e.to_string())?,
                    );
                }
                return audit(&retry, root);
            }
            require(
                !dir.join("preview-receipt.json").exists(),
                "tag_execute_saved_preview_or_cancel_first",
            )?;
            let mut copied = q;
            let nd = unique_dir(root, "tags-resume-review")?;
            copied["parent"] = reference(&dir.join("tag-session.json"))?;
            copied["review_input"] = Value::Null;
            copied["config_input"]=Value::Null;
            copied["session"] = json!(nd);
            copied["owned_workdir"] = json!(root);
            save(&nd.join("tag-session.json"), &copied)?;
            if !copied["task_head"].is_null(){advance_head(&copied)?;}
            return finish(&nd, view(&copied, false)?);
        }
        require(op == "status", "tag_control_operation")?;
        let mut v = view(&q, false)?;
        v["cancel_requested"] = json!(dir.join("cancel.json").exists());
        if dir.join("preview-receipt.json").exists() {
            v["preview"] = json!(dir);
            v["preview_sha256"] = json!(sha(&dir.join("preview-receipt.json"))?);
        }
        return Ok(v);
    }
    let er = read(&dir.join("execution-receipt.json"))?;
    require(er["result_sha256"] == sha(&ep)?, "tag_execution_changed")?;
    let receipt = read(&dir.join("preview-receipt.json"))?;
    require(
        er["preview_sha256"] == sha(&dir.join("preview-receipt.json"))?
            && er["kind"] == "tag_batch"
            && receipt["tag_session"]["sha256"] == sha(&dir.join("tag-session.json"))?,
        "tag_execution_preview_changed",
    )?;
    let execution = read(&ep)?;
    let run = Path::new(text(&execution, "run")?);
    require(
        json!(run) == receipt["output"] && json!(run) == er["output"],
        "tag_execution_run_changed",
    )?;
    let verified = huaidj_batch_workflow::verify_run(run, text(&execution, "result_sha256")?)?;
    let keys: Vec<String> =
        serde_json::from_value(q["selected_keys"].clone()).map_err(|e| e.to_string())?;
    let held: BTreeSet<String> = rows(&q, "retained")?
        .iter()
        .map(|v| text(v, "key").map(str::to_owned))
        .collect::<Result<_>>()?;
    let active: Vec<_> = keys
        .iter()
        .filter(|k| !held.contains(*k))
        .cloned()
        .collect();
    let expected = batch_request(
        &q,
        Path::new(text(&q, "owned_workdir")?),
        &dir,
        &active,
        &dir.join("tools.json"),
    )?;
    require(
        verified.plan["request"] == expected,
        "tag_saved_result_review_disagreement",
    )?;
    let items = final_rows(&q, &verified.result)?;
    let success = items
        .iter()
        .filter(|v| v["row"]["state"] == "success")
        .count();
    let total = rows(&q, "selected_keys")?.len();
    require(items.len() == total, "tag_final_count")?;
    if op == "resume" {
        require(success < total, "tag_selected_already_completed")?;
        let mut next = q.clone();
        let mut retained = rows(&q, "retained")?.clone();
        for r in rows(&verified.result, "items")?
            .iter()
            .filter(|v| v["state"] == "success")
        {
            let src = rows(&view(&q, false)?, "objects")?
                .iter()
                .find(|v| v["path"] == r["source"]["path"])
                .cloned()
                .ok_or("tag_recovery_source")?;
            retained.push(json!({"key":src["key"],"decision":src["decision"],"source":src["path"],"run":run,"result_sha256":execution["result_sha256"]}));
        }
        next["retained"] = json!(retained);
        next["parent"] = reference(&dir.join("tag-session.json"))?;
        next["recovery_of"] = reference(&dir.join("tag-session.json"))?;
        let keys = serde_json::from_value(q["selected_keys"].clone()).map_err(|e| e.to_string())?;
        return create_preview(next, root, keys);
    }
    require(op == "status", "tag_control_operation")?;
    let mut v = view(&q, false)?;
    v["status"] = json!("verified");
    v["batch_status"] = verified.result["status"].clone();
    let (selected_status, selected_exit) =
        model::selected_status(success, total, text(&verified.result, "status")?)?;
    v["selected_status"] = json!(selected_status);
    v["selected_exit_code"] = json!(selected_exit);
    v["successful"] = json!(success);
    v["selected_count"] = json!(total);
    for object in v["objects"].as_array_mut().ok_or("tag_display_objects")? {
        if let Some(result) = items.iter().find(|r| r["key"] == object["key"]) {
            object["tag_result"] = result.clone();
        }
    }
    v["items"] = json!(items);
    if !q["playlist_input"].is_null(){
        let positions=playlist::positions(&q,rows(&v,"objects")?,&items)?;
        let summary=playlist::summary(&positions,text(&verified.result,"status")?);
        v["playlist_status"]=summary["status"].clone();v["playlist_exit_code"]=summary["exit_code"].clone();
        v["playlist_available_positions"]=summary["available"].clone();v["playlist_positions"]=json!(positions);
    }
    v["run"] = json!(run);
    v["result_sha256"] = execution["result_sha256"].clone();
    v["summary_text"]=json!(format!("已独立回读所选副本：成功 {success}/{total}；当前批处理 {}。逐曲前后标签/封面、PCM 证据及最终扫描保留。原库只读，GUI/设备/听测未运行。",verified.result["status"]));
    let finalpath = dir.join("tag-final-result.json");
    if !finalpath.exists() && q.get("preset").is_some() {
        save(&finalpath, &v)?;
    } else if finalpath.exists() {
        let saved = read(&finalpath)?;
        let (compared,stage_corrections)=if q.get("preset").is_none(){(legacy_final_projection(&v)?,0)}else{saved_measurement_projection(&v,&saved)?};
        if saved != compared {
            let fields = v
                .as_object()
                .ok_or("tag_final_document")?
                .keys()
                .filter(|k| saved[*k] != compared[*k])
                .cloned()
                .collect::<Vec<_>>();
            return Err(format!("tag_saved_final_disagreement:{}", fields.join(",")));
        }
        if stage_corrections>0 {v["prior_saved_measurement_stage_corrected_count"]=json!(stage_corrections);}
    }
    Ok(v)
}
// Re-verify accepted legacy results without rewriting their frozen reports.
fn legacy_final_projection(v: &Value) -> Result<Value> {
    fn item(r: &mut Value) -> Result<()> {
        let m=r.as_object_mut().ok_or("tag_legacy_item")?;
        for k in ["batch_evidence","preparation","edit_pcm_domain","conversion_output","preparation_evidence"] {m.remove(k);}
        if m.contains_key("copy_mode"){m.insert("copy_mode".into(),json!("Original unchanged audio; verified prepared run"));}
        if let Some(c)=m.get_mut("cover_after").and_then(Value::as_object_mut){c.remove("source_format");}
        Ok(())
    }
    let mut old=v.clone();let m=old.as_object_mut().ok_or("tag_legacy_report")?;m.remove("requested_preset");m.remove("selected_keys");
    for r in old["items"].as_array_mut().ok_or("tag_legacy_items")? {item(r)?;}
    for o in old["objects"].as_array_mut().ok_or("tag_legacy_objects")? {
        let m=o.as_object_mut().ok_or("tag_legacy_object")?;m.remove("source_format");m.remove("requested_preset");
        if !o["tag_result"].is_null(){item(&mut o["tag_result"])?;}
    }
    Ok(old)
}
fn saved_measurement_projection(current:&Value,saved:&Value)->Result<(Value,usize)> {
    fn project(item:&mut Value,old:&Value)->bool {
        let p=&item["preparation"];
        if p["measurement_stage"]=="final_copy_probe; batch health incomplete or cancelled; no health pass inferred"
            && old["preparation"]["measurement_stage"]=="final_owned_output_after_optional_tag_edit_and_batch_health"
            && p["final_output"]["scan_status"].is_null() && old["preparation"]["final_output"]["scan_status"].is_null() {
            item["preparation"]["measurement_stage"]=old["preparation"]["measurement_stage"].clone();true
        } else {false}
    }
    // Only project the prior incorrect display sentence for comparison with
    // its frozen report. Every identity, tag, PCM and batch-evidence field
    // remains compared; the returned current report keeps the honest stage.
    let mut prior=current.clone();let mut count=0;
    for (at,item)in prior["items"].as_array_mut().ok_or("tag_stage_items")?.iter_mut().enumerate(){if project(item,&saved["items"][at]){count+=1;}}
    for (at,object)in prior["objects"].as_array_mut().ok_or("tag_stage_objects")?.iter_mut().enumerate(){if !object["tag_result"].is_null(){project(&mut object["tag_result"],&saved["objects"][at]["tag_result"]);}}
    Ok((prior,count))
}
