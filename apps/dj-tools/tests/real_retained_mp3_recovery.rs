// SPDX-License-Identifier: GPL-3.0-or-later
//! Actual authorized playlist-derived MP3s, with an owned metadata fixture.
//! No original encrypted files, live rekordbox database or GUI are opened.
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_dj_tools::{Action,Controller,Tool};
use huaidj_library_inventory as inv;
use serde_json::{json,Value};
use std::{fs,path::{Path,PathBuf},time::{SystemTime,UNIX_EPOCH}};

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

fn save(p:&Path,v:&Value){fs::write(p,serde_json::to_vec_pretty(v).unwrap()).unwrap();}
fn fact(p:&Path)->Value{ReadOnlyFile::open(p).unwrap().fact()}
fn action(c:&mut Controller,v:Value)->Value{c.perform(serde_json::from_value::<Action>(v).unwrap(),&|_|{}).unwrap()}
fn chapters(backend:&Path,audio:&Path)->Value {
    let mut command=std::process::Command::new(backend.parent().unwrap().join("tools/scan/ffprobe.exe"));
    command.args(["-v","error","-show_chapters","-of","json"]).arg(audio).stdin(std::process::Stdio::null());
    #[cfg(windows)] {use std::os::windows::process::CommandExt;command.creation_flags(0x08000000);}
    let result=command.output().unwrap();assert!(result.status.success());
    serde_json::from_slice::<Value>(&result.stdout).unwrap()["chapters"].clone()
}
#[test]
#[ignore="requires pinned real MP3 manifest, backend and F-drive test output"]
fn only_failed_real_mp3_is_retried_with_current_tags() {
    let manifest=PathBuf::from(std::env::var("MIXTAPE_REAL_MP3_INPUTS").unwrap());
    assert_eq!(fact(&manifest)["sha256"],std::env::var("MIXTAPE_REAL_MP3_INPUTS_SHA").unwrap());
    let inputs:Value=serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();assert_eq!(inputs["schema"],"mixtape.real-retained-mp3-test-inputs.v1");
    let all=inputs["items"].as_array().unwrap();assert_eq!(all.len(),13);let rows=vec![all[2].clone()];assert!(rows[0]["path"].as_str().unwrap().ends_with("LÜCY - 电线杆上的鸟.mp3"));
    let root=PathBuf::from(std::env::var("MIXTAPE_TEST_DATA_ROOT").unwrap()).join(format!("real-retained-mp3-recovery-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    assert_owned(&root);fs::create_dir_all(&root).unwrap();
    let backend=PathBuf::from(std::env::var("MIXTAPE_TEST_BACKEND").unwrap());assert_eq!(fact(&backend)["sha256"],std::env::var("MIXTAPE_TEST_BACKEND_SHA").unwrap());
    let mut originals=vec![];
    for row in &rows {
        assert!(Path::new(row["path"].as_str().unwrap()).extension().is_some_and(|s|s.eq_ignore_ascii_case("mp3")));
        for object in [row,&row["retained_link"],&row["retained_image"]] {
            let path=PathBuf::from(object["path"].as_str().unwrap());assert_eq!(fact(&path)["sha256"],object["sha256"]);originals.push((path,object["sha256"].clone()));
        }
    }
    let mut c=Controller::new(Tool::Prepare,backend,root.join("state")).unwrap();action(&mut c,json!({"action":"set_output","path":root.join("outputs")}));
    let dir=c.state.join("snapshot");let lib=dir.join("library");fs::create_dir_all(&lib).unwrap();
    let db=root.join("owned-metadata-fixture.db");fs::write(&db,b"saved catalog fixture, not a live rekordbox database").unwrap();originals.push((db.clone(),fact(&db)["sha256"].clone()));
    let placements=rows.iter().enumerate().map(|(n,_)|(if n<7{"part-a"}else{"part-b"},(n+1).to_string())).chain([("part-b","1".into())]).collect::<Vec<_>>();
    let cp=lib.join("catalog.json");save(&cp,&json!({"database_sha256":fact(&db)["sha256"],"tables":{"djmdPlaylist":[{"ID":"part-a","Name":"本地 MP3 样本 A","Attribute":0,"ParentID":"root"},{"ID":"part-b","Name":"本地 MP3 样本 B","Attribute":0,"ParentID":"root"}],"djmdSongPlaylist":placements.iter().enumerate().map(|(n,(p,id))|json!({"PlaylistID":p,"ContentID":id,"TrackNo":n+1})).collect::<Vec<_>>(),"djmdContent":rows.iter().enumerate().map(|(n,row)|json!({"ID":(n+1).to_string(),"UUID":format!("real-mp3-{}",n+1),"FolderPath":row["path"],"ImagePath":null,"rb_local_deleted":0})).collect::<Vec<_>>()}}));
    let objects=rows.iter().enumerate().map(|(n,row)|{
        let mut protected=inv::Protected::unknown();protected.title=inv::Observation::known(row["tags"]["title"].clone());protected.artist=inv::Observation::known(row["tags"]["artist"].clone());protected.album=inv::Observation::known(row["tags"]["album"].clone());
        inv::ObjectInput{object_ref:format!("local-real-mp3-{}",n+1),source_namespace:"authorized_playlist_derived_mp3_test".into(),canonical_file_path:row["path"].as_str().unwrap().into(),expected_before:inv::ExpectedBefore{size:None,mtime_ns:None,full_sha256:Some(row["sha256"].as_str().unwrap().into()),file_identity:None},historical_track_id:Some((n+1).to_string()),historical_uuid:Some(format!("real-mp3-{}",n+1)),file_tags:inv::Observation::unknown(),library_protected:protected,source_assertions:json!({"original_row":{"ImagePath":null}}),quality_observation:inv::Observation::unknown(),scanner_report_sha256:None,uncertainty:vec![]}
    }).collect();
    let q=inv::SnapshotInput{schema:"mixtape.inventory-input.v1".into(),source_kind:inv::SourceKind::HistoricalExport,observed_at:None,version:Some("real_retained_mp3_fixture.1".into()),objects,placements:placements.iter().enumerate().map(|(n,(p,id))|inv::Placement{playlist_ref:(*p).into(),ordinal:n as u64+1,object_refs:vec![format!("local-real-mp3-{id}")],exact_version:inv::Observation::unknown(),state:inv::PlacementState::Present}).collect(),source_assertions:json!({"catalog_sha256":fact(&cp)["sha256"],"database_sha256":fact(&db)["sha256"]})};
    let raw=serde_json::to_vec(&q).unwrap();let inventory=inv::parse_snapshot(&raw,&inv::hash(&raw),inv::SourceKind::HistoricalExport).unwrap();let ip=lib.join("inventory.json");save(&ip,&serde_json::to_value(inventory).unwrap());
    let sp=dir.join("rekordbox-session.json");save(&sp,&json!({"schema":"mixtape.rekordbox-auto-session.v1","session":dir,"owned_workdir":c.state,"database":db,"database_sha256":fact(&db)["sha256"],"inventory":{"path":ip,"sha256":fact(&ip)["sha256"]},"catalog_sha256":fact(&cp)["sha256"],"playlist_id":null,"state_root":c.state}));
    let (code,initial)=huaidj_prepare_cli::guided::cli(&["rekordbox-initialize".into(),"--run".into(),dir.to_string_lossy().into_owned(),"--session-sha".into(),fact(&sp)["sha256"].as_str().unwrap().into(),"--workdir".into(),c.state.join("initial").to_string_lossy().into_owned()]);assert_eq!(code,0,"{initial}");
    action(&mut c,json!({"action":"bind_library","run":initial["rekordbox_session"],"session_sha":initial["rekordbox_session_sha256"]}));
    let scanned=action(&mut c,json!({"action":"scan_covers","playlists":["part-a","part-b"]}));save(&root.join("COVER_SCAN.json"),&scanned);
    let b=&scanned["report"]["automatic_cover"];assert_eq!(b["ready"],1);assert_eq!(b["already_present"],0);assert_eq!(b["held"],0);assert!(scanned["report"]["online_batch"].is_null());assert!(b["choices"].as_array().unwrap().iter().all(|v|v["basis"]=="exact_current_audio_retained_artwork_association"));
    let done=action(&mut c,json!({"action":"complete_covers","scan_sha256":b["scan_sha256"]}));save(&root.join("COMPLETED_READBACK.json"),&done);
    assert_eq!(done["report"]["automatic_cover"]["completed"],1);assert_eq!(done["report"]["automatic_cover"]["held"],0);assert_eq!(done["report"]["outputs"].as_array().unwrap().len(),1);
    let before_chapters=chapters(&c.backend,Path::new(rows[0]["path"].as_str().unwrap()));
    assert_eq!(before_chapters.as_array().unwrap().len(),2);
    let after_chapters=chapters(&c.backend,Path::new(done["report"]["outputs"][0]["output"]["path"].as_str().unwrap()));
    assert_eq!(before_chapters,after_chapters,"metadata-only cover writing must preserve MP3 chapter times and titles");
    for (p,sha) in originals{assert_eq!(fact(&p)["sha256"],sha);}
    save(&root.join("RECOVERY_PROOF.json"),&json!({"status":"PASS","real_audio_inputs":1,"source_playlist":"18479322668","input_type":"already_converted_mp3_with_sha_bound_sidecars","original_ncm_opened":false,"new_mp3_copies":1,"original_audio_sidecars_images_unchanged":true,"multi_playlist_positions":2,"unique_audio":1,"network_requests":0,"live_rekordbox":"NOT_RUN","native_GUI":"NOT_RUN","actual_application_display":"NOT_RUN","independent_pcm_image_tag_readback":"PENDING"}));
    println!("RECOVERY_PROOF={}",root.join("RECOVERY_PROOF.json").display());
}
