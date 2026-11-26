//! Real shared-core executions on disposable F-drive samples, never a GUI.
use huaidj_dj_tools::{Action, Controller, Tool};
use serde_json::Value;
use std::{fs, path::PathBuf, sync::atomic::Ordering};
/// Guard for the ignored re-verification tests: whatever root they are pointed
/// at must be an owned test-data root declared through `MIXTAPE_TEST_DATA_ROOT`
/// (example: `D:/mixtape-tests`), never an undeclared drive root.
fn assert_owned(path: &std::path::Path) {
    let root = std::env::var("MIXTAPE_TEST_DATA_ROOT")
        .unwrap_or_else(|_| panic!(
            "MIXTAPE_TEST_DATA_ROOT must be set to the owned test-data root this ignored re-verification test may write into (example: D:\\mixtape-tests)"
        ));
    let norm = |s: &str| s.to_ascii_uppercase().replace('/', "\\");
    let mut root_norm = norm(&root);
    if !root_norm.ends_with('\\') {
        root_norm.push('\\');
    }
    assert!(
        norm(&path.to_string_lossy()).starts_with(&root_norm),
        "{} must stay under MIXTAPE_TEST_DATA_ROOT ({root})",
        path.display()
    );
}

#[test]
#[ignore = "requires pinned authenticated HTTPS cache fixture on F; no new network"]
fn online_cover_without_any_original_saves_review_and_detects_drift() {
    let path=PathBuf::from(std::env::var("MIXTAPE_ONLINE_FIXTURE").expect("MIXTAPE_ONLINE_FIXTURE must name the owned fixture JSON"));
    let fixture:Value=serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let root=PathBuf::from(fixture["state"].as_str().unwrap());assert_owned(&root);
    let backend=PathBuf::from(std::env::var("MIXTAPE_TEST_BACKEND").unwrap());
    assert_eq!(huaidj_audio_prepare::ReadOnlyFile::open(&backend).unwrap().fact()["sha256"],std::env::var("MIXTAPE_TEST_BACKEND_SHA").unwrap());
    let missing=PathBuf::from(fixture["missing_audio"].as_str().unwrap());assert!(!missing.exists());
    let mut c=Controller::new(Tool::Prepare,backend,root.clone()).unwrap();c.last=Some(fixture["report"].clone());
    fs::write(root.join("ONLINE_INITIAL_VIEW.json"),serde_json::to_vec_pretty(&c.snapshot()).unwrap()).unwrap();
    let object=fixture["object_ref"].as_str().unwrap();
    assert!(c.perform(Action::SearchCover{object_ref:"out-of-scope".into()},&|_|{}).is_err());
    c.perform(Action::SearchCover{object_ref:object.into()},&|_|{}).unwrap();
    let report=c.last.as_ref().unwrap();assert_eq!(report["online_search"]["online_cover"]["network_requests"],0);assert_eq!(report["online_search"]["audio_read_attempts"],0);
    assert_eq!(report["local_index"]["ready_images"],1);assert!(!missing.exists());
    fs::write(root.join("ONLINE_SEARCH_VIEW.json"),serde_json::to_vec_pretty(&c.snapshot()).unwrap()).unwrap();
    c.perform(Action::PreviewCover{object_ref:object.into(),candidate:0},&|_|{}).unwrap();
    fs::write(root.join("ONLINE_IMAGE_VIEW.json"),serde_json::to_vec_pretty(&c.snapshot()).unwrap()).unwrap();
    let id=c.image_preview.as_ref().unwrap()["request_id"].as_str().unwrap().to_owned();
    let saved=c.perform(Action::ReviewCover{request_id:id},&|_|{}).unwrap();
    assert_eq!(saved["report"]["cover_preparation"],"artwork_saved");assert!(!missing.exists());assert!(saved["report"].get("outputs").is_none());
    fs::write(root.join("ONLINE_CONFIRMED_VIEW.json"),serde_json::to_vec_pretty(&saved).unwrap()).unwrap();
    c.perform(Action::Status{},&|_|{}).unwrap();
    let confirmation=PathBuf::from(c.last.as_ref().unwrap()["confirmed_artwork"]["path"].as_str().unwrap());
    let data:Value=serde_json::from_slice(&fs::read(&confirmation).unwrap()).unwrap();assert_eq!(data["manual_review_only"],true);assert_eq!(data["verified_identifier"],false);assert_eq!(data["rb_write"],false);
    fs::write(confirmation,b"changed").unwrap();assert!(c.perform(Action::Status{},&|_|{}).is_err());
    fs::write(root.join("ONLINE_BRIDGE_READBACK.json"),serde_json::to_vec_pretty(&serde_json::json!({"status":"PASS","metadata_fixture_not_recording_identity":true,"no_original_or_audio_file":true,"authenticated_provider_cache_reused":true,"new_network_requests":0,"manual_image_confirmation_saved":true,"confirmation_drift_held":true,"source_write":false,"rb_write":false,"native_GUI":"NOT_RUN"})).unwrap()).unwrap();
}
fn setup(name: &str) -> (Controller, PathBuf) {
    let root = PathBuf::from(
        std::env::var("MIXTAPE_TEST_DATA_ROOT").expect("MIXTAPE_TEST_DATA_ROOT must name the owned data root"),
    )
    .join(format!(
        "{}-{}-{}",
        name,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    assert_owned(&root);
    fs::create_dir_all(&root).unwrap();
    let backend =
        PathBuf::from(std::env::var("MIXTAPE_TEST_BACKEND").expect("pinned backend required"));
    let pin = huaidj_audio_prepare::ReadOnlyFile::open(&backend).unwrap();
    assert_eq!(
        pin.fact()["sha256"],
        std::env::var("MIXTAPE_TEST_BACKEND_SHA").unwrap()
    );
    let source = root.join("sample.wav");
    let pcm = (0..4410u32)
        .flat_map(|n| {
            let sample =
                (0.1 * (n as f64 * 440.0 * std::f64::consts::TAU / 44100.0).sin() * 32767.0) as i16;
            sample.to_le_bytes()
        })
        .collect::<Vec<_>>();
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + pcm.len() as u32).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(44100u32.to_le_bytes());
    bytes.extend(88200u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend((pcm.len() as u32).to_le_bytes());
    bytes.extend(pcm);
    fs::write(&source, bytes).unwrap();
    let mut controller = Controller::new(Tool::Prepare, backend, root.join("state")).unwrap();
    controller
        .perform(
            Action::AddFiles {
                paths: vec![source.clone()],
            },
            &|_| {},
        )
        .unwrap();
    controller
        .perform(
            Action::SetOutput {
                path: root.join("outputs"),
            },
            &|_| {},
        )
        .unwrap();
    (controller, source)
}
fn audio_outputs(root: &std::path::Path) -> Vec<PathBuf> {
    let mut files = vec![];
    if !root.exists() {
        return files;
    }
    for item in fs::read_dir(root).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            files.extend(audio_outputs(&path));
        } else if path.extension().is_some_and(|x| x == "wav")
            && path.components().any(|c| c.as_os_str() == "audio-run")
        {
            files.push(path);
        }
    }
    files
}
#[test]
#[ignore = "requires exact pinned backend and disposable F data root"]
fn original_copy_and_status_use_real_backend() {
    let (mut c, source) = setup("copy");
    let before = fs::read(&source).unwrap();
    let result = c
        .perform(
            Action::Convert {
                selected: vec![0],
                preset: "Original".into(),
                sample_rate: None,
                device: None,
            },
            &|_| {},
        )
        .unwrap();
    assert_eq!(result["report"]["adapter_task"], "convert");
    assert_eq!(result["report"]["status"], "completed");
    assert_eq!(result["report"]["result"]["summary"]["success"], 1);
    assert_eq!(result["report"]["result"]["summary"]["failed"], 0);
    let outputs = audio_outputs(&c.output);
    assert_eq!(outputs.len(), 1);
    let exports=result["report"]["outputs"].as_array().unwrap();assert_eq!(exports.len(),1);let exported=PathBuf::from(exports[0]["output"]["path"].as_str().unwrap());assert_eq!(exported.parent().unwrap().file_name().unwrap(),"转换好的音乐");assert_eq!(fs::read(&exported).unwrap(),before);
    assert_eq!(fs::read(&outputs[0]).unwrap(), before);
    assert_eq!(fs::read(&source).unwrap(), before);
    let result = c.perform(Action::Status {}, &|_| {}).unwrap();
    assert_eq!(result["production_writer"], false);
    assert_eq!(result["report"]["outputs"].as_array().unwrap().len(),1);
    let mut changed=fs::read(&exported).unwrap();*changed.last_mut().unwrap()^=1;fs::write(&exported,&changed).unwrap();assert!(c.perform(Action::Status{},&|_|{}).is_err());assert_eq!(fs::read(&source).unwrap(),before);assert_eq!(fs::read(&exported).unwrap(),changed);
    let record = c.state.parent().unwrap().join("TEST_READBACK.json");
    fs::write(record, serde_json::to_vec_pretty(&result).unwrap()).unwrap();
}
#[test]
#[ignore = "requires exact pinned backend and disposable F data root"]
fn cancel_before_apply_never_generates_audio() {
    let (mut c, source) = setup("cancel");
    let before = fs::read(&source).unwrap();
    let cancel = c.cancel.clone();
    let result = c
        .perform(
            Action::Convert {
                selected: vec![0],
                preset: "Wav24".into(),
                sample_rate: None,
                device: None,
            },
            &|e: Value| {
                if e["phase"] == "preparing" {
                    cancel.store(true, Ordering::SeqCst);
                }
            },
        )
        .unwrap();
    assert_eq!(result["report"]["status"], "cancelled_before_apply");
    assert!(audio_outputs(&c.output).is_empty());
    assert_eq!(fs::read(&source).unwrap(), before);
    let record = c.state.parent().unwrap().join("TEST_READBACK.json");
    fs::write(record, serde_json::to_vec_pretty(&result).unwrap()).unwrap();
}
#[test]
#[ignore = "requires exact pinned backend and disposable F data root"]
fn changed_source_cannot_reuse_pinned_preview() {
    let (mut c, source) = setup("changed");
    let before = fs::read(&source).unwrap();
    let altered = source.clone();
    let mutated = std::sync::atomic::AtomicBool::new(false);
    let result = c.perform(
        Action::Convert {
            selected: vec![0],
            preset: "Original".into(),
            sample_rate: None,
            device: None,
        },
        &|e: Value| {
            if e["phase"] == "running" && e["message"] == "正在转换并检查新副本" {
                let mut bytes = fs::read(&altered).unwrap();
                *bytes.last_mut().unwrap() ^= 1;
                fs::write(&altered, bytes).unwrap();
                mutated.store(true, Ordering::SeqCst);
            }
        },
    );
    assert!(
        mutated.load(Ordering::SeqCst),
        "test must reach the source drift boundary"
    );
    assert!(audio_outputs(&c.output).is_empty());
    if let Ok(view) = &result {
        assert_ne!(view["report"]["status"], "completed");
    }
    fs::write(&source, before).unwrap();
    let record = c.state.parent().unwrap().join("TEST_READBACK.json");
    fs::write(
        record,
        serde_json::to_vec_pretty(&serde_json::json!({"result":result,"stale_source_held":true}))
            .unwrap(),
    )
    .unwrap();
}

