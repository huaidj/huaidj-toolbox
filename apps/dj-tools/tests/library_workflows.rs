// SPDX-License-Identifier: GPL-3.0-or-later
//! Real shared-core/CLI execution on generated F-drive audio and an owned,
//! synthetic saved catalog. This is not live rekordbox/native GUI acceptance.
use base64::Engine;
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_dj_tools::{Action,Controller,Tool};
use huaidj_library_inventory as inv;
use serde_json::{json,Value};
use std::{fs,path::{Path,PathBuf},sync::atomic::Ordering};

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
fn fact(p:&Path)->Value {ReadOnlyFile::open(p).unwrap().fact()}
fn action(c:&mut Controller,v:Value)->Value {c.perform(serde_json::from_value::<Action>(v).unwrap(),&|_|{}).unwrap()}
fn wave(path:&Path,image:Option<&[u8]>) {
    let pcm=(0..220500u32).flat_map(|n|((0.1*(n as f64*440.0*std::f64::consts::TAU/44100.).sin()*32767.)as i16).to_le_bytes()).collect::<Vec<_>>();
    let mut body=b"WAVEfmt ".to_vec();body.extend(16u32.to_le_bytes());body.extend(1u16.to_le_bytes());body.extend(1u16.to_le_bytes());body.extend(44100u32.to_le_bytes());body.extend(88200u32.to_le_bytes());body.extend(2u16.to_le_bytes());body.extend(16u16.to_le_bytes());
    if let Some(image)=image {
        let mut payload=b"\0image/png\0\x03\0".to_vec();payload.extend(image);
        let mut frame=b"APIC".to_vec();frame.extend((payload.len()as u32).to_be_bytes());frame.extend([0,0]);frame.extend(payload);
        let mut tag=b"ID3\x03\0\0".to_vec();for shift in [21,14,7,0]{tag.push(((frame.len()>>shift)&127)as u8);}tag.extend(frame);
        body.extend(b"id3 ");body.extend((tag.len()as u32).to_le_bytes());body.extend(&tag);if tag.len()%2==1{body.push(0);}
    }
    body.extend(b"data");body.extend((pcm.len()as u32).to_le_bytes());body.extend(pcm);
    let mut bytes=b"RIFF".to_vec();bytes.extend((body.len()as u32).to_le_bytes());bytes.extend(body);fs::write(path,bytes).unwrap();
}
fn fixture()->(Controller,PathBuf,PathBuf,Value,Vec<(PathBuf,Value)>) {
    let root=PathBuf::from(std::env::var("MIXTAPE_TEST_DATA_ROOT").expect("MIXTAPE_TEST_DATA_ROOT must name the owned test root")).join(format!("intelligent-library-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    assert_owned(&root);fs::create_dir_all(root.join("inputs")).unwrap();
    let backend=PathBuf::from(std::env::var("MIXTAPE_TEST_BACKEND").unwrap());assert_eq!(fact(&backend)["sha256"],std::env::var("MIXTAPE_TEST_BACKEND_SHA").unwrap());
    let mut c=Controller::new(Tool::Prepare,backend,root.join("state")).unwrap();action(&mut c,json!({"action":"set_output","path":root.join("outputs")}));
    let image=base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR4nGM4WWSCFTEMLQkA/xVbwfghXwEAAAAASUVORK5CYII=").unwrap();
    let db=root.join("catalog-source/master.db");fs::create_dir_all(db.parent().unwrap().join("share/PIONEER/Artwork")).unwrap();fs::write(&db,b"controlled saved metadata fixture, never opened as a live database").unwrap();
    fs::write(db.parent().unwrap().join("share/PIONEER/Artwork/cover.png"),&image).unwrap();
    let paths=(1..=5).map(|n|root.join(format!("inputs/track-{n}.wav"))).collect::<Vec<_>>();
    for (n,path) in paths.iter().enumerate(){if n!=3 {wave(path,if n==2{Some(&image)}else{None});}}
    // A portable sidecar belongs to this exact audio, but is not embedded.
    let retained_image=root.join("inputs/retained.png");fs::write(&retained_image,&image).unwrap();
    let retained_link=PathBuf::from(format!("{}.cover.json",paths[1].display()));save(&retained_link,&json!({"Schema":"mixtape.audio-artwork-link.v1","AudioFile":"track-2.wav","AudioSha256":fact(&paths[1])["sha256"],"ImageFile":"retained.png","ImageSha256":fact(&retained_image)["sha256"]}));
    let originals=paths.iter().filter(|p|p.exists()).chain([&retained_image,&retained_link]).map(|p|(p.clone(),fact(p)["sha256"].clone())).chain([(db.clone(),fact(&db)["sha256"].clone())]).collect::<Vec<_>>();
    let dir=c.state.join("snapshot");fs::create_dir(&dir).unwrap();let library=dir.join("library");fs::create_dir(&library).unwrap();
    let placements=[("p1","1"),("p1","3"),("p2","1"),("p2","2"),("p2","4"),("outside","5")];
    let catalog=library.join("catalog.json");save(&catalog,&json!({"database_sha256":fact(&db)["sha256"],"tables":{"djmdPlaylist":[{"ID":"p1","Name":"Downtempo 测试","Attribute":0,"ParentID":"root"},{"ID":"p2","Name":"中文 测试","Attribute":0,"ParentID":"root"},{"ID":"outside","Name":"范围外","Attribute":0,"ParentID":"root"},{"ID":"empty","Name":"空歌单","Attribute":0,"ParentID":"root"}],"djmdSongPlaylist":placements.iter().enumerate().map(|(n,(p,id))|json!({"PlaylistID":p,"ContentID":id,"TrackNo":n+1})).collect::<Vec<_>>(),"djmdContent":paths.iter().enumerate().map(|(n,p)|json!({"ID":(n+1).to_string(),"UUID":format!("u{}",n+1),"FolderPath":p,"ImagePath":"/PIONEER/Artwork/cover.png","rb_local_deleted":0})).collect::<Vec<_>>()}}));
    let objects=paths.iter().enumerate().map(|(n,path)|{
        let mut protected=inv::Protected::unknown();protected.title=inv::Observation::known(json!(format!("测试曲目 {} (Original Mix)",n+1)));protected.artist=inv::Observation::known(json!("Fixture Artist"));protected.album=inv::Observation::known(json!("Fixture Album"));protected.manual_rating=inv::Observation::known(json!(4));protected.notes=inv::Observation::known(json!("保留 é Ａ 😀"));
        inv::ObjectInput{object_ref:format!("rb-{}-u{}",n+1,n+1),source_namespace:"controlled_saved_catalog".into(),canonical_file_path:path.to_string_lossy().into_owned(),expected_before:inv::ExpectedBefore{size:None,mtime_ns:None,full_sha256:None,file_identity:None},historical_track_id:Some((n+1).to_string()),historical_uuid:Some(format!("u{}",n+1)),file_tags:inv::Observation::unknown(),library_protected:protected,source_assertions:json!({"original_row":{"ImagePath":"/PIONEER/Artwork/cover.png"}}),quality_observation:inv::Observation::unknown(),scanner_report_sha256:None,uncertainty:vec![]}
    }).collect();
    let input=inv::SnapshotInput{schema:"mixtape.inventory-input.v1".into(),source_kind:inv::SourceKind::HistoricalExport,observed_at:None,version:Some("controlled_full_workflow.1".into()),objects,placements:placements.iter().enumerate().map(|(n,(p,id))|inv::Placement{playlist_ref:(*p).into(),ordinal:n as u64+1,object_refs:vec![format!("rb-{id}-u{id}")],exact_version:inv::Observation::unknown(),state:inv::PlacementState::Present}).collect(),source_assertions:json!({"catalog_sha256":fact(&catalog)["sha256"],"database_sha256":fact(&db)["sha256"]})};
    let raw=serde_json::to_vec(&input).unwrap();let inventory=inv::parse_snapshot(&raw,&inv::hash(&raw),inv::SourceKind::HistoricalExport).unwrap();let ip=library.join("inventory.json");save(&ip,&serde_json::to_value(inventory).unwrap());
    let auto=json!({"schema":"mixtape.rekordbox-auto-session.v1","session":dir,"owned_workdir":c.state,"database":db,"database_sha256":fact(&db)["sha256"],"inventory":{"path":ip,"sha256":fact(&ip)["sha256"]},"catalog_sha256":fact(&catalog)["sha256"],"playlist_id":null,"state_root":c.state});
    let sp=dir.join("rekordbox-session.json");save(&sp,&auto);let init=c.state.join("initial");
    let args=vec!["rekordbox-initialize".into(),"--run".into(),dir.to_string_lossy().into_owned(),"--session-sha".into(),fact(&sp)["sha256"].as_str().unwrap().into(),"--workdir".into(),init.to_string_lossy().into_owned()];
    let (code,initialized)=huaidj_prepare_cli::guided::cli(&args);assert_eq!(code,0,"{initialized}");
    action(&mut c,json!({"action":"bind_library","run":initialized["rekordbox_session"],"session_sha":initialized["rekordbox_session_sha256"]}));
    (c,root,paths[3].clone(),auto,originals)
}
fn unchanged(originals:&[(PathBuf,Value)]){for(p,before)in originals{assert_eq!(&fact(p)["sha256"],before);}}
#[test]
#[ignore="requires exact pinned backend, F-drive output and bundled native media tools"]
fn multi_playlist_scan_smart_completion_and_cold_resume_preserve_audio_and_scope() {
    let(mut c,root,absent,_auto,originals)=fixture();
    let view=action(&mut c,json!({"action":"view_playlists","playlists":["p2","p1"]}));assert_eq!(view["library"]["worklist_scope"]["playlist_ids"],json!(["p1","p2"]));assert_eq!(view["library"]["worklist_scope"]["objects"].as_array().unwrap().len(),4);assert!(!c.state.join("处理记录").exists());
    let quality=action(&mut c,json!({"action":"scan_playlists","playlists":["p1","p2"],"fresh":false}));
    assert_eq!(quality["report"]["source_mode"],"library");assert_eq!(quality["report"]["selected_ids"],json!(["1","2","3","4"]));assert_eq!(quality["report"]["result"]["requested_paths"].as_array().unwrap().len(),4);assert_eq!(quality["report"]["result"]["items"].as_array().unwrap().len(),3);assert_eq!(quality["report"]["result"]["source_access_holds"].as_array().unwrap().len(),1);assert_eq!(quality["report"]["result"]["source_access_holds"][0]["path"],json!(absent));assert_eq!(quality["report"]["result"]["status"],"partial");assert_eq!(quality["report"]["result"]["exit_code"],4);save(&root.join("QUALITY_READBACK.json"),&quality);unchanged(&originals);
    let cached=action(&mut c,json!({"action":"scan_playlists","playlists":["p1","p2"],"fresh":false}));save(&root.join("QUALITY_CACHE_READBACK.json"),&cached);assert_eq!(cached["report"]["result"]["cache_reused"],3);assert_eq!(cached["report"]["result"]["fresh_scanner_batches"],0);
    let scan=action(&mut c,json!({"action":"scan_covers","playlists":["p1","p2"]}));save(&root.join("COVER_SCAN_READBACK.json"),&scan);
    let batch=&scan["report"]["automatic_cover"];assert_eq!(batch["ready"],2);assert_eq!(batch["already_present"],1);assert_eq!(batch["held"],1);assert_eq!(scan["report"]["database_artwork_index"]["ready_images"],4);assert!(scan["report"]["online_batch"].is_null());assert!(!absent.exists());
    assert!(batch["choices"].as_array().unwrap().iter().any(|v|v["object_ref"]=="rb-2-u2"&&v["basis"]=="exact_current_audio_retained_artwork_association"));
    assert!(c.perform(serde_json::from_value(json!({"action":"complete_covers","scan_sha256":"f".repeat(64)})).unwrap(),&|_|{}).is_err());
    let expected=batch["scan_sha256"].as_str().unwrap().to_owned();let cancel=c.cancel.clone();
    let paused=c.perform(serde_json::from_value(json!({"action":"complete_covers","scan_sha256":expected})).unwrap(),&|v|{if v["phase"]=="smart_cover"&&v["message"].as_str().is_some_and(|s|s.contains("2/4")){cancel.store(true,Ordering::SeqCst);}}).unwrap();
    save(&root.join("PAUSED_READBACK.json"),&paused);assert_eq!(paused["report"]["automatic_cover"]["completed"],1);assert_eq!(paused["report"]["automatic_cover"]["ready"],1);assert_eq!(paused["report"]["outputs"].as_array().unwrap().len(),1);unchanged(&originals);
    let backend=c.backend.clone();let state=c.state.clone();drop(c);let mut reopened=Controller::new(Tool::Prepare,backend,state).unwrap();
    let list=action(&mut reopened,json!({"action":"list_recent"}));let row=list["recent"]["entries"].as_array().unwrap().iter().find(|v|v["continuation"]=="smart_cover_completion").unwrap();
    let opened=action(&mut reopened,json!({"action":"open_recent","id":row["id"]}));assert_eq!(opened["library"]["worklist_scope"]["playlist_ids"],json!(["p1","p2"]));assert_eq!(opened["report"]["automatic_cover"]["completed"],1);
    let finished=action(&mut reopened,json!({"action":"continue_recent"}));save(&root.join("COMPLETED_READBACK.json"),&finished);assert_eq!(finished["report"]["automatic_cover"]["completed"],2);assert_eq!(finished["report"]["automatic_cover"]["already_present"],1);assert_eq!(finished["report"]["automatic_cover"]["held"],1);assert_eq!(finished["report"]["automatic_cover"]["ready"],0);
    let outputs=finished["report"]["outputs"].as_array().unwrap();assert_eq!(outputs.len(),2);assert_eq!(outputs[0],paused["report"]["outputs"][0]);
    for output in outputs {let image=huaidj_conversion_core::native::archive_embedded_artwork(Path::new(&std::env::var("MIXTAPE_TEST_FFMPEG").unwrap()),Path::new(output["output"]["path"].as_str().unwrap()),&root).unwrap();assert!(image.is_some());}
    action(&mut reopened,json!({"action":"status"}));unchanged(&originals);assert!(!absent.exists());
    save(&root.join("WORKFLOW_PROOF.json"),&json!({"status":"PASS","source":"generated_controlled_audio_and_saved_catalog","multi_playlist_unique_tracks":4,"playlist_positions":5,"quality_readable_measured":3,"quality_missing_held_unmeasured":1,"quality_second_scan_cache_reused":3,"quality_second_scan_fresh_batches":0,"completed_copies":2,"sidecar_only_correctly_embedded_into_new_copy":true,"already_embedded_skipped":1,"missing_audio_held":1,"no_encrypted_original_present_or_needed":true,"cold_resume_preserves_completed_output":true,"original_hashes_unchanged":true,"network_requests":0,"native_GUI":"NOT_RUN","live_rekordbox":"NOT_RUN","actual_windows_explorer_display":"NOT_RUN"}));
    println!("WORKFLOW_PROOF={}",root.join("WORKFLOW_PROOF.json").display());
}
