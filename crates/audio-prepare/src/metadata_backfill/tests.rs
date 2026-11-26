//! D7/Q18 tests: suggestion rules, evidence extraction, reviewed apply.
use super::*;

fn plan(
    current: &CurrentValues,
    tags: Option<&BTreeMap<String, String>>,
    non_utf8: &BTreeSet<String>,
    header: Option<&HeaderValues>,
    detection: Option<&Detection>,
    filename: Option<String>,
) -> (Vec<Suggestion>, Vec<Value>, Vec<Value>) {
    let inputs = FieldInputs {
        current,
        tags,
        non_utf8,
        tags_known: tags.is_some(),
        header,
        detection,
        detection_ref: None,
        filename,
        source_ref: json!({"kind":"source_file"}),
        tag_ref: Value::Null,
        header_ref: Value::Null,
    };
    plan_fields(&inputs)
}

fn find<'a>(suggestions: &'a [Suggestion], field: &str) -> Option<&'a Suggestion> {
    suggestions.iter().find(|s| s.field == field)
}

fn tag_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

#[test]
fn missing_fields_use_own_tags_and_current_values_are_kept_untouched() {
    let tags = tag_map(&[("title", "Oil Drum (ft. SIM)"), ("artist", "doctor jeep/Sim")]);
    let current = CurrentValues {
        title: Some("Oil Drum (ft. SIM)".into()),
        artist: None,
        ..Default::default()
    };
    let empty = BTreeSet::new();
    let (suggestions, kept, gaps) = plan(&current, Some(&tags), &empty, None, None, Some("zz".into()));
    // Present display value: kept, never proposed.
    assert!(find(&suggestions, "title").is_none());
    assert!(kept.iter().any(|k| k["field"] == "title" && k["source"] == "current"));
    // Missing display value backed by the file's own tag.
    let artist = find(&suggestions, "artist").unwrap();
    assert_eq!(artist.proposed, "doctor jeep/Sim");
    assert_eq!(artist.basis, "existing_tag");
    assert_eq!(artist.confidence, "high");
    // No evidence for duration and no metadata for album/genre/year.
    assert!(find(&suggestions, "duration").is_none());
    assert!(gaps.iter().any(|g| g["field"] == "duration" && g["reason"] == "no_detection_evidence"));
    assert!(gaps.iter().any(|g| g["field"] == "album" && g["reason"] == "no_basis"));
}

#[test]
fn non_utf8_existing_tag_is_blocked_and_never_silently_replaced() {
    // Lossy reads mark invalid bytes with U+FFFD (B4-03). The field must be
    // reported as blocked, not proposed with a mangled or filename value.
    let tags = tag_map(&[("title", "������"), ("artist", "ok")]);
    let current = CurrentValues::default();
    let non_utf8: BTreeSet<String> = ["title".to_string()].into_iter().collect();
    let (suggestions, _kept, gaps) = plan(&current, Some(&tags), &non_utf8, None, None, Some("fallback-name".into()));
    assert!(find(&suggestions, "title").is_none(), "no replacement may be proposed");
    let gap = gaps.iter().find(|g| g["field"] == "title").unwrap();
    assert_eq!(gap["reason"], "existing_tag_non_utf8_not_replaced");
    // A clean sibling field is still usable.
    assert_eq!(find(&suggestions, "artist").unwrap().proposed, "ok");
}

#[test]
fn reader_undecodable_fields_block_the_suggestion_in_the_source_report() {
    // The B4-03 reader removes fields it cannot identify and reports them in
    // `undecodable_fields`; the backfill must treat them as present-but-blocked,
    // not as missing (no filename fallback onto a field that exists).
    let source = BackfillSource {
        path: PathBuf::from("F:/x/undecodable.mp3"),
        sha256: "a".repeat(64),
        current: CurrentValues::default(),
        evidence: vec![],
    };
    let encoding = json!({"schema":"mixtape.tag-encoding-evidence.v1","read_status":"completed",
        "tag_encoding":"mixed(utf8+unknown)","fields_utf8":1,"undecodable_fields":["title"]});
    let tags: BTreeMap<String, String> = tag_map(&[("artist", "A")]);
    let report = source_report(
        &source,
        json!({"path":source.path,"sha256":source.sha256,"bytes":1}),
        Some(Ok((tags, encoding))),
        Some(Path::new("F:/ffmpeg.exe")),
        None,
        None,
    );
    assert!(report["suggestions"].as_array().unwrap().iter().all(|s| s["field"] != "title"));
    let gap = report["gaps"].as_array().unwrap().iter().find(|g| g["field"] == "title").unwrap();
    assert_eq!(gap["reason"], "existing_tag_non_utf8_not_replaced");
    assert_eq!(report["tag_read"]["status"], "invalid_utf8_marked");
    assert_eq!(report["tag_read"]["tag_encoding"]["undecodable_fields"][0], "title");
    // A clean sibling field is still suggested from its own tag.
    assert!(report["suggestions"].as_array().unwrap().iter().any(|s| s["field"] == "artist"));
}

