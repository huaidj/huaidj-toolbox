//! Snapshot-only cover worklist. Presentation and review never grant writer authority.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Correct,
    Wrong,
    Unknown,
    Held,
}

/// A metadata-only initial worklist permits a later, explicit read-only scan.
/// It never claims that media was opened or that a prior size/hash was verified.
pub fn initial_read_policy(audit: &Value) -> bool {
    audit["summary"]["schema"] == "MixtapeOfflineCoverCoverageAudit.v1.1"
        && audit["summary"]["initial_read_policy"] == "mixtape.library-initial-read-policy.v1"
}
pub fn audio_read_excluded(reference: &Value, audit: &Value) -> bool {
    matches!(reference["category"].as_str(), Some("path_permission_denied" | "path_not_checked_permission_branch_stopped" | "inherited_audio_read_exclusion"))
        || !(reference["audio_readability"] == "readable_size_matches_snapshot"
            || (initial_read_policy(audit) && reference["audio_readability"] == "not_checked_explicit_selected_read_only"))
}

pub fn build(rows: &[Value], audit: &Value) -> Result<Value, String> {
    use std::collections::{BTreeMap, BTreeSet};
    if audit["summary"]["schema"] != "MixtapeOfflineCoverCoverageAudit.v1.1" || rows.len() > 10000 {
        return Err("history_audit_schema_or_limit".into());
    }
    let refs = audit["missing_references"]
        .as_array()
        .ok_or("history_missing_references")?;
    if refs.len() as u64
        != audit["summary"]["empty_reference_rows"]
            .as_u64()
            .unwrap_or(u64::MAX)
    {
        return Err("history_audit_count_binding".into());
    }
    let mut index = BTreeMap::new();
    for row in rows {
        let id = row["track_id"].as_str().ok_or("history_ID")?;
        let uuid = row["uuid"].as_str().ok_or("history_UUID")?;
        if index.insert((id, uuid), row).is_some() {
            return Err("history_duplicate_inventory_identity".into());
        }
    }
    let mut seen = BTreeSet::new();
    let mut objects = Vec::new();
    let mut counts = BTreeMap::<&str, usize>::new();
    let mut category_counts = BTreeMap::<&str, usize>::new();
    for reference in refs {
        let id = reference["id"].as_str().ok_or("history_reference_ID")?;
        let uuid = reference["uuid"].as_str().ok_or("history_reference_UUID")?;
        if !seen.insert((id, uuid)) {
            return Err("history_duplicate_audit_identity".into());
        }
        let raw = index
            .get(&(id, uuid))
            .ok_or("history_exact_identity_missing")?;
        if !raw["cover_path"].is_null() && raw["cover_path"] != "" {
            return Err("history_missing_only".into());
        }
        let category = reference["category"].as_str().ok_or("history_category")?;
        *category_counts.entry(category).or_default() += 1;
        let excluded = audio_read_excluded(reference, audit);
        let candidates = if excluded {
            vec![]
        } else {
            reference["candidates"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        };
        let state = if excluded {
            "excluded"
        } else {
            match category {
                "local_sources_not_checked" if initial_read_policy(audit) => "local_source_inspection_needed",
                "exact_traceable_snapshot_ID_or_audio_hash_candidate" => {
                    "local_candidate_review_required"
                }
                "tags_and_duration_only_candidate_held" => "metadata_only_held",
                "source_index_not_covered_no_candidate_found"
                | "no_candidate_in_available_index_prior_probe_has_no_embedded_art" => {
                    "public_metadata_needed"
                }
                _ => return Err("history_unknown_category".into()),
            }
        };
        *counts.entry(state).or_default() += 1;
        let mut object = (*raw).clone();
        object["history"] = json!({"state":state,"audit_category":category,"audio_readability":reference["audio_readability"],
            "audio_snapshot_sha256":reference["audio_snapshot_sha256"],"excluded":excluded,"candidates":candidates,
            "snapshot_only_candidates_ignored":excluded,"decision":"unknown","eligible":false,"front_role_verified":false,
            "verified_identifier":false,"raw_metadata":reference["metadata"],
            "source_gap_basis":if category=="no_candidate_in_available_index_prior_probe_has_no_embedded_art"{"prior_probe_no_embedded_and_no_index_candidate"}else if category=="source_index_not_covered_no_candidate_found"{"available_source_index_uncovered"}else{"declared_audit_category"},
            "matching_only":{"title":super::public_source::matching_key(raw["title"].as_str().unwrap_or("")),
            "artist":super::public_source::matching_key(raw["artist"].as_str().unwrap_or(""))}});
        objects.push(object);
    }
    Ok(
        json!({"schema":"mixtape.history-cover-ledger.v1","objects":objects,"counts":counts,"category_counts":category_counts,
        "library_rows":rows.len(),"missing_rows":refs.len(),"existing_reference_rows":rows.len()-refs.len(),
        "audio_read_attempts":0,"network_requests":0,"eligible":0,"source_write":false,"rb_write":false}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initial_worklist_is_unread_and_local_first_without_forging_readability() {
        let (rows,mut audit)=input();
        audit["summary"]["initial_read_policy"]=json!("mixtape.library-initial-read-policy.v1");
        for r in audit["missing_references"].as_array_mut().unwrap() {r["category"]=json!("local_sources_not_checked");r["audio_readability"]=json!("not_checked_explicit_selected_read_only");r["candidates"]=json!([]);}
        let v=build(&rows,&audit).unwrap();
        assert_eq!(v["counts"]["local_source_inspection_needed"],4);assert_eq!(v["audio_read_attempts"],0);assert_eq!(v["network_requests"],0);assert_eq!(v["eligible"],0);
        audit["missing_references"][0]["category"]=json!("path_permission_denied");
        assert_eq!(build(&rows,&audit).unwrap()["counts"]["excluded"],1);
        audit["summary"]["initial_read_policy"]=Value::Null;
        assert_eq!(build(&rows,&audit).unwrap()["counts"]["excluded"],4);
    }
    fn input() -> (Vec<Value>, Value) {
        let rows = (0..4).map(|n| json!({"track_id":n.to_string(),"uuid":format!("uuid{n}"),"object_ref":format!("ref{n}"),"title":"原文 é Ａ 😀","artist":"Artist","path":format!("C:/test/{n}.wav"),"cover_path":null,"protected":{"manual_rating":4,"notes":"raw é Ａ 😀","cues":[1,2],"grid":null}})).collect::<Vec<_>>();
        let audit = json!({"summary":{"schema":"MixtapeOfflineCoverCoverageAudit.v1.1","empty_reference_rows":4,"catalog_rows":4},"missing_references":[
            {"id":"0","uuid":"uuid0","category":"exact_traceable_snapshot_ID_or_audio_hash_candidate","audio_readability":"readable_size_matches_snapshot","audio_snapshot_sha256":"hash","candidates":[{"kind":"existing_snapshot_record_artwork","source_audio_sha256":"hash","source_id":"s","source_uuid":"su","image_sha256":"image"}]},
            {"id":"1","uuid":"uuid1","category":"tags_and_duration_only_candidate_held","audio_readability":"readable_size_matches_snapshot","candidates":[{"kind":"metadata"}]},
            {"id":"2","uuid":"uuid2","category":"path_permission_denied","audio_readability":"permission_denied","candidates":[]},
            {"id":"3","uuid":"uuid3","category":"path_not_checked_permission_branch_stopped","audio_readability":"permission_branch_not_attempted","candidates":[{"kind":"existing_snapshot_record_artwork"}]}]});
        (rows, audit)
    }
    #[test]
    fn full_worklist_preserves_raw_fields_and_excludes_snapshot_only_candidates() {
        let (rows, audit) = input();
        let before = rows.clone();
        let v = build(&rows, &audit).unwrap();
        assert_eq!(v["objects"].as_array().unwrap().len(), 4);
        assert_eq!(v["counts"]["excluded"], 2);
        assert_eq!(
            v["objects"][0]["history"]["state"],
            "local_candidate_review_required"
        );
        assert_eq!(v["objects"][1]["history"]["state"], "metadata_only_held");
        for (n, o) in v["objects"].as_array().unwrap().iter().enumerate() {
            assert_eq!(o["protected"], before[n]["protected"]);
            assert_eq!(o["title"], before[n]["title"]);
            assert_eq!(o["history"]["eligible"], false);
            assert_eq!(o["history"]["verified_identifier"], false);
        }
        assert_eq!(v["objects"][3]["history"]["candidates"], json!([]));
        assert_eq!(v["audio_read_attempts"], 0);
        assert_eq!(before, rows);
    }
    #[test]
    fn exact_id_uuid_missing_only_and_duplicate_bindings_are_mandatory() {
        let (mut rows, mut audit) = input();
        rows[0]["uuid"] = json!("foreign");
        assert!(build(&rows, &audit).is_err());
        let (mut rows, _) = input();
        rows[0]["cover_path"] = json!("existing.jpg");
        assert!(build(&rows, &audit).is_err());
        let (rows, _) = input();
        audit["missing_references"][1] = audit["missing_references"][0].clone();
        assert!(build(&rows, &audit).is_err());
    }
    #[test]
    fn decision_is_typed_and_unknown_values_cannot_upgrade_review() {
        assert_eq!(
            serde_json::from_value::<Decision>(json!("correct")).unwrap(),
            Decision::Correct
        );
        for v in [
            "front_reviewed",
            "verified",
            "CORRECT",
            "correct; role=front_reviewed",
        ] {
            assert!(serde_json::from_value::<Decision>(json!(v)).is_err());
        }
    }
}
