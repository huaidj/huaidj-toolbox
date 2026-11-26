// SPDX-License-Identifier: GPL-3.0-or-later
//! Unit-level checks for the insert path: pure helpers plus the row/protection
//! primitives the transaction depends on.
use super::*;
use rusqlite::Connection;

/// Required-environment reader for the ignored re-verification runs: they
/// refuse built-in machine defaults so no private path is baked into the tree.
fn require_env(name: &str, what: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!(
            "{name} must be set to {what}; these #[ignore] re-verification tests refuse built-in machine defaults"
        )
    })
}

#[test]
fn generated_ids_keep_the_library_shape_and_are_collision_checked() {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch("CREATE TABLE djmdContent(ID TEXT PRIMARY KEY, UUID TEXT)").unwrap();
    let id = unique_id(&c, "djmdContent", "seed", 1_000_000, 268_243_199).unwrap();
    assert!(id.bytes().all(|b| b.is_ascii_digit()));
    assert!((7..=9).contains(&id.len()));
    assert_eq!(id, unique_id(&c, "djmdContent", "seed", 1_000_000, 268_243_199).unwrap());
    let uuid = unique_uuid(&c, "djmdContent", "seed").unwrap();
    assert_eq!(uuid.len(), 36);
    assert_eq!(uuid.as_bytes()[14], b'4');
    assert_eq!(uuid.as_bytes()[19], b'a');
    for (i, byte) in uuid.bytes().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            assert_eq!(byte, b'-');
        } else {
            assert!(byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase());
        }
    }
    // A collision is retried instead of overwriting an existing identity.
    c.execute("INSERT INTO djmdContent VALUES(?1,?2)", rusqlite::params![id, uuid]).unwrap();
    let second = unique_id(&c, "djmdContent", "seed", 1_000_000, 268_243_199).unwrap();
    assert_ne!(second, id);
    let second_uuid = unique_uuid(&c, "djmdContent", "seed").unwrap();
    assert_ne!(second_uuid, uuid);
}

#[test]
fn timestamps_use_the_library_format() {
    let (stamp, date) = utc_now();
    // Exactly the shape the library stores: 10 + 1 + 12 + 1 + 6 characters.
    assert_eq!(stamp.len(), 30, "{stamp}");
    assert!(stamp.ends_with(" +00:00"), "{stamp}");
    assert_eq!(&stamp[0..10], date.as_str());
    assert_eq!(&stamp[10..11], " ");
    // 2026-10-14 is day 20751 since the epoch; the civil conversion must agree
    // with the calendar rather than with a leap-year shortcut.
    assert_eq!(civil_from_days(20_740), (2026, 10, 14));
    assert_eq!(civil_from_days(0), (1970, 1, 1));
    assert_eq!(civil_from_days(11_016), (2000, 2, 29));
}