#[test]
fn failed_tag_read_keeps_fields_unknown_instead_of_guessing() {
    let current = CurrentValues::default();
    let non_utf8 = BTreeSet::new();
    let (suggestions, _kept, gaps) = plan(&current, None, &non_utf8, None, None, Some("file-name".into()));
    assert!(suggestions.is_empty(), "unknown tags must not fall back to the filename: {suggestions:?}");
    assert!(gaps.iter().any(|g| g["field"] == "title"));
}

#[test]
fn duration_only_ever_comes_from_detection_evidence_or_declared_header() {
    let current = CurrentValues::default();
    let non_utf8 = BTreeSet::new();
    let detection = Detection {
        duration_ms: 299_159,
        basis: "detection_measurement:full_pcm_sample_count",
        confidence: "high",
        note: None,
        sample_rate_hz: Some(44_100),
        channels: Some(2),
        item_ref: "input-0".into(),
    };
    let (suggestions, _kept, gaps) = plan(&current, None, &non_utf8, None, Some(&detection), Some("300s-edit".into()));
    let duration = find(&suggestions, "duration").unwrap();
    assert_eq!(duration.proposed, "299159");
    assert_eq!(duration.basis, "detection_measurement:full_pcm_sample_count");
    assert_eq!(duration.confidence, "high");
    assert!(!gaps.iter().any(|g| g["field"] == "duration"));
    // Without evidence: a gap, never a filename guess.
    let (suggestions2, _k, gaps2) = plan(&current, None, &non_utf8, None, None, Some("Track (5m23s).mp3".into()));
    assert!(find(&suggestions2, "duration").is_none());
    assert_eq!(gaps2.iter().find(|g| g["field"] == "duration").unwrap()["reason"], "no_detection_evidence");
}

#[test]
fn filename_is_only_a_low_confidence_title_and_gets_track_prefix_stripped() {
    let current = CurrentValues::default();
    let non_utf8 = BTreeSet::new();
    // Tag read completed and the file carries no title tag: the filename may
    // raise exactly one low confidence title suggestion.
    let no_tags = BTreeMap::new();
    let (suggestions, _kept, _gaps) = plan(&current, Some(&no_tags), &non_utf8, None, None, Some("002 doctor jeep,Sim - Oil Drum (ft. SIM)".into()));
    let title = find(&suggestions, "title").unwrap();
    assert_eq!(title.proposed, "002 doctor jeep,Sim - Oil Drum (ft. SIM)");
    assert_eq!(title.basis, "filename_parse");
    assert_eq!(title.confidence, "low");
    assert!(find(&suggestions, "artist").is_none());
    assert!(find(&suggestions, "album").is_none());
    // Real track-number prefix handling on the path level.
    assert_eq!(
        filename_title(Path::new("F:/x/002 doctor jeep,Sim - Oil Drum (ft. SIM).mp3")).as_deref(),
        Some("doctor jeep,Sim - Oil Drum (ft. SIM)")
    );
    assert_eq!(filename_title(Path::new("F:/x/..mp3")), None);
}

