use chrono::NaiveDate;
use huaidj_djset_plan_preview::{parse, Kind, Session};
use serde_json::{json, Value};
fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, 5).unwrap()
}
fn action(source: &str, target: &str) -> Value {
    json!({"playlist_name":"测试 SET","input_index":1,"track_id":"id1","status":"playlist_found","source":source,"target":target,"source_exists":false,"target_exists":false,"selected":{"title":"中文曲目 🎧 <&>","artist":"创作者"}})
}
fn files(actions: Vec<Value>) -> Value {
    json!({"generated_at":"2026-06-21T15:43:19","mode":"dry-run","actions":actions,"totals":{},"duplicate_sources":{},"duplicate_targets":{}})
}
fn parsed(v: &Value) -> huaidj_djset_plan_preview::Preview {
    parse(
        &serde_json::to_vec(v).unwrap(),
        "中文 计划.json".into(),
        today(),
    )
    .unwrap()
}

#[test]
fn historical_full_plan_keeps_all_186_actions_and_six_target_conflicts() {
    let p = parse(
        include_bytes!("../fixtures/public/26-06-21-full-20260621-file-organize-plan.json"),
        "saved.json".into(),
        today(),
    )
    .unwrap();
    assert_eq!(p.kind, Kind::Files);
    assert_eq!(p.rows.len(), 186);
    assert_eq!(p.duplicate_source_groups.len(), 12);
    assert_eq!(p.duplicate_target_groups.len(), 6);
    assert_eq!(p.stale, Some(true));
    assert!(p.text().contains("历史阻塞记录；当前未核查"));
}
#[test]
fn historical_playlist_order_and_skipped_are_not_reclassified() {
    let p = parse(
        include_bytes!("../fixtures/public/ui-smoke-20260621-playlist-write-plan.json"),
        "saved.json".into(),
        today(),
    )
    .unwrap();
    assert_eq!(p.selected_count, 14);
    assert_eq!(p.skipped_count, 1);
    assert_eq!(p.rows[0].input_index, 1);
    assert_eq!(p.rows[0].title, "Example Track One");
    assert_eq!(p.rows[14].input_index, 5);
    assert_eq!(p.rows[14].disposition, "跳过");
    assert!(p.rows[14].track_id.is_empty());
    assert_eq!(p.rows[14].status, "missing");
    assert_eq!(p.rows[14].title, "Example Missing Track (Dub)");
    assert_eq!(p.rows[14].artist, "Example Artist One & Two");
    assert!(p.warnings.iter().any(|s| s.contains("目标冲突尚无法核查")));
}
#[test]
fn below_min_sets_remain_visible_and_action_limit_is_not_full_selection() {
    let p = parse(
        include_bytes!("../fixtures/public/26-06-27-full-20260628-playlist-write-plan.json"),
        "saved.json".into(),
        today(),
    )
    .unwrap();
    assert_eq!(
        (p.selected_count, p.skipped_count, p.below_min_sets),
        (19, 397, Some(23))
    );
    let p = parse(
        include_bytes!("../fixtures/public/ui-smoke-20260621-file-organize-plan.json"),
        "saved.json".into(),
        today(),
    )
    .unwrap();
    assert_eq!(p.selected_count, 5);
    assert_eq!(p.skipped_count, 0);
    assert!(p.warnings.iter().any(|s| s.contains("没有完整跳过记录")));
}
#[test]
fn unicode_and_controls_cannot_truncate_the_display() {
    let mut a = action("X:\\不存在\\源 🎧.mp3", "X:\\目标\\中文.mp3");
    a["selected"]["title"] = json!("中文 🎧 <&>\0伪造\n行");
    let p = parsed(&files(vec![a]));
    let text = p.text();
    assert!(text.contains("中文 🎧 <&>\\u{0}伪造\\u{a}行"));
    assert!(!text.contains('\0'));
    assert!(text.contains("源 🎧.mp3"));
}
#[test]
fn case_separator_target_collisions_are_visible_even_if_recorded_map_hides_them() {
    let p = parsed(&files(vec![
        action("Q:\\One.mp3", "Q:\\Same.mp3"),
        action("Q:\\Two.mp3", "q:/same.MP3"),
    ]));
    assert_eq!(p.duplicate_target_groups.len(), 1);
    assert_eq!(p.duplicate_target_groups[0].row_numbers, vec![1, 2]);
    assert!(p
        .warnings
        .iter()
        .any(|s| s.contains("duplicate_targets保存计数与本次路径诊断不同")));
}
#[test]
fn nonexisting_source_is_historical_and_no_path_is_probed_or_created() {
    let source =
        std::env::temp_dir().join(format!("DJ-preview-no-audio-probe-{}", std::process::id()));
    assert!(!source.exists());
    let p = parsed(&files(vec![action(
        &source.to_string_lossy(),
        "Z:\\also-missing\\target.mp3",
    )]));
    assert_eq!(p.rows[0].historical_source_exists, Some(false));
    assert!(p.text().contains("历史记录缺失；当前未核查"));
    assert!(!source.exists());
}
#[test]
fn stale_fresh_future_and_invalid_dates_are_explicit() {
    let mut v = files(vec![]);
    assert_eq!(parsed(&v).stale, Some(true));
    v["generated_at"] = json!("2026-10-04T12:00:00");
    let p = parsed(&v);
    assert_eq!(p.stale, Some(false));
    assert!(p.age_warning.contains("缺少时区"));
    v["generated_at"] = json!("2026-11-04T12:00:00Z");
    assert_eq!(parsed(&v).stale, None);
    v["generated_at"] = json!("unverifiable");
    assert_eq!(parsed(&v).stale, None);
}
#[test]
fn repeat_load_replaces_and_failed_load_clears_only_its_slot() {
    let mut s = Session::default();
    let v = files(vec![action("a", "b"), action("c", "d")]);
    s.replace(Kind::Files, Ok(parsed(&v))).unwrap();
    let first = s.files.as_ref().unwrap().input_sha256.clone();
    s.replace(Kind::Files, Ok(parsed(&v))).unwrap();
    assert_eq!(s.files.as_ref().unwrap().rows.len(), 2);
    assert_eq!(s.files.as_ref().unwrap().input_sha256, first);
    let changed = files(vec![action("e", "f")]);
    s.replace(Kind::Files, Ok(parsed(&changed))).unwrap();
    assert_eq!(s.files.as_ref().unwrap().rows.len(), 1);
    assert_ne!(s.files.as_ref().unwrap().input_sha256, first);
    assert!(s.replace(Kind::Files, Err("invalid".into())).is_err());
    assert!(s.files.is_none());
}
#[test]
fn wrong_button_type_clears_previous_slot() {
    let mut s = Session::default();
    s.replace(Kind::Files, Ok(parsed(&files(vec![])))).unwrap();
    let p = parse(
        include_bytes!("../fixtures/public/ui-smoke-20260621-playlist-write-plan.json"),
        "saved.json".into(),
        today(),
    )
    .unwrap();
    assert!(s.replace(Kind::Files, Ok(p)).is_err());
    assert!(s.files.is_none());
}
#[test]
fn duplicates_ambiguous_shapes_and_wrong_types_fail_closed() {
    assert!(parse(
        br#"{"mode":"dry-run","mode":"copy","actions":[]}"#,
        "x".into(),
        today()
    )
    .is_err());
    let mut v = files(vec![]);
    v["playlists"] = json!([]);
    assert!(parse(&serde_json::to_vec(&v).unwrap(), "x".into(), today()).is_err());
    let mut v = files(vec![action("a", "b")]);
    v["actions"][0]["source_exists"] = json!("false");
    assert!(parse(&serde_json::to_vec(&v).unwrap(), "x".into(), today()).is_err());
}
#[test]
fn historical_copy_mode_cannot_claim_this_run_copied() {
    let mut v = files(vec![]);
    v["mode"] = json!("copy");
    v["copy_result"] = json!({"copied":100});
    let p = parsed(&v);
    assert!(p
        .warnings
        .iter()
        .any(|s| s.contains("不能视为本次复制成功")));
    assert_eq!(p.rows.len(), 0);
}
#[test]
fn bom_is_accepted_but_raw_bytes_remain_hash_bound() {
    let plain = serde_json::to_vec(&files(vec![])).unwrap();
    let mut bom = vec![0xef, 0xbb, 0xbf];
    bom.extend_from_slice(&plain);
    let a = parse(&plain, "a".into(), today()).unwrap();
    let b = parse(&bom, "b".into(), today()).unwrap();
    assert_eq!(a.kind, b.kind);
    assert_ne!(a.input_sha256, b.input_sha256);
}