#[test]
fn wav_facts_read_exact_pcm_frames() {
    let base = match std::env::var_os("MIXTAPE_TEST_DATA_ROOT") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => std::env::temp_dir(),
    };
    let root = base.join(format!(
        "huaidj-import-unit-wav-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let path = root.join("probe.wav");
    let frames = 88200u32;
    let data = frames * 4;
    let mut bytes = Vec::new();
    bytes.extend(b"RIFF");
    bytes.extend((36 + data).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(44100u32.to_le_bytes());
    bytes.extend((44100u32 * 4).to_le_bytes());
    bytes.extend(4u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(data.to_le_bytes());
    bytes.extend(vec![0u8; data as usize]);
    fs::write(&path, &bytes).unwrap();
    assert_eq!(wav_facts(&path).unwrap(), (44100, 2, 16, 88200));
    let measured = measure(None, &path).unwrap();
    assert_eq!(measured["duration_ms"], 2000);
    assert_eq!(measured["length_s"], 2);
    assert_eq!(measured["bit_rate_kbps"], 1411);
    assert_eq!(measured["file_type"], 11);
    assert_eq!(measured["bit_depth"], 16);
    // A mono 24-bit file uses the same formula with its own channel count.
    let mono = root.join("mono.wav");
    let mut bytes = bytes[..44].to_vec();
    bytes[22..24].copy_from_slice(&1u16.to_le_bytes()); // channels
    bytes[24..28].copy_from_slice(&48_000u32.to_le_bytes()); // sample rate
    bytes[28..32].copy_from_slice(&144_000u32.to_le_bytes()); // byte rate
    bytes[32..34].copy_from_slice(&3u16.to_le_bytes()); // block align
    bytes[34..36].copy_from_slice(&24u16.to_le_bytes()); // bits
    bytes[40..44].copy_from_slice(&0u32.to_le_bytes()); // empty data chunk
    fs::write(&mono, &bytes).unwrap();
    // WAVE_FORMAT_EXTENSIBLE with a PCM sub-format GUID must be accepted too.
    let extensible = root.join("extensible.wav");
    let mut bytes = bytes.clone();
    bytes[20..22].copy_from_slice(&0xfffeu16.to_le_bytes());
    bytes[16..20].copy_from_slice(&40u32.to_le_bytes());
    let mut extended = bytes[..36].to_vec();
    extended.extend([0u8; 8]); // cbSize, valid bits, channel mask
    extended.extend([1, 0, 0, 0, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
    extended.extend(b"data");
    extended.extend(0u32.to_le_bytes());
    fs::write(&extensible, &extended).unwrap();
    let facts = wav_facts(&extensible).unwrap();
    assert_eq!((facts.0, facts.1, facts.2), (48_000, 1, 24));
    assert_eq!(
        measure(None, &mono).unwrap()["bit_rate_kbps"],
        48000 * 24 / 1000
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn jpeg_sof_dimensions_are_read_without_a_tool() {
    let mut jpeg = vec![0xff, 0xd8];
    jpeg.extend([0xff, 0xe0, 0x00, 0x10]); // APP0, skipped by length
    jpeg.extend([0u8; 14]);
    jpeg.extend([0xff, 0xc0, 0x00, 0x11, 0x08]);
    jpeg.extend(240u16.to_be_bytes());
    jpeg.extend(240u16.to_be_bytes());
    jpeg.extend([3, 1, 0x11, 0]);
    assert_eq!(jpeg_dimensions(&jpeg), Some((240, 240)));
    assert_eq!(jpeg_dimensions(b"\x89PNG"), None);
}

#[test]
fn a_row_must_cover_every_column_of_the_live_table() {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch("CREATE TABLE djmdContent(ID TEXT PRIMARY KEY, Title TEXT, Length INTEGER)")
        .unwrap();
    let fields = columns(&c, "djmdContent").unwrap();
    assert_eq!(fields, vec!["ID", "Title", "Length"]);
    let complete = json!({"ID":"1","Title":"a","Length":2});
    let (sql, params) = row_sql(&fields, "djmdContent", &complete).unwrap();
    assert_eq!(
        sql,
        "INSERT INTO \"djmdContent\" (\"ID\",\"Title\",\"Length\") VALUES (?1,?2,?3)"
    );
    assert_eq!(params.len(), 3);
    // Parameters follow the DDL order, not the alphabetical JSON order.
    assert!(matches!(&params[0], rusqlite::types::Value::Text(v) if v == "1"));
    assert!(matches!(&params[2], rusqlite::types::Value::Integer(2)));
    let partial = json!({"ID":"1","Title":"a"});
    assert_eq!(
        row_sql(&fields, "djmdContent", &partial).unwrap_err().to_string(),
        "import_row_must_cover_every_column"
    );
    let unknown = json!({"ID":"1","Title":"a","Length":2,"Rating":3});
    assert!(row_sql(&fields, "djmdContent", &unknown).is_err());
}

#[test]
fn protected_state_ignores_only_the_approved_new_rows() {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(
        "CREATE TABLE djmdContent(ID TEXT PRIMARY KEY, Title TEXT, ImagePath TEXT);\
         CREATE TABLE djmdCue(ID TEXT PRIMARY KEY, Note TEXT);\
         INSERT INTO djmdContent VALUES('1','keep',NULL);\
         INSERT INTO djmdCue VALUES('c1','manual');",
    )
    .unwrap();
    let before = protected_state(&c, &BTreeMap::new()).unwrap();
    let mut added = BTreeMap::new();
    added.insert("djmdContent".to_owned(), BTreeSet::from(["n1".to_owned()]));
    c.execute("INSERT INTO djmdContent VALUES('n1','new',NULL)", []).unwrap();
    assert_eq!(protected_state(&c, &added).unwrap(), before);
    assert_ne!(protected_state(&c, &BTreeMap::new()).unwrap(), before);
    // Editing an existing row is still visible to the protection check.
    c.execute("UPDATE djmdContent SET ImagePath='x' WHERE ID='1'", []).unwrap();
    assert_ne!(protected_state(&c, &added).unwrap(), before);
    c.execute("UPDATE djmdContent SET ImagePath=NULL WHERE ID='1'", []).unwrap();
    c.execute("UPDATE djmdCue SET Note='edited' WHERE ID='c1'", []).unwrap();
    assert_ne!(protected_state(&c, &added).unwrap(), before);
}

#[test]
fn name_normalisation_and_artwork_paths_follow_the_library() {
    assert_eq!(normalize_name("  Downtempo   97 "), "downtempo 97");
    assert_eq!(normalize_name("中文 47"), "中文 47");
    // Collaborations are compared as a set: separator style and credit order
    // differ between the library and the import sources.
    for spelling in [
        "COIDO / TRAKA",
        "COIDO, TRAKA",
        "TRAKA, COIDO",
        "coido;traka",
        "  Traka & Coido ",
    ] {
        assert_eq!(artist_key(spelling), "coido,traka", "{spelling}");
    }
    assert_ne!(artist_key("NINA / Hijinx"), artist_key("HIJINX"));
    // The two titles the real-library review flagged: same recording, different
    // trailing-qualifier spelling (the library's own file name uses the
    // parenthesised form).
    assert_eq!(title_key("worry - Slowed"), title_key("worry (Slowed)"));
    assert_eq!(
        title_key("worry - ultra slowed"),
        title_key("worry [ULTRA SLOWED]")
    );
    assert_eq!(title_key("Plain Song"), "plain song#");
    // A qualifier only matches the same qualifier.
    assert_ne!(title_key("Song"), title_key("Song (Live)"));
    assert_ne!(title_key("Song (Live)"), title_key("Song (Remix)"));
    assert_eq!(artist_key("doctor jeep/Sim"), "doctor jeep,sim");
    assert_eq!(artist_key(""), "");
    assert_eq!(
        artwork_path("478ef63d-02b1-4283-b04e-4ff543398846"),
        ("478".into(), "ef63d-02b1-4283-b04e-4ff543398846".into())
    );
    assert_eq!(slash_path(Path::new("D:\\DJLibrary\\a b.wav")), "D:/DJLibrary/a b.wav");
    assert_eq!(file_type_of("wav"), Some(11));
    assert_eq!(file_type_of("mp3"), Some(1));
    assert_eq!(file_type_of("ogg"), None);
    assert_eq!(library_bits_for(1, None), (16, "library_constant_mp3_16"));
    assert_eq!(library_bits_for(11, Some(24)), (24, "measured_stream"));
    assert_eq!(library_bits_for(11, None), (16, "library_constant_default_16"));
}

#[test]
fn the_policy_switch_is_a_source_constant() {
    assert!(!IMPORT_PUBLICATION_ENABLED);
    assert_eq!(
        require_policy().unwrap_err().to_string(),
        "import_publication_policy_off"
    );
    assert_eq!(status()["import_publication_enabled"], false);
    assert_eq!(status()["input_flags_grant_authority"], false);
}

/// Re-verification helper, never part of the default run: builds a real
/// `import-plan` for one manifest playlist against an **owned snapshot copy**
/// (an owned master.db clone) and writes the plan plus the reuse list. The
/// original library is never opened.
#[test]
#[ignore = "reads one owned snapshot copy plus a read-only manifest; never the original library"]
fn import_plan_against_owned_snapshot_and_real_manifest() {
    let snapshot = PathBuf::from(require_env(
        "HUAIDJ_IMPORT_SNAPSHOT",
        "the owned snapshot copy of master.db (example: D:\\owned-import\\library\\master.db)",
    ));
    let manifest = PathBuf::from(require_env(
        "HUAIDJ_IMPORT_MANIFEST",
        "the read-only import manifest JSON (example: D:\\owned-import\\import-manifest.json)",
    ));
    let out = PathBuf::from(require_env(
        "HUAIDJ_IMPORT_OUT",
        "a fresh owned output directory for the generated plan (example: D:\\owned-import\\plan-real)",
    ));
    let owned_root = PathBuf::from(require_env(
        "HUAIDJ_IMPORT_ROOT",
        "the owned test-data root that holds both the snapshot and the output (example: D:\\owned-import)",
    ));
    assert!(
        snapshot.starts_with(&owned_root) && out.starts_with(&owned_root),
        "owned snapshot and output must stay under HUAIDJ_IMPORT_ROOT ({})",
        owned_root.display()
    );
    assert!(snapshot.file_name().is_some_and(|n| n == "master.db"));
    let playlist = std::env::var("HUAIDJ_IMPORT_PLAYLIST").unwrap_or_else(|_| "Downtempo".into());
    let document: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let mut tracks = vec![];
    for entry in document["playlists"].as_array().unwrap() {
        if !entry["name"]
            .as_str()
            .unwrap_or_default()
            .starts_with(playlist.as_str())
        {
            continue;
        }
        for item in entry["items"].as_array().unwrap() {
            let facts = &item["facts"];
            let target = PathBuf::from(item["target"].as_str().unwrap());
            let format = facts["format_name"].as_str().unwrap_or_default();
            let mut track = json!({
                "ordinal":item["ordinal"],
                "audio":target,
                "audio_sha256":item["sha256"],
                "sample_rate":facts["sample_rate"],
                "duration_ms":(facts["duration_s"].as_f64().unwrap_or(0.0)*1000.0).round() as u64,
                "file_type":if format=="wav" {11} else {1}});
            for key in ["title", "artist", "album", "genre"] {
                if facts[key].is_string() {
                    track[key] = facts[key].clone();
                }
            }
            if let Some(bits) = facts["bits"].as_u64().filter(|b| *b > 0) {
                track["bit_depth"] = json!(bits);
            }
            tracks.push(track);
        }
    }
    assert!(!tracks.is_empty(), "manifest selection is empty");
    let mut tools = Map::new();
    if let Some(probe) = std::env::var_os("HUAIDJ_IMPORT_FFPROBE") {
        let probe = PathBuf::from(probe);
        tools.insert("ffprobe".into(), json!(probe));
        tools.insert("ffprobe_sha256".into(), json!(sha(&probe).unwrap()));
    }
    let request = ImportRequest {
        schema: "mixtape.rekordbox-import-request.v1".into(),
        owned_workdir: out.parent().unwrap().to_path_buf(),
        output: out.clone(),
        database: snapshot.clone(),
        database_sha256: sha(&snapshot).unwrap(),
        playlist_name: std::env::var("HUAIDJ_IMPORT_PLAYLIST_NAME")
            .unwrap_or_else(|_| "Downtempo 97".into()),
        parent: None,
        existing_entry_policy: Some("reuse_in_playlist".into()),
        tracks: serde_json::from_value(json!(tracks)).unwrap(),
        tools: if tools.is_empty() {
            None
        } else {
            Some(serde_json::from_value(Value::Object(tools)).unwrap())
        },
    };
    let plan = plan_request(request).unwrap();
    let mut reuse = vec![];
    for t in plan["tracks"].as_array().unwrap() {
        if t["entry"]["mode"] == "reuse" {
            reuse.push(json!({"ordinal":t["ordinal"],"title":t["title"],
                "content_id":t["entry"]["content_id"],"basis":t["entry"]["basis"],
                "matched_count":t["entry"]["matched_count"],
                "library_title":t["content_row"]["Title"],
                "library_length_s":t["content_row"]["Length"]}));
        }
    }
    save(
        &out.join("reuse-list.json"),
        &json!({"schema":"mixtape.import-reuse-list.v1","snapshot":snapshot,
            "counts":plan["counts"],"reuse":reuse}),
    )
    .unwrap();
    println!("counts={}", plan["counts"]);
    println!(
        "reuse={}",
        serde_json::to_string_pretty(&reuse).unwrap()
    );
}

/// Same inputs, but through the full isolated rehearsal: the owned snapshot is
/// cloned again, the rows are inserted inside one exclusive transaction, and the
/// clone is reopened and verified field by field. The original library and the
/// snapshot are both left byte-identical.
#[test]
#[ignore = "writes an owned clone only; reads one owned snapshot copy plus a read-only manifest"]
fn import_rehearsal_against_owned_snapshot_and_real_manifest() {
    let snapshot = PathBuf::from(require_env(
        "HUAIDJ_IMPORT_SNAPSHOT",
        "the owned snapshot copy of master.db (example: D:\\owned-import\\library\\master.db)",
    ));
    let manifest = PathBuf::from(require_env(
        "HUAIDJ_IMPORT_MANIFEST",
        "the read-only import manifest JSON (example: D:\\owned-import\\import-manifest.json)",
    ));
    let out = PathBuf::from(require_env(
        "HUAIDJ_IMPORT_OUT",
        "a fresh owned output directory for the rehearsal clone (example: D:\\owned-import\\rehearsal-real)",
    ));
    let snapshot_before = sha(&snapshot).unwrap();
    let playlist = std::env::var("HUAIDJ_IMPORT_PLAYLIST").unwrap_or_else(|_| "Downtempo".into());
    let name =
        std::env::var("HUAIDJ_IMPORT_PLAYLIST_NAME").unwrap_or_else(|_| "Downtempo 97".into());
    let document: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let mut tracks = vec![];
    for entry in document["playlists"].as_array().unwrap() {
        if !entry["name"]
            .as_str()
            .unwrap_or_default()
            .starts_with(playlist.as_str())
        {
            continue;
        }
        for item in entry["items"].as_array().unwrap() {
            let facts = &item["facts"];
            let format = facts["format_name"].as_str().unwrap_or_default();
            let mut track = json!({
                "ordinal":item["ordinal"],
                "audio":PathBuf::from(item["target"].as_str().unwrap()),
                "audio_sha256":item["sha256"],
                "sample_rate":facts["sample_rate"],
                "duration_ms":(facts["duration_s"].as_f64().unwrap_or(0.0)*1000.0).round() as u64,
                "file_type":if format=="wav" {11} else {1}});
            for key in ["title", "artist", "album", "genre"] {
                if facts[key].is_string() {
                    track[key] = facts[key].clone();
                }
            }
            if let Some(bits) = facts["bits"].as_u64().filter(|b| *b > 0) {
                track["bit_depth"] = json!(bits);
            }
            tracks.push(track);
        }
    }
    let tools = std::env::var_os("HUAIDJ_IMPORT_FFPROBE").map(|probe| {
        let probe = PathBuf::from(probe);
        json!({"ffprobe":probe,"ffprobe_sha256":sha(&probe).unwrap()})
    });
    let request = ImportRequest {
        schema: "mixtape.rekordbox-import-rehearsal-request.v1".into(),
        owned_workdir: out.parent().unwrap().to_path_buf(),
        output: out.clone(),
        database: snapshot.clone(),
        database_sha256: snapshot_before.clone(),
        playlist_name: name,
        parent: None,
        existing_entry_policy: Some("reuse_in_playlist".into()),
        tracks: serde_json::from_value(json!(tracks)).unwrap(),
        tools: tools.map(|t| serde_json::from_value(t).unwrap()),
    };
    let result = rehearsal_request(request).unwrap();
    let summary = json!({
        "schema":"mixtape.import-rehearsal-summary.v1","snapshot":snapshot,
        "snapshot_sha256_before":snapshot_before,
        "snapshot_sha256_after":result["source_database_sha256_after"],
        "snapshot_unchanged":result["source_database_sha256"]==result["source_database_sha256_after"],
        "counts":result["counts"],
        "clone":result["clone"],
        "readback_rows":result["verified"]["readback"].as_array().map(|v| v.len()),
        "track_order_rows":result["verified"]["track_order"].as_array().map(|v| v.len()),
        "protected_rows_unchanged":result["verified"]["protected_rows_unchanged"],
        "result":out.join("import-result.json"),
        "plan":out.join("import-plan.json")});
    save(&out.join("rehearsal-summary.json"), &summary).unwrap();
    println!("{}", serde_json::to_string_pretty(&summary).unwrap());
}