#[test]
fn header_metadata_is_used_only_when_tags_are_missing_and_is_marked_declared() {
    let header = HeaderValues {
        title: Some("标题".into()),
        artists: vec!["A".into(), "B".into()],
        album: Some("专辑".into()),
        duration_ms: Some(180_000),
        version: None,
        metadata_status: "decoded".into(),
    };
    let current = CurrentValues::default();
    let non_utf8 = BTreeSet::new();
    let tags = tag_map(&[("title", "本地标题")]);
    let (suggestions, _kept, _gaps) = plan(&current, Some(&tags), &non_utf8, Some(&header), None, None);
    assert_eq!(find(&suggestions, "title").unwrap().proposed, "本地标题");
    assert_eq!(find(&suggestions, "artist").unwrap().proposed, "A / B");
    assert_eq!(find(&suggestions, "artist").unwrap().basis, "source_encrypted_header");
    assert_eq!(find(&suggestions, "album").unwrap().confidence, "medium");
    assert_eq!(find(&suggestions, "duration").unwrap().proposed, "180000");
    assert_eq!(
        find(&suggestions, "duration").unwrap().basis,
        "source_encrypted_header:declared_duration"
    );
}

#[test]
fn scan_item_shapes_from_both_real_evidence_documents_are_understood() {
    let report_item = json!({"input_id":"input-0","path":"F:/x/a.wav","status":"success",
        "observed_sha256":"a".repeat(64),"pcm_integrity":"completed",
        "pcm_facts":{"channels":2,"sample_rate_hz":44100,"sample_frames":13192916,"decoded_seconds":299.15909297052156},
        "decoded_seconds":299.159093,"facts":{"container":"wav","declared_seconds":299.159093}});
    let report = json!({"schema":"urn:mixtape:audio-check:report:1","items":[report_item]});
    let (detection, kind) =
        detection_from_document(&report, Some("input-0"), Path::new("F:/x/a.wav"), &"a".repeat(64)).unwrap();
    assert_eq!(kind, "audio_check_report");
    assert_eq!(detection.duration_ms, 299_159);
    assert_eq!(detection.basis, "detection_measurement:full_pcm_sample_count");
    assert_eq!(detection.sample_rate_hz, Some(44_100));
    let health = json!({"schema":"mixtape.health-scan-result.v1","items":[{"fact":{"path":"F:/x/a.wav","sha256":"a".repeat(64)},
        "scan":{"input_id":"input-0","path":"F:/x/a.wav","status":"success","observed_sha256":"a".repeat(64),
        "pcm_integrity":"completed","pcm_facts":{"sample_rate_hz":44100,"sample_frames":2667168,"decoded_seconds":60.48},
        "decoded_seconds":60.48,"facts":{"container":"ape","declared_seconds":60.48}}}]});
    let (detection2, kind2) =
        detection_from_document(&health, None, Path::new("F:/x/a.wav"), &"a".repeat(64)).unwrap();
    assert_eq!(kind2, "health_scan_result");
    assert_eq!(detection2.duration_ms, 60_480);
    // A bound-but-unfinished scan is not usable evidence.
    let failed = json!({"schema":"urn:mixtape:audio-check:report:1","items":[{"input_id":"input-0","path":"F:/x/a.wav","status":"failed","observed_sha256":"a".repeat(64)}]});
    assert!(detection_from_document(&failed, None, Path::new("F:/x/a.wav"), &"a".repeat(64)).is_none());
}

#[test]
fn accepted_values_must_come_from_the_reviewed_report() {
    let source = json!({"suggestions":[{"field":"title","proposed":"good"},{"field":"duration","proposed":"1000"}]});
    let ok = accepted_tags(&source, &[Accepted { field: "title".into(), proposed: "good".into() }]).unwrap();
    assert_eq!(ok.0.get("title").map(String::as_str), Some("good"));
    assert!(accepted_tags(&source, &[Accepted { field: "title".into(), proposed: "injected".into() }]).is_err());
    assert_eq!(
        accepted_tags(&source, &[Accepted { field: "duration".into(), proposed: "1000".into() }]).unwrap_err(),
        "backfill_duration_is_display_only_not_writable"
    );
    assert!(accepted_tags(&source, &[Accepted { field: "comment".into(), proposed: "x".into() }]).is_err());
    let year = accepted_tags(
        &json!({"suggestions":[{"field":"year","proposed":"2019"}]}),
        &[Accepted { field: "year".into(), proposed: "2019".into() }],
    )
    .unwrap();
    assert_eq!(year.0.get("date").map(String::as_str), Some("2019"));
}