#[test]
fn recorded_conflict_paths_remain_visible_without_matching_actions() {
    let mut v = files(vec![action("a", "unique")]);
    v["duplicate_targets"] = json!({"Q:\\already-known-conflict.mp3":2});
    let p = parsed(&v);
    assert!(p.duplicate_target_groups.is_empty());
    assert_eq!(p.recorded_duplicate_targets, v["duplicate_targets"]);
    assert!(p.text().contains("already-known-conflict.mp3"));
    assert!(p
        .warnings
        .iter()
        .any(|s| s.contains("duplicate_targets保存计数与本次路径诊断不同")));
}

#[test]
fn equal_conflict_counts_do_not_hide_different_path_keys() {
    let mut v = files(vec![
        action("a", "Q:\\actual.mp3"),
        action("b", "q:/actual.MP3"),
    ]);
    v["duplicate_targets"] = json!({"Q:\\recorded-other.mp3":2});
    let p = parsed(&v);
    assert_eq!(p.duplicate_target_groups.len(), 1);
    assert!(p.warnings.iter().any(|s| s.contains("路径键差异")));
    assert!(p.text().contains("recorded-other.mp3") && p.text().contains("actual.mp3"));
}

#[test]
fn windows_distinct_unicode_pairs_do_not_become_false_conflicts() {
    for (a, b) in [
        ("K", "k"),
        ("İ", "i\u{307}"),
        ("ẞ", "ß"),
        ("Σ", "ς"),
        ("I", "ı"),
    ] {
        let p = parsed(&files(vec![action(a, a), action(b, b)]));
        assert!(p.duplicate_source_groups.is_empty(), "{a}/{b}");
        assert!(p.duplicate_target_groups.is_empty(), "{a}/{b}");
        assert_eq!(p.rows[0].target, a);
        assert_eq!(p.rows[1].target, b);
    }
}

