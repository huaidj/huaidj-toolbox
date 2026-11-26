// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit, owned real-file test of the online candidate selection/copy path.
//! It does not open a live database, fetch a new image or test local-source priority.
use super::*;
use std::{fs,path::PathBuf};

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

fn checked_json(fact:&Value)->Value {
    let path=Path::new(fact["path"].as_str().unwrap());
    let pin=ReadOnlyFile::open(path).unwrap();
    assert_eq!(pin.fact()["sha256"],fact["sha256"]);
    let value=serde_json::from_slice(&pin.raw_limit(32*1024*1024).unwrap()).unwrap();
    pin.check().unwrap();value
}
fn save_new(path:&Path,value:&Value) {
    use std::io::Write;
    let mut file=fs::OpenOptions::new().write(true).create_new(true).open(path).unwrap();
    file.write_all(&serde_json::to_vec_pretty(value).unwrap()).unwrap();file.sync_all().unwrap();
}

#[test]
#[ignore="requires pinned real MP3 and authenticated offline provider fixtures on F"]
fn real_online_duration_drives_two_automatic_copies_without_original_ncm() {
    let input=PathBuf::from(std::env::var("MIXTAPE_SMART_ONLINE_INPUTS").unwrap());
    let pin=ReadOnlyFile::open(&input).unwrap();assert_eq!(pin.fact()["sha256"],std::env::var("MIXTAPE_SMART_ONLINE_INPUTS_SHA").unwrap());
    let fixture:Value=serde_json::from_slice(&pin.raw_limit(1024*1024).unwrap()).unwrap();
    assert_eq!(fixture["schema"],"mixtape.smart-online-duration-test-inputs.v1");
    let state=PathBuf::from(fixture["state"].as_str().unwrap());
    let output=PathBuf::from(std::env::var("MIXTAPE_SMART_ONLINE_OUTPUT").unwrap());
    assert_owned(&state);assert_owned(&output);assert!(!output.exists());
    fs::create_dir_all(&output).unwrap();
    let backend=PathBuf::from(std::env::var("MIXTAPE_TEST_BACKEND").unwrap());
    assert_eq!(ReadOnlyFile::open(&backend).unwrap().fact()["sha256"],std::env::var("MIXTAPE_TEST_BACKEND_SHA").unwrap());
    let mut report=checked_json(&fixture["metadata"]);
    let cases=fixture["cases"].as_array().unwrap();assert_eq!(cases.len(),2);
    let references=cases.iter().map(|v|v["object_ref"].as_str().unwrap()).collect::<BTreeSet<_>>();assert_eq!(references.len(),2);
    let objects=rows(&report,"objects").unwrap().iter().filter(|r|references.contains(r["object_ref"].as_str().unwrap())).cloned().collect::<Vec<_>>();assert_eq!(objects.len(),2);
    let mut originals=vec![];let mut entries=vec![];
    for row in &objects {
        assert!(row["history"]["audio_snapshot_sha256"].is_null());assert!(row["history"]["raw_metadata"]["seconds"].is_null());
        let source=ReadOnlyFile::open(Path::new(row["path"].as_str().unwrap())).unwrap();assert_eq!(Path::new(row["path"].as_str().unwrap()).extension().unwrap(),"mp3");
        originals.push(source.fact());
        let case=cases.iter().find(|v|v["object_ref"]==row["object_ref"]).unwrap();
        let result=checked_json(&case["result"]);let online=&result["online_cover"];
        assert_eq!(result["duration_observation"]["state"],"available");assert_eq!(result["duration_observation"]["source"]["sha256"],source.fact()["sha256"]);
        assert_eq!(online["network_requests"],0);
        let result_dir=Path::new(result["session"].as_str().unwrap());
        let stored=huaidj_identity_cover::online_cover::verify_saved(&state,result_dir,result["online_result_sha256"].as_str().unwrap()).unwrap();
        let matches=stored["candidates"].as_array().unwrap().iter().filter(|v|v["state"]=="review_required"&&v["image"]["sha256"]==case["expected_image_sha256"]).collect::<Vec<_>>();assert_eq!(matches.len(),1);
        let candidate=matches[0];assert_eq!(candidate["metadata_support"],"strong");
        entries.push(json!({"object_ref":row["object_ref"],"candidates":[{"state":"review_required","image":candidate["image"],"candidate":candidate,
            "online_source":{"root":state,"session":result_dir,"object_ref":row["object_ref"],"result_sha256":result["online_result_sha256"],"request_sha256":result["online_request_sha256"],"duration_observation":result["duration_observation"]}}]}));
        source.check().unwrap();
    }
    let inventory=ReadOnlyFile::open(Path::new(report["inventory"].as_str().unwrap())).unwrap();
    let iv:Value=serde_json::from_slice(&inventory.raw_limit(32*1024*1024).unwrap()).unwrap();
    let database_sha=iv["source_assertions"]["database_sha256"].clone();assert!(sha(&database_sha));
    report["objects"]=json!(objects);report["adapter_task"]=json!("cover");report["adapter_playlist_ids"]=json!([]);report["adapter_database_sha256"]=database_sha.clone();
    report["worklist_scope"]["eligible_ids"]=json!(objects.iter().map(|v|v["track_id"].clone()).collect::<Vec<_>>());
    report["local_index"]=json!({"entries":entries});
    let mut c=Controller::new(Tool::Prepare,backend,state).unwrap();c.output=output.join("copies");
    c.library=Some(json!({"database_sha256":database_sha,"worklist_scope":{"playlist_ids":[]}}));
    // Observe the actual embedding through the current CLI. Retained sidecar
    // candidates are outside this explicit online-path fixture, not erased.
    let inspect_root=c.job(&output.join("inspection")).unwrap();let mut args=vec!["--inspect-embedding".into(),"yes".into()];
    for row in &objects {args.extend(["--source".into(),row["path"].as_str().unwrap().into()]);}
    let inspection=c.call("file-covers",&inspect_root,&args,&|_|{}).unwrap();save_new(&output.join("EMBEDDING_OBSERVATION.json"),&inspection);
    let mut inspected_items=vec![];
    for row in &objects {
        let item=inspection["items"].as_array().unwrap().iter().find(|v|v["source"]["path"]==row["path"]).unwrap();
        assert_eq!(item["embedding_inspected"],true);assert_ne!(item["embedded_artwork_observed"],true);
        let expected=originals.iter().find(|v|v["path"]==row["path"]).unwrap();assert_eq!(item["source"]["sha256"],expected["sha256"]);
        inspected_items.push(json!({"object_ref":row["object_ref"],"state":"no_local_image","source_sha256":expected["sha256"]}));
    }
    report["file_cover_inspection"]=json!({"items":inspected_items,"source_write":false,"rb_write":false});
    prepare_scan(&mut report).unwrap();assert_eq!(report["automatic_cover"]["ready"],2);assert_eq!(report["automatic_cover"]["needs_review"],0);
    assert!(report["automatic_cover"]["choices"].as_array().unwrap().iter().all(|v|v["basis"]=="high_confidence_metadata_association_recording_unknown"&&v["recording_identity"]=="unknown"&&v["front_role_verified"]==false));
    let scan_sha=report["automatic_cover"]["scan_sha256"].as_str().unwrap().to_owned();save_new(&output.join("CONTROLLED_ONLINE_SCAN.json"),&report);c.last=Some(report);
    complete(&mut c,&scan_sha,&|_|{}).unwrap();let done=c.last.as_ref().unwrap();save_new(&output.join("AUTOMATIC_COMPLETION.json"),done);
    assert_eq!(done["automatic_cover"]["completed"],2,"{done}");assert_eq!(done["automatic_cover"]["held"],0);assert_eq!(done["outputs"].as_array().unwrap().len(),2);verify(done).unwrap();
    for fact in &originals {assert_eq!(ReadOnlyFile::open(Path::new(fact["path"].as_str().unwrap())).unwrap().fact(),*fact);}
    inventory.check().unwrap();pin.check().unwrap();
    save_new(&output.join("WORKFLOW_PROOF.json"),&json!({"status":"PASS","schema":"mixtape.smart-online-copy-test.v1","source_metadata_no_duration_or_audio_hash":true,"real_inputs":2,"new_copies":2,"network_requests":0,"original_ncm_opened":false,"source_write":false,"rb_write":false,"input_inventory_sha256":inventory.fact()["sha256"],"source_facts":originals,"scope":"controlled online candidate selection/completion, local priority not tested here","independent_pcm_image_tag_readback":"PENDING","native_GUI":"NOT_RUN","normal_rekordbox":"NOT_RUN"}));
    println!("SMART_ONLINE_PROOF={}",output.join("WORKFLOW_PROOF.json").display());
}

