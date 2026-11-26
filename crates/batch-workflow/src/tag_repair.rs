//! Explicit per-track review. Matching never rewrites raw metadata or protected fields.
use super::*;
use huaidj_library_inventory::{Inventory, Object};
pub const FIELDS: [&str; 6] = ["title", "artist", "album", "version", "genre", "comment"];
pub fn selected_status(success: usize, total: usize, batch: &str) -> Result<(&'static str, i32)> {
    require(total > 0 && success <= total, "tag_selected_counts")?;
    Ok(if batch == "cancelled" {
        ("cancelled", 5)
    } else if success == total && batch == "completed" {
        ("completed", 0)
    } else if success > 0 {
        ("partial", 4)
    } else {
        ("failed", 3)
    })
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FieldEdit {
    pub value: String,
    pub origin: String,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub key: String,
    pub action: String,
    pub statement: String,
    pub fields: BTreeMap<String, FieldEdit>,
    pub artwork: Option<Artwork>,
    pub cover_origin: Option<Value>,
}
pub fn validate(d: &Decision) -> Result<()> {
    require(!d.key.is_empty() && d.key.len() <= 256, "tag_review_key")?;
    require(
        matches!(d.action.as_str(), "repair" | "keep" | "hold"),
        "tag_review_action",
    )?;
    require(
        huaidj_identity_cover::review::identity_valid(&d.statement),
        "tag_review_statement",
    )?;
    require(d.fields.len() <= FIELDS.len(), "tag_field_limit")?;
    for (k, v) in &d.fields {
        require(
            FIELDS.contains(&k.as_str())
                && !v.value.is_empty()
                && v.value.len() <= 4096
                && !v.value.contains('\0'),
            "tag_field_or_value",
        )?;
        require(
            matches!(
                v.origin.as_str(),
                "user_entered" | "library_explicit" | "filename_explicit"
            ),
            "tag_field_origin",
        )?;
    }
    require(
        d.action == "repair" || (d.fields.is_empty() && d.artwork.is_none()),
        "nonrepair_has_edits",
    )?;
    require(
        d.action != "repair" || !d.fields.is_empty() || d.artwork.is_some(),
        "empty_tag_repair",
    )?;
    require(
        d.artwork.is_some() == d.cover_origin.is_some(),
        "tag_cover_origin_required",
    )?;
    if let Some(a) = &d.artwork {
        require(
            huaidj_identity_cover::review::identity_valid(&a.reviewed_identity),
            "tag_artwork_review",
        )?;
        let o = d.cover_origin.as_ref().ok_or("tag_cover_origin")?;
        require(
            o["role"] == "source_image"
                && o["verified_identifier"] == false
                && o["identity_verification"] == "manual_review_only",
            "tag_cover_no_promotion",
        )?;
        require(
            matches!(
                o["kind"].as_str(),
                Some("explicit_local_image" | "saved_public_image")
            ),
            "tag_cover_kind",
        )?;
    }
    Ok(())
}
pub fn derive(
    local: &Inventory,
    library: Option<&Inventory>,
    selected: &[String],
) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    for o in &local.objects {
        let p = &o.input.canonical_file_path;
        let same: Vec<&Object> = library
            .map(|i| {
                i.objects
                    .iter()
                    .filter(|r| path_key(&r.input.canonical_file_path) == path_key(p))
                    .collect()
            })
            .unwrap_or_default();
        let chosen: Vec<_> = same
            .iter()
            .filter(|r| selected.contains(&r.input.object_ref))
            .collect();
        require(chosen.len() <= 1, "tag_source_multiple_selected_identities")?;
        let exact = chosen.first().copied().copied();
        let tags = o.input.file_tags.value.clone().unwrap_or(json!({}));
        let protected = exact
            .map(|r| json!(r.input.library_protected))
            .unwrap_or(Value::Null);
        let fields: Vec<_> = FIELDS.iter().map(|k| {
            let observed = tags[*k].clone();
            let comparison = if *k == "comment" { protected["notes"]["value"].clone() } else { protected[*k]["value"].clone() };
            let state = if observed.is_null() || observed=="" { "missing_file_tag" } else if comparison.is_null() { "library_unknown" } else if observed==comparison { "same_raw_value" } else { "conflict" };
            json!({"field":k,"observed":observed,"library":comparison,"state":state,"proposal":null,"comment_is_protected_notes_comparison_only":*k=="comment"})
        }).collect();
        rows.push(json!({"key":o.input.object_ref,"path":p,"source_sha256":o.input.expected_before.full_sha256,"source_bytes":o.input.expected_before.size,
            "observed_tags":tags,"source_origin":o.input.source_assertions,"protected":protected,"library_identity":exact.map(|r|json!({"object_ref":r.input.object_ref,"track_id":r.input.historical_track_id,"uuid":r.input.historical_uuid})),
            "path_identities":same.iter().map(|r|r.input.object_ref.clone()).collect::<Vec<_>>(),"identity_state":if exact.is_some(){"explicit_snapshot_identity_audio_identity_unverified"}else if same.len()>1{"ambiguous_path_unselected"}else{"unknown_unselected"},
            "filename_candidate":{"value":Path::new(p).file_stem().map(|s|s.to_string_lossy().into_owned()),"eligible":false,"origin":"filename_only"},"fields":fields,"decision":null,"state":"unreviewed","verified_identifier":false}));
    }
    Ok(rows)
}
fn path_key(p: &str) -> String {
    p.replace('/', "\\").to_lowercase()
}
pub fn reviewed(mut rows: Vec<Value>, decisions: &[Decision]) -> Result<Vec<Value>> {
    let mut seen = std::collections::BTreeSet::new();
    for d in decisions {
        validate(d)?;
        require(seen.insert(&d.key), "duplicate_tag_decision")?;
        let row = rows
            .iter_mut()
            .find(|r| r["key"] == d.key)
            .ok_or("tag_decision_source_missing")?;
        for (k, f) in &d.fields {
            if f.origin == "library_explicit" {
                let field = if k == "comment" { "notes" } else { k.as_str() };
                require(
                    row["protected"][field]["value"] == f.value,
                    "tag_library_value_changed",
                )?;
            }
            if f.origin == "filename_explicit" {
                require(
                    row["filename_candidate"]["value"] == f.value,
                    "tag_filename_value_changed",
                )?;
            }
            let fields = row["fields"].as_array_mut().ok_or("tag_fields")?;
            let field = fields
                .iter_mut()
                .find(|v| v["field"] == *k)
                .ok_or("tag_field")?;
            field["proposal"] = json!(f);
        }
        row["state"] = json!(d.action);
        row["decision"] = serde_json::to_value(d).map_err(|e| e.to_string())?;
    }
    Ok(rows)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_success_and_scan_partial_cannot_be_failed_or_complete() {
        assert_eq!(selected_status(1, 2, "failed").unwrap(), ("partial", 4));
        assert_eq!(selected_status(2, 2, "partial").unwrap(), ("partial", 4));
        assert_eq!(
            selected_status(1, 2, "cancelled").unwrap(),
            ("cancelled", 5)
        );
        assert_eq!(
            selected_status(2, 2, "completed").unwrap(),
            ("completed", 0)
        );
        assert!(selected_status(3, 2, "completed").is_err());
    }
    fn decision() -> Decision {
        Decision {
            key: "a".into(),
            action: "repair".into(),
            statement: "我已逐曲审阅".into(),
            fields: BTreeMap::from([(
                "version".into(),
                FieldEdit {
                    value: "混音 é\n扩展版".into(),
                    origin: "user_entered".into(),
                },
            )]),
            artwork: None,
            cover_origin: None,
        }
    }
    #[test]
    fn unicode_multiline_version_preserved() {
        let d = decision();
        validate(&d).unwrap();
        assert_eq!(
            serde_json::from_value::<Decision>(json!(d)).unwrap().fields["version"].value,
            "混音 é\n扩展版"
        );
    }
    #[test]
    fn protected_fields_and_automatic_origins_rejected() {
        for k in ["rating", "notes", "cues", "grid", "uuid"] {
            let mut d = decision();
            d.fields.insert(
                k.into(),
                FieldEdit {
                    value: "5".into(),
                    origin: "user_entered".into(),
                },
            );
            assert!(validate(&d).is_err());
        }
        let mut d = decision();
        d.fields.get_mut("version").unwrap().origin = "preference_overlay".into();
        assert!(validate(&d).is_err());
    }
    #[test]
    fn held_edits_empty_values_and_unreviewed_art_rejected() {
        let mut d = decision();
        d.action = "hold".into();
        assert!(validate(&d).is_err());
        d.action = "repair".into();
        d.fields.get_mut("version").unwrap().value.clear();
        assert!(validate(&d).is_err());
    }
    fn fixture(ids: &[&str]) -> Inventory {
        use huaidj_library_inventory::*;
        let objects=ids.iter().map(|id|{let mut p=Protected::unknown();p.title=Observation::known(json!("手工标题"));p.notes=Observation::known(json!("手工备注\n保护"));p.manual_rating=Observation::known(json!(5));p.version=Observation::known(json!("手工版本"));
            json!({"object_ref":id,"source_namespace":"synthetic","canonical_file_path":"C:/synthetic/艺人 - 曲名.wav","expected_before":{"size":1,"mtime_ns":null,"full_sha256":"1".repeat(64),"file_identity":null},"historical_track_id":id,"historical_uuid":null,"file_tags":Observation::known(json!({"title":"文件标题","artist":"甲 / 乙 & é","comment":"文件备注\n原文"})),"library_protected":p,"source_assertions":{},"quality_observation":Observation::unknown(),"scanner_report_sha256":null,"uncertainty":[]})}).collect::<Vec<_>>();
        let s = json!({"schema":"mixtape.inventory-input.v1","source_kind":"synthetic_snapshot","observed_at":null,"version":null,"objects":objects,"placements":[],"source_assertions":{}});
        let raw = serde_json::to_vec(&s).unwrap();
        parse_snapshot(&raw, &hash(&raw), SourceKind::SyntheticSnapshot).unwrap()
    }
    #[test]
    fn alias_identity_never_defaults_and_raw_conflicts_preserved() {
        let local = fixture(&["a"]);
        let library = fixture(&["x", "y"]);
        let unselected = derive(&local, Some(&library), &[]).unwrap();
        assert_eq!(unselected[0]["identity_state"], "ambiguous_path_unselected");
        assert!(unselected[0]["protected"].is_null());
        assert_eq!(unselected[0]["observed_tags"]["artist"], "甲 / 乙 & é");
        let selected = derive(&local, Some(&library), &["y".into()]).unwrap();
        assert_eq!(selected[0]["protected"]["manual_rating"]["value"], 5);
        assert_eq!(selected[0]["fields"][0]["state"], "conflict");
        assert_eq!(selected[0]["fields"][3]["state"], "missing_file_tag");
        assert_eq!(selected[0]["fields"][5]["library"], "手工备注\n保护");
        assert!(derive(&local, Some(&library), &["x".into(), "y".into()]).is_err());
    }
    #[test]
    fn library_and_filename_origin_require_exact_explicit_value() {
        let i = fixture(&["a"]);
        let rows = derive(&i, Some(&i), &["a".into()]).unwrap();
        let mut d = decision();
        d.fields.clear();
        d.fields.insert(
            "title".into(),
            FieldEdit {
                value: "手工标题".into(),
                origin: "library_explicit".into(),
            },
        );
        assert!(reviewed(rows.clone(), &[d.clone()]).is_ok());
        d.fields.get_mut("title").unwrap().value = "invented".into();
        assert!(reviewed(rows.clone(), &[d.clone()]).is_err());
        d.fields.get_mut("title").unwrap().origin = "filename_explicit".into();
        assert!(reviewed(rows, &[d]).is_err());
    }
    #[test]
    fn decisions_require_unique_exact_key_and_keep_has_no_overlay() {
        let i = fixture(&["a"]);
        let rows = derive(&i, None, &[]).unwrap();
        let d = decision();
        assert!(reviewed(rows.clone(), &[d.clone(), d.clone()]).is_err());
        let mut wrong = d.clone();
        wrong.key = "unknown".into();
        assert!(reviewed(rows.clone(), &[wrong]).is_err());
        let mut keep = d;
        keep.action = "keep".into();
        keep.fields.clear();
        let out = reviewed(rows, &[keep]).unwrap();
        assert_eq!(out[0]["state"], "keep");
        assert!(out[0]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["proposal"].is_null()));
    }
}