#[test]
fn ordinary_windows_aliases_and_exact_duplicates_remain_candidates_only() {
    for (a, b) in [
        ("A", "a"),
        ("Ä", "ä"),
        ("Σ", "σ"),
        ("中文🎛", "中文🎛"),
        ("", ""),
    ] {
        let p = parsed(&files(vec![action("one", a), action("two", b)]));
        assert!(!p.current_file_identity_verified);
        if a.is_empty() {
            assert!(p.duplicate_target_groups.is_empty());
        } else {
            assert_eq!(p.duplicate_target_groups.len(), 1, "{a}/{b}");
            let g = &p.duplicate_target_groups[0];
            assert_eq!(g.row_numbers, vec![1, 2]);
            assert!(!g.file_identity_verified && !g.blocking_verified);
        }
        assert!(p.text().contains("文件身份未核查"));
    }
}

#[test]
fn recorded_unicode_keys_follow_same_windows_comparison_without_raw_rewriting() {
    for (actual, saved, same) in [
        ("K", "k", false),
        ("İ", "i\u{307}", false),
        ("ẞ", "ß", false),
        ("Ä", "ä", true),
    ] {
        let mut v = files(vec![action("a", actual), action("b", actual)]);
        v["duplicate_targets"] = json!({saved: 2});
        let p = parsed(&v);
        assert_eq!(p.recorded_duplicate_targets, v["duplicate_targets"]);
        assert_eq!(
            p.warnings
                .iter()
                .any(|s| s.contains("duplicate_targets保存计数")),
            !same
        );
    }
}