#[test]
#[ignore = "requires four pinned real WAVs and authenticated full offline provider responses on F"]
fn real_online_wav_full_responses_drive_four_safe_copies_without_original_import() {
    let input = PathBuf::from(std::env::var("MIXTAPE_SMART_ONLINE_WAV_INPUTS").unwrap());
    let pin = ReadOnlyFile::open(&input).unwrap();
    assert_eq!(pin.fact()["sha256"], std::env::var("MIXTAPE_SMART_ONLINE_WAV_INPUTS_SHA").unwrap());
    let fixture: Value = serde_json::from_slice(&pin.raw_limit(1024 * 1024).unwrap()).unwrap();
    assert_eq!(fixture["schema"], "mixtape.smart-online-wav-copy-test-inputs.v1");
    let state = PathBuf::from(fixture["state"].as_str().unwrap());
    let output = PathBuf::from(std::env::var("MIXTAPE_SMART_ONLINE_WAV_OUTPUT").unwrap());
    assert_owned(&state);
    assert_owned(&output);
    assert!(!output.exists());
    fs::create_dir_all(&output).unwrap();
    let backend = PathBuf::from(std::env::var("MIXTAPE_TEST_BACKEND").unwrap());
    let backend_pin = ReadOnlyFile::open(&backend).unwrap();
    assert_eq!(backend_pin.fact()["sha256"], std::env::var("MIXTAPE_TEST_BACKEND_SHA").unwrap());
    let mut report = checked_json(&fixture["metadata"]);
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    let references = cases.iter().map(|v| v["object_ref"].as_str().unwrap()).collect::<BTreeSet<_>>();
    assert_eq!(references.len(), 4);
    let original_rows = rows(&report, "objects").unwrap().clone();
    assert_eq!(original_rows.len(), 4, "use the original exact four-row scope, not a hand-filtered report");
    assert_eq!(original_rows.iter().map(|r| r["object_ref"].as_str().unwrap()).collect::<BTreeSet<_>>(), references);
    let original_scope = report["worklist_scope"].clone();
    let activity = ["decisions", "saved_decisions", "outside_scope_decisions", "prior_review_revisions", "source_batch"]
        .into_iter().map(|key| (key, report[key].clone())).collect::<Vec<_>>();
    let inventory = ReadOnlyFile::open(Path::new(report["inventory"].as_str().unwrap())).unwrap();
    let iv: Value = serde_json::from_slice(&inventory.raw_limit(32 * 1024 * 1024).unwrap()).unwrap();
    let database_sha = iv["source_assertions"]["database_sha256"].clone();
    assert!(sha(&database_sha));
    let mut original_facts = vec![];
    let mut signed_input_facts = vec![];
    let mut batch_items = vec![];
    for row in &original_rows {
        let case = cases.iter().find(|v| v["object_ref"] == row["object_ref"]).unwrap();
        let seconds = row["history"]["raw_metadata"]["seconds"].as_u64().unwrap();
        assert!((1..=86400).contains(&seconds));
        assert_eq!(case["declared_seconds"], seconds);
        let path = Path::new(row["path"].as_str().unwrap());
        assert!(path.extension().is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("wav")));
        let source = ReadOnlyFile::open(path).unwrap();
        assert_eq!(source.fact(), case["source_fact"]);
        original_facts.push(source.fact());
        let result = checked_json(&case["result"]);
        let result_dir = Path::new(result["session"].as_str().unwrap());
        let result_pin = ReadOnlyFile::open(&result_dir.join("online-result.json")).unwrap();
        assert_eq!(result_pin.fact()["sha256"], result["online_result_sha256"]);
        let stored = huaidj_identity_cover::online_cover::verify_saved(
            &state, result_dir, result["online_result_sha256"].as_str().unwrap()).unwrap();
        let request_pin = ReadOnlyFile::open(&result_dir.join("online-request.json")).unwrap();
        assert_eq!(request_pin.fact()["sha256"], result["online_request_sha256"]);
        let request: Value = serde_json::from_slice(&request_pin.raw_limit(128 * 1024).unwrap()).unwrap();
        huaidj_identity_cover::public_source::origin::verify_online_queue(&state, result_dir, &request).unwrap();
        let observation = &result["duration_observation"];
        assert_eq!(observation["state"], "not_needed");
        assert_eq!(observation["audio_read_attempts"], 0);
        assert!(!observation["decoded"].is_object(), "RB-declared seconds are not an audio measurement");
        assert_eq!(request["duration_observation"], *observation);
        let query = huaidj_prepare_cli::guided::cover_query_metadata(row, observation).unwrap();
        assert_eq!(query["duration_ms"], seconds * 1000);
        assert_eq!(request["metadata"], query);
        assert_eq!(stored["raw_metadata"], query);
        for key in ["object_ref", "track_id", "uuid"] {
            assert_eq!(request[key], row[key]);
        }
        assert_eq!(result["online_cover"]["network_requests"], 0);
        assert_eq!(result["history_session"], report["history_session"]);
        assert_eq!(result["online_cover"], stored, "preserve the complete original signed response");
        let candidates = stored["candidates"].as_array().unwrap();
        assert_eq!(candidates.iter().filter(|v| v["metadata_support"] == "conflict").count() as u64,
            case["conflict_candidate_count"].as_u64().unwrap());
        // Keep the whole signed response, including rejected/conflicting and
        // image-less entries. Expected artwork is only checked after selection.
        batch_items.push(json!({"kind":"result","state":result["online_cover"]["status"],"object_ref":row["object_ref"],
            "result_session":result_dir,"result_sha256":result["online_result_sha256"],"request_sha256":result["online_request_sha256"],
            "duration_observation":observation,"online_cover":stored}));
        signed_input_facts.push(result_pin.fact());signed_input_facts.push(request_pin.fact());
        source.check().unwrap();result_pin.check().unwrap();request_pin.check().unwrap();
    }
    if !report["local_index"].is_object() {
        report["local_index"] = json!({"entries":original_rows.iter().map(|row|json!({"object_ref":row["object_ref"],"candidates":[]})).collect::<Vec<_>>()});
    }
    // Use the same mapping as the product queue. Only review_required entries
    // become image choices; every original candidate remains in online_batch.
    let batch = json!({"schema":"mixtape.controlled-online-response-mapping.v1","history_session":report["history_session"],
        "scope":report["worklist_scope"],"items":batch_items,"network_requests":0,"signed_queue":false,
        "summary_text":"受控后端实验：复用原签名响应，保留全部候选和拒绝理由，未联网或伪造人工确认"});
    cover_queue::merge(&mut report, batch, &state).unwrap();
    assert_eq!(report["objects"], json!(original_rows));
    assert_eq!(report["worklist_scope"], original_scope);
    for row in &original_rows {
        let item = report["online_batch"]["items"].as_array().unwrap().iter().find(|v|v["object_ref"]==row["object_ref"]).unwrap();
        let entry = report["local_index"]["entries"].as_array().unwrap().iter().find(|v|v["object_ref"]==row["object_ref"]).unwrap();
        let expected = item["online_cover"]["candidates"].as_array().unwrap().iter().filter(|v|v["state"]=="review_required").collect::<Vec<_>>();
        let presented = entry["candidates"].as_array().unwrap().iter().filter(|v|v["online_source"].is_object()).map(|v|&v["candidate"]).collect::<Vec<_>>();
        assert_eq!(presented, expected);
    }
    let playlist_ids = report["worklist_scope"]["playlist_ids"].as_array().cloned().unwrap_or_else(|| {
        report["worklist_scope"]["playlist_id"].as_str().map(|id|vec![json!(id)]).unwrap_or_default()
    });
    report["adapter_task"] = json!("cover");report["adapter_playlist_ids"] = json!(playlist_ids);
    report["adapter_playlist_id"] = Value::Null;report["adapter_database_sha256"] = database_sha.clone();
    let mut c = Controller::new(Tool::Prepare, backend, state).unwrap();
    c.output = output.join("copies");
    c.library = Some(json!({"database_sha256":database_sha,"worklist_scope":{"playlist_ids":playlist_ids}}));
    let mut args = vec!["--inspect-embedding".into(), "yes".into()];
    for row in &original_rows {args.extend(["--source".into(),row["path"].as_str().unwrap().into()]);}
    let inspect_root = c.job(&output.join("inspection")).unwrap();
    let inspection = c.call("file-covers", &inspect_root, &args, &|_| {}).unwrap();
    save_new(&output.join("EMBEDDING_OBSERVATION.json"), &inspection);
    let mut inspected_items = vec![];
    for row in &original_rows {
        let source = original_facts.iter().find(|v|v["path"]==row["path"]).unwrap_or_else(|| {
            let case=cases.iter().find(|v|v["object_ref"]==row["object_ref"]).unwrap();
            original_facts.iter().find(|v|*v==&case["source_fact"]).unwrap()
        });
        let item = inspection["items"].as_array().unwrap().iter().find(|v|v["source"]["path"]==source["path"]).unwrap();
        assert_eq!(item["embedding_inspected"], true);
        assert_ne!(item["embedded_artwork_observed"], true);
        assert_eq!(item["source"], *source);
        inspected_items.push(json!({"object_ref":row["object_ref"],"state":"no_local_image","source_sha256":source["sha256"]}));
    }
    report["file_cover_inspection"] = json!({"items":inspected_items,"source_write":false,"rb_write":false});
    let scan_result = prepare_scan(&mut report);
    save_new(&output.join("CONTROLLED_ONLINE_SCAN.json"), &report);
    scan_result.unwrap();
    assert_eq!(report["automatic_cover"]["ready"], 4, "{report}");
    assert_eq!(report["automatic_cover"]["needs_review"], 0, "{report}");
    let scan_sha = report["automatic_cover"]["scan_sha256"].as_str().unwrap().to_owned();
    c.last = Some(report);
    let completion = c.perform(Action::CompleteCovers { scan_sha256:scan_sha }, &|_| {});
    let done = c.last.as_ref().unwrap();
    save_new(&output.join("AUTOMATIC_COMPLETION.json"), done);
    completion.unwrap();
    assert_eq!(done["automatic_cover"]["completed"], 4, "{done}");
    assert_eq!(done["automatic_cover"]["held"], 0, "{done}");
    assert_eq!(done["outputs"].as_array().unwrap().len(), 4);
    assert_eq!(done["objects"], json!(original_rows));
    assert_eq!(done["worklist_scope"], original_scope);
    for (key, original) in activity {assert_eq!(done[key], original, "{key}");}
    assert_eq!(done["automatic_cover"]["items"].as_array().unwrap().iter().map(|v|v["object_ref"].as_str().unwrap()).collect::<BTreeSet<_>>(),references);
    let mut output_paths = BTreeSet::new();
    for item in done["automatic_cover"]["items"].as_array().unwrap() {
        let case = cases.iter().find(|v|v["object_ref"]==item["object_ref"]).unwrap();
        let selected = &item["result"]["selected_cover"];
        assert_eq!(selected["object_ref"], item["object_ref"]);
        assert_eq!(selected["selection_actor"], "user_requested_smart_completion");
        assert_eq!(selected["manual_review_only"], false);
        assert_eq!(selected["verified_identifier"], false);assert_eq!(selected["front_role_verified"], false);
        assert_eq!(item["selection"]["recording_identity"], "unknown");
        assert_eq!(selected["image"]["sha256"], case["expected_image_sha256"]);
        assert_eq!(item["result"]["outputs"].as_array().unwrap().len(), 1);
        let fact = &item["result"]["outputs"][0]["output"];
        let path = Path::new(fact["path"].as_str().unwrap());
        huaidj_audio_prepare::validate_owned_output(&output, path).unwrap();
        assert!(path.extension().is_some_and(|ext|ext.to_string_lossy().eq_ignore_ascii_case("wav")));
        assert!(output_paths.insert(path.to_path_buf()));
    }
    verify(done).unwrap();
    for fact in original_facts.iter().chain(signed_input_facts.iter()) {
        assert_eq!(ReadOnlyFile::open(Path::new(fact["path"].as_str().unwrap())).unwrap().fact(), *fact);
    }
    inventory.check().unwrap();backend_pin.check().unwrap();pin.check().unwrap();
    save_new(&output.join("WORKFLOW_PROOF.json"), &json!({"status":"PASS","schema":"mixtape.smart-online-wav-copy-test.v1",
        "real_inputs":4,"new_copies":4,"network_requests":0,"original_ncm_opened":false,"source_write":false,"rb_write":false,
        "cover_matching_duration":"rekordbox_declared_integer_seconds","audio_duration_measurement_for_matching":false,
        "all_signed_provider_candidates_preserved":true,"full_original_rows_reviews_scope_preserved":true,
        "input_inventory_sha256":inventory.fact()["sha256"],"source_facts":original_facts,"signed_input_facts":signed_input_facts,
        "scope":"controlled backend signed-response mapping, automatic selection and new-copy completion; public UI/CLI response import NOT_RUN",
        "recording_identity":"unknown","front_role_verified":false,"independent_pcm_image_tag_readback":"PENDING",
        "native_GUI":"NOT_RUN","normal_rekordbox":"NOT_RUN"}));
    println!("SMART_ONLINE_WAV_PROOF={}", output.join("WORKFLOW_PROOF.json").display());
}