#[test]
fn suggest_runs_without_any_tag_reader_and_reads_only_the_evidence_document() {
    // Zero-decode proof: the source is NOT decodable audio at all. If the
    // suggest path ever tried to decode it for a duration it would fail;
    // the duration must come from the SHA-pinned evidence document only.
    let root = std::env::temp_dir().join(format!(
        "backfill-suggest-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("not-audio.bin");
    fs::write(&source, b"this is not audio and must never be decoded").unwrap();
    let source_bytes = bytes(&source).unwrap();
    let source_sha = hash(&source_bytes);
    let source_len = source_bytes.len() as u64;
    let evidence = root.join("report.json");
    fs::write(
        &evidence,
        serde_json::to_vec(&json!({"schema":"urn:mixtape:audio-check:report:1","status":"completed","items":[{
            "input_id":"input-0","path":source,"status":"success","observed_sha256":source_sha,"observed_size_bytes":source_len,
            "pcm_integrity":"completed","pcm_facts":{"channels":2,"sample_rate_hz":48000,"sample_frames":48000,"decoded_seconds":1.0},
            "decoded_seconds":1.0,"facts":{"container":"wav","declared_seconds":1.0}}]})).unwrap(),
    )
    .unwrap();
    let request = root.join("request.json");
    fs::write(
        &request,
        serde_json::to_vec(&json!({
            "schema":SCHEMA_REQUEST,
            "tools":null,
            "sources":[{"path":source,"sha256":source_sha,
                "current":{"title":null,"artist":null,"album":null,"genre":null,"year":null,"duration":null},
                "evidence":[{"path":evidence,"sha256":hash(&bytes(&evidence).unwrap())}]}]
        }))
        .unwrap(),
    )
    .unwrap();
    let raw = bytes(&request).unwrap();
    let (code, report) = cli(&["audio".into(), "backfill-suggest".into(), request.display().to_string(), hash(&raw), "--json".into()]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["schema"], SCHEMA_REPORT);
    assert_eq!(report["decode_policy"]["media_decodes_run"], 0);
    let item = &report["sources"][0];
    assert_eq!(item["tag_read"]["status"], "not_run");
    let duration = item["suggestions"].as_array().unwrap().iter().find(|s| s["field"] == "duration").unwrap();
    assert_eq!(duration["proposed"], "1000");
    assert_eq!(duration["basis"], "detection_measurement:full_pcm_sample_count");
    assert_eq!(duration["evidence_ref"]["path"], evidence.display().to_string());
    assert_eq!(item["detection"]["redecoded_here"], false);
    // The source is untouched and no tag was invented for it.
    assert_eq!(hash(&bytes(&source).unwrap()), source_sha);
    assert!(item["suggestions"].as_array().unwrap().iter().all(|s| s["field"] != "title"));
    assert!(item["gaps"].as_array().unwrap().iter().any(|g| g["field"] == "title"));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn suggest_rejects_a_source_whose_bytes_no_longer_match_the_request() {
    let root = std::env::temp_dir().join(format!(
        "backfill-cas-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("one.bin");
    fs::write(&source, b"one").unwrap();
    let request = root.join("request.json");
    fs::write(
        &request,
        serde_json::to_vec(&json!({"schema":SCHEMA_REQUEST,"sources":[{"path":source,"sha256":"0".repeat(64)}]})).unwrap(),
    )
    .unwrap();
    let raw = bytes(&request).unwrap();
    let (code, report) = cli(&["audio".into(), "backfill-suggest".into(), request.display().to_string(), hash(&raw), "--json".into()]);
    assert_eq!(code, 3);
    assert_eq!(report["status"], "failed");
    assert!(report["error"].as_str().unwrap().contains("backfill_source_sha_mismatch"));
    fs::remove_dir_all(&root).unwrap();
}

/// Real end-to-end apply test. Enabled only with `MIXTAPE_D7_APPLY_ROOT`
/// (the owned workdir) so the default suite never changes its cwd.
#[test]
fn apply_writes_only_a_new_copy_through_the_protected_writer() {
    let Some(root) = std::env::var_os("MIXTAPE_D7_APPLY_ROOT").map(PathBuf::from) else {
        println!("SKIP: MIXTAPE_D7_APPLY_ROOT not set");
        return;
    };
    let Some(ffmpeg) = std::env::var_os("MIXTAPE_TEST_CONVERSION_FFMPEG")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    else {
        println!(
            "SKIP: MIXTAPE_TEST_CONVERSION_FFMPEG not set (pin the conversion ffmpeg.exe; example: D:\\mixtape-tests\\ffmpeg.exe)"
        );
        return;
    };
    if !ffmpeg.is_file() {
        println!("SKIP: pinned conversion ffmpeg unavailable at {}", ffmpeg.display());
        return;
    }
    fs::create_dir_all(&root).unwrap();
    let source = root.join("source.wav");
    fs::write(&source, tiny_wav()).unwrap();
    let source_bytes = bytes(&source).unwrap();
    let source_sha = hash(&source_bytes);
    let report = root.join("report.json");
    fs::write(
        &report,
        serde_json::to_vec(&json!({"schema":SCHEMA_REPORT,"sources":[{
            "source":{"path":source,"sha256":source_sha,"bytes":source_bytes.len()},
            "suggestions":[{"field":"title","proposed":"回填标题","basis":"filename_parse","confidence":"low"}]}]}))
        .unwrap(),
    )
    .unwrap();
    let tools = root.join("tools.json");
    let ffmpeg_sha = hash(&bytes(&ffmpeg).unwrap());
    fs::write(
        &tools,
        serde_json::to_vec(&json!({
            "schema":"mixtape.audio-prepare-tools.v2",
            "conversion_ffmpeg":{"path":ffmpeg,"sha256":ffmpeg_sha,"version":null},
            "scanner":{"path":ffmpeg,"sha256":ffmpeg_sha,"version":null},
            "scanner_manifest":{"path":ffmpeg,"sha256":ffmpeg_sha,"version":null},
            "scan_ffmpeg":{"path":ffmpeg,"sha256":ffmpeg_sha,"version":null},
            "scan_ffprobe":{"path":ffmpeg,"sha256":ffmpeg_sha,"version":null}}))
        .unwrap(),
    )
    .unwrap();
    let output = root.join("backfill-out");
    if output.exists() {
        fs::remove_dir_all(&output).unwrap();
    }
    let plan = root.join("plan.json");
    fs::write(
        &plan,
        serde_json::to_vec(&json!({
            "schema":SCHEMA_PLAN,
            "report":{"path":report,"sha256":hash(&bytes(&report).unwrap())},
            "source":{"path":source,"sha256":source_sha},
            "accepted":[{"field":"title","proposed":"回填标题"}],
            "tools":{"path":tools,"sha256":hash(&bytes(&tools).unwrap())},
            "owned_workdir":root,
            "output":output,
            "cancel_marker":null}))
        .unwrap(),
    )
    .unwrap();
    let previous = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();
    let raw = bytes(&plan).unwrap();
    let (code, value) = cli(&["audio".into(), "backfill-apply".into(), plan.display().to_string(), hash(&raw), "--json".into()]);
    std::env::set_current_dir(&previous).unwrap();
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["status"], "completed");
    assert_eq!(value["source_write"], false);
    assert_eq!(value["mode"], "new_output_only");
    assert_eq!(value["source_before"], value["source_after"]);
    assert!(value["edit"]["output"]["path"].as_str().is_some());
    let edited = PathBuf::from(value["edit"]["output"]["path"].as_str().unwrap());
    let after = metadata::read(&ffmpeg, &edited, false).unwrap();
    assert_eq!(after.get("title").map(String::as_str), Some("回填标题"));
    assert_eq!(hash(&bytes(&source).unwrap()), source_sha, "source must not change");
}

fn tiny_wav() -> Vec<u8> {
    let frames = 4410u32; // 0.1s stereo 16-bit at 44100 Hz
    let data_len = frames * 4;
    let mut w = Vec::new();
    w.extend(b"RIFF");
    w.extend((36 + data_len).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(44100u32.to_le_bytes());
    w.extend(176400u32.to_le_bytes());
    w.extend(4u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(data_len.to_le_bytes());
    w.extend(std::iter::repeat(0u8).take(data_len as usize));
    w
}