fn cover_setup(name: &str) -> (Controller, PathBuf, PathBuf) {
    let (mut c, source) = setup(name);
    let root = c.state.parent().unwrap().to_owned();
    if let Ok(p) = std::env::var("MIXTAPE_TEST_WAV") {
        let sample=PathBuf::from(p);assert_owned(&sample);fs::copy(sample,&source).unwrap();
    }
    let template:Value=serde_json::from_slice(&fs::read(c.backend.parent().unwrap().join("tool-template.json")).unwrap()).unwrap();
    let ffmpeg=c.backend.parent().unwrap().join(template["conversion_ffmpeg"]["path"].as_str().unwrap());
    let tagged=root.join("tagged.wav");let mut cmd=std::process::Command::new(ffmpeg);
    cmd.args(["-v","error","-i",source.to_str().unwrap(),"-c:a","copy","-metadata","title=受控封面样本","-metadata","artist=DJ 测试","-metadata","comment=原备注保持",tagged.to_str().unwrap()]);
    #[cfg(windows)] { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); }
    let r=cmd.output().unwrap();assert!(r.status.success(),"{}",String::from_utf8_lossy(&r.stderr));fs::rename(tagged,&source).unwrap();
    let initial = root.join("initial-tags");
    let mut cmd = std::process::Command::new(&c.backend);
    cmd.args(["guided", "tag-audit", "--workdir", initial.to_str().unwrap(), "--source", source.to_str().unwrap(), "--json"]);
    #[cfg(windows)] { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); }
    let result = cmd.output().unwrap();
    assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stdout));
    let audit:Value=serde_json::from_slice(&result.stdout).unwrap();
    let row=&audit["objects"][0];
    let inventory=PathBuf::from(audit["session"].as_str().unwrap()).join("observed/inventory.json");
    let original=PathBuf::from(std::env::var("MIXTAPE_TEST_ARTWORK").expect("actual pinned local F image required"));
    assert_owned(&original);
    let art=c.state.join("confirmed-source-image.jpg");fs::copy(original,&art).unwrap();
    let art_pin=huaidj_audio_prepare::ReadOnlyFile::open(&art).unwrap();
    let object_ref=row["key"].as_str().unwrap();
    let candidate=serde_json::json!({"state":"review_required","candidate":{"kind":"existing_snapshot_record_artwork","source_audio_sha256":row["source_sha256"]},"image":{"path":art,"sha256":art_pin.fact()["sha256"]}});
    // Synthetic metadata association over a real disposable WAV and image;
    // production database discovery was separately tested, never written here.
    c.last=Some(serde_json::json!({"adapter_task":"cover","adapter_playlist_id":null,"inventory":inventory,"objects":[{"object_ref":object_ref,"path":source,"title":"受控封面样本","track_id":null,"uuid":null,"history":{"excluded":false,"audio_snapshot_sha256":row["source_sha256"]}}],"local_index":{"entries":[{"object_ref":object_ref,"candidates":[candidate]}]}}));
    c.perform(Action::PreviewCover{object_ref:object_ref.into(),candidate:0},&|_|{}).unwrap();
    fs::write(root.join("IMAGE_VIEW.json"),serde_json::to_vec_pretty(&c.snapshot()).unwrap()).unwrap();
    (c,source,art)
}
fn prepare_cover(c: &mut Controller) -> Value {
    let request_id=c.image_preview.as_ref().unwrap()["request_id"].as_str().unwrap().to_owned();
    c.perform(Action::ReviewCover{request_id},&|_|{}).unwrap()
}
#[test]
#[ignore = "requires pinned backend, real F artwork and disposable F data root"]
fn cover_copy_keeps_wav_and_pcm_and_only_writes_new_outputs() {
    let (mut c,source,_art)=cover_setup("cover-copy");let before=fs::read(&source).unwrap();
    let preview=prepare_cover(&mut c);assert_eq!(preview["report"]["cover_preparation"],"preview");assert!(audio_outputs(&c.output).is_empty());fs::write(c.state.parent().unwrap().join("PREVIEW_VIEW.json"),serde_json::to_vec_pretty(&preview).unwrap()).unwrap();
    let digest=preview["report"]["preview_sha256"].as_str().unwrap().to_owned();
    let result=c.perform(Action::ApplyCover{preview_sha256:digest.clone()},&|_|{}).unwrap();
    let report=&result["report"];assert_eq!(report["successful"],1);assert_eq!(report["outputs"].as_array().unwrap().len(),1);
    let output=PathBuf::from(report["outputs"][0]["output"]["path"].as_str().unwrap());assert_eq!(output.extension().unwrap(),"wav");assert_eq!(output.file_name().unwrap(),"0001 sample.wav");assert_eq!(output.parent().unwrap().file_name().unwrap(),"补全封面的音乐");
    let item=&report["items"][0];assert!(item["pcm_before_sha256"].is_string());assert_eq!(item["pcm_before_sha256"],item["pcm_after_sha256"]);assert_eq!(item["before_tags"],item["after_tags"]);assert_eq!(item["after_tags"]["title"],"受控封面样本");assert_eq!(item["after_tags"]["comment"],"原备注保持");assert_eq!(item["cover_after"]["embedded_picture_streams"].as_array().unwrap().len(),1);assert_eq!(report["outputs"][0]["quality"]["decode_status"],"completed");
    assert_eq!(fs::read(&source).unwrap(),before);assert_eq!(report["outputs"][0]["software_cover_display_verified"],false);
    assert!(c.perform(Action::ApplyCover{preview_sha256:digest},&|_|{}).is_err());
    let status=c.perform(Action::Status{},&|_|{}).unwrap();assert_eq!(status["report"]["outputs"].as_array().unwrap().len(),1);
    let retained=&report["outputs"][0]["retained_artwork"];assert!(retained["picture_sha256"].is_string());let picture=PathBuf::from(retained["picture"].as_str().unwrap());let original_picture=fs::read(&picture).unwrap();let mut changed=original_picture.clone();*changed.last_mut().unwrap()^=1;fs::write(&picture,&changed).unwrap();assert!(c.perform(Action::Status{},&|_|{}).is_err());assert_eq!(fs::read(&source).unwrap(),before);fs::write(picture,original_picture).unwrap();
    fs::write(c.state.parent().unwrap().join("TEST_READBACK.json"),serde_json::to_vec_pretty(&result).unwrap()).unwrap();
}
#[test]
#[ignore = "requires pinned backend, real F artwork and disposable F data root"]
fn cover_changed_image_and_excluded_source_are_held_before_copy() {
    let (mut c,source,art)=cover_setup("cover-image-drift");let before=fs::read(&source).unwrap();let request_id=c.image_preview.as_ref().unwrap()["request_id"].as_str().unwrap().to_owned();
    let mut bytes=fs::read(&art).unwrap();*bytes.last_mut().unwrap()^=1;fs::write(&art,bytes).unwrap();assert!(c.perform(Action::ReviewCover{request_id},&|_|{}).is_err());assert!(audio_outputs(&c.output).is_empty());assert_eq!(fs::read(source).unwrap(),before);
    let (mut excluded,_,_)=cover_setup("cover-excluded");excluded.last.as_mut().unwrap()["objects"][0]["history"]["excluded"]=serde_json::json!(true);assert!(prepare_cover_result(&mut excluded).is_err());assert!(audio_outputs(&excluded.output).is_empty());
}
fn prepare_cover_result(c: &mut Controller) -> Result<Value,String> {
    let request_id=c.image_preview.as_ref().unwrap()["request_id"].as_str().unwrap().to_owned();c.perform(Action::ReviewCover{request_id},&|_|{})
}
#[test]
#[ignore = "requires pinned backend, real F artwork and disposable F data root"]
fn cover_changed_source_after_preview_and_cancel_cannot_write() {
    let (mut c,source,_)=cover_setup("cover-audio-drift");let before=fs::read(&source).unwrap();let preview=prepare_cover(&mut c);let digest=preview["report"]["preview_sha256"].as_str().unwrap().to_owned();
    let mut bytes=before.clone();*bytes.last_mut().unwrap()^=1;fs::write(&source,&bytes).unwrap();assert!(c.perform(Action::ApplyCover{preview_sha256:digest},&|_|{}).is_err());assert!(audio_outputs(&c.output).is_empty());assert_eq!(fs::read(&source).unwrap(),bytes);
    let (mut cancelled,_,_)=cover_setup("cover-cancel");let preview=prepare_cover(&mut cancelled);let digest=preview["report"]["preview_sha256"].as_str().unwrap().to_owned();cancelled.cancel.store(true,Ordering::SeqCst);let result=cancelled.perform(Action::ApplyCover{preview_sha256:digest},&|_|{}).unwrap();assert_eq!(result["report"]["status"],"cancelled_before_apply");assert!(audio_outputs(&cancelled.output).is_empty());
}
