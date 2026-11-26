//! Pure document reconciliation. This module never opens media or runs a scanner.
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
pub fn path_key(s: &str) -> String {
    s.replace('/', "\\").to_lowercase()
}
fn index(v: &Value) -> Result<BTreeMap<String, &Value>, String> {
    let mut m = BTreeMap::new();
    for item in v["items"].as_array().ok_or("quality_items")? {
        let p = path_key(item["fact"]["path"].as_str().ok_or("quality_item_path")?);
        if m.insert(p, item).is_some() {
            return Err("quality_duplicate_cache_path".into());
        }
    }
    Ok(m)
}
pub fn build(
    rows: &[Value],
    audit: &Value,
    historical: &Value,
    current: Option<&Value>,
) -> Result<Value, String> {
    let old = index(historical)?;
    let now = current.map(index).transpose()?.unwrap_or_default();
    let mut audited = BTreeMap::new();
    let mut blocked = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let row_index = rows
        .iter()
        .map(|r| (r["object_ref"].as_str().unwrap_or(""), r))
        .collect::<BTreeMap<_, _>>();
    let initial = huaidj_identity_cover::history::initial_read_policy(audit);
    let mut references = audit["missing_references"]
        .as_array()
        .ok_or("quality_audit_rows")?.iter().collect::<Vec<_>>();
    if initial {
        references.extend(audit["existing_references"].as_array().ok_or("quality_audit_existing_rows")?);
    }
    for a in references {
        let r = row_index
            .get(a["object_ref"].as_str().ok_or("quality_audit_object_ref")?)
            .copied()
            .ok_or("quality_audit_identity_missing")?;
        if r["track_id"] != a["id"] || r["uuid"] != a["uuid"] {
            return Err("quality_audit_identity_changed".into());
        }
        let k = path_key(r["path"].as_str().ok_or("quality_row_path")?);
        if huaidj_identity_cover::history::audio_read_excluded(a, audit) {
            blocked.insert(k);
        }
        if audited
            .insert(a["object_ref"].as_str().ok_or("audit_object")?, a)
            .is_some()
        {
            return Err("quality_duplicate_audit_identity".into());
        }
    }
    let mut objects = vec![];
    let mut counts = BTreeMap::<String, usize>::new();
    let mut unique = BTreeSet::new();
    for r in rows {
        let id = r["object_ref"].as_str().ok_or("quality_object_ref")?;
        if !seen.insert(id) {
            return Err("quality_duplicate_object_ref".into());
        }
        let k = path_key(r["path"].as_str().ok_or("quality_row_path")?);
        unique.insert(k.clone());
        let a = audited.get(id).copied();
        let expected = r["expected_before"]["full_sha256"]
            .as_str()
            .or_else(|| a.and_then(|a| a["audio_snapshot_sha256"].as_str()));
        let h = old.get(&k).copied();
        let c = now.get(&k).copied();
        let hold=current.and_then(|v|v["cache_review_holds"].as_array()).and_then(|a|a.iter().find(|h|h["path"].as_str().is_some_and(|p|path_key(p)==k)));
        let access_hold=current.and_then(|v|v["source_access_holds"].as_array()).and_then(|a|a.iter().find(|h|h["path"].as_str().is_some_and(|p|path_key(p)==k)));
        let mut binding = "no_measurement";
        let state = if blocked.contains(&k) {
            binding = "excluded_identity_or_path_alias";
            "excluded"
        } else if access_hold.is_some() {
            binding="source_read_unavailable";"unmeasured"
        } else if hold.is_some() {
            binding="cache_review_unmeasured";"unmeasured"
        } else if let Some(c) = c {
            if expected.is_some_and(|e| c["fact"]["sha256"] != e) {
                binding = "selected_content_changed_identity_unbound";
                "unmeasured"
            } else {
                binding = "selected_current_content_verified";
                if c["scan"]["error"]["detail"]
                    .as_str()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains("unsupported")
                {
                    "unsupported"
                } else {
                    "current_verified"
                }
            }
        } else if let Some(h) = h {
            binding = if expected.is_some_and(|e| h["fact"]["sha256"] == e) {
                "historical_same_recorded_content_current_check_not_run"
            } else {
                "historical_path_only_identity_unbound"
            };
            if h["scan"]["error"]["detail"]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .contains("unsupported")
            {
                "unsupported"
            } else {
                "historical"
            }
        } else {
            "unmeasured"
        };
        let item = if state == "excluded" || binding == "selected_content_changed_identity_unbound" || hold.is_some() || access_hold.is_some()
        {
            None
        } else {
            c.or(h)
        };
        let mut o = r.clone();
        o["state"] = json!(state);
        o["binding"] = json!(binding);
        if let Some(hold)=hold{o["cache_review_hold"]=hold["reason"].clone();}
        if let Some(hold)=access_hold{o["source_access_hold"]=hold["reason"].clone();}
        o["historical_evidence"] = h.cloned().unwrap_or(Value::Null);
        o["scan"] = item.map(|i| i["scan"].clone()).unwrap_or(Value::Null);
        o["fact"] = item.map(|i| i["fact"].clone()).unwrap_or(Value::Null);
        o["spectrum"] = item.map(|i| i["spectrum"].clone()).unwrap_or(Value::Null);
        o["quality"] = item
            .map(|i| {
                if c.is_some() && i["quality"].is_object() {
                    i["quality"].clone()
                } else {
                    huaidj_audio_prepare::quality::explain(
                        &i["scan"],
                        &i["spectrum"],
                        &Value::Null,
                    )
                }
            })
            .unwrap_or(Value::Null);
        o["current_file_cas"] = json!(if binding == "selected_current_content_verified" {
            "verified_during_selected_scan"
        } else {
            "not_run_or_unbound"
        });
        o["source_authenticity"] = json!("unknown");
        o["quality_used_for_taste"] = json!(false);
        o["action"] = json!(match state {
            "excluded" => "授权排除，保持历史资料；禁止打开原音频或同路径别名。",
            "historical" => "历史检查记录；只对明确选择的可读曲目核验当前文件。",
            "current_verified" => "本次内容绑定已核验；检查解码与谱线各自状态，母带和听感仍未知。",
            "unsupported" => "检查器不支持此形态；未知不等于零分、通过或损坏。",
            _ => "缺少可绑定测量，保留个人资料并查看未测原因。",
        });
        *counts.entry(state.into()).or_default() += 1;
        objects.push(o);
    }
    Ok(
        json!({"objects":objects,"counts":counts,"total_objects":rows.len(),"unique_paths":unique.len(),"excluded_unique_paths":blocked.len(),"source_authenticity":"unknown","quality_used_for_taste":false,"full_library_rescan":false,"fresh_scanner_batches":current.map(|v|v["fresh_scanner_batches"].clone()).unwrap_or(json!(0))}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initial_rows_are_unmeasured_and_existing_cover_denial_blocks_aliases() {
        let rows=vec![json!({"object_ref":"a","track_id":"1","uuid":"u1","path":"C:/new.wav"}),json!({"object_ref":"b","track_id":"2","uuid":"u2","path":"C:/denied.wav"}),json!({"object_ref":"c","track_id":"3","uuid":"u3","path":"c:\\DENIED.wav"})];
        let audit=json!({"summary":{"schema":"MixtapeOfflineCoverCoverageAudit.v1.1","initial_read_policy":"mixtape.library-initial-read-policy.v1"},"missing_references":[{"object_ref":"a","id":"1","uuid":"u1","audio_readability":"not_checked_explicit_selected_read_only"},{"object_ref":"c","id":"3","uuid":"u3","audio_readability":"not_checked_explicit_selected_read_only"}],"existing_references":[{"object_ref":"b","id":"2","uuid":"u2","category":"inherited_audio_read_exclusion","audio_readability":"inherited_original_or_path_alias_excluded"}]});
        let v=build(&rows,&audit,&json!({"items":[]}),None).unwrap();assert_eq!(v["counts"]["unmeasured"],1);assert_eq!(v["counts"]["excluded"],2);assert_eq!(v["excluded_unique_paths"],1);assert!(v["objects"][0]["fact"].is_null());assert!(v["objects"][0]["quality"].is_null());
    }
    #[test]
    fn cache_review_hold_never_promotes_historical_success() {
        let rows=vec![json!({"object_ref":"a","track_id":"1","uuid":"u","path":"C:\\m\\a.mp3"})];
        let old=json!({"items":[{"fact":{"path":"C:\\m\\a.mp3"},"scan":{"status":"success"}}]});
        let current=json!({"items":[],"cache_review_holds":[{"path":"C:\\m\\a.mp3","reason":"cache_identity_changed"}]});
        let v=build(&rows,&json!({"missing_references":[]}),&old,Some(&current)).unwrap();
        assert_eq!(v["objects"][0]["state"],"unmeasured");
        assert_eq!(v["objects"][0]["cache_review_hold"],"cache_identity_changed");
        assert!(v["objects"][0]["quality"].is_null());
    }
    #[test]
    fn unavailable_current_song_does_not_promote_a_historical_measurement() {
        let rows=vec![json!({"object_ref":"a","track_id":"1","uuid":"u","path":"F:\\m\\a.wav","manual_rating":5,"notes":"保留"})];
        let old=json!({"items":[{"fact":{"path":"F:\\m\\a.wav","sha256":"old"},"scan":{"status":"success"},"quality":{"decode_status":"completed"}}]});
        let current=json!({"items":[],"source_access_holds":[{"path":"f:/m/a.wav","reason":"source_io","state":"unmeasured","audio_measurement":"not_run"}]});
        let v=build(&rows,&json!({"missing_references":[]}),&old,Some(&current)).unwrap();
        let item=&v["objects"][0];assert_eq!(item["binding"],"source_read_unavailable");assert_eq!(item["state"],"unmeasured");assert_eq!(item["source_access_hold"],"source_io");assert!(item["scan"].is_null());assert!(item["fact"].is_null());assert!(item["quality"].is_null());assert_eq!(item["manual_rating"],5);assert_eq!(item["notes"],"保留");assert!(item["historical_evidence"].is_object());
    }
    #[test]
    fn duplicate_paths_keep_distinct_preferences_and_exclusion_follows_alias() {
        let rows = vec![
            json!({"object_ref":"a","track_id":"1","uuid":"one","path":"C:\\m\\曲.wav","manual_rating":5,"notes":"é"}),
            json!({"object_ref":"b","track_id":"2","uuid":"two","path":"c:/m/曲.wav","manual_rating":2,"notes":"é"}),
        ];
        let audit = json!({"missing_references":[{"object_ref":"a","id":"1","uuid":"one","audio_readability":"permission_denied"}]});
        let v = build(&rows, &audit, &json!({"items":[]}), None).unwrap();
        assert_eq!(v["objects"][0]["manual_rating"], 5);
        assert_eq!(v["objects"][1]["manual_rating"], 2);
        assert_eq!(v["objects"][0]["notes"], "é");
        assert_eq!(v["objects"][1]["notes"], "é");
        assert_eq!(v["objects"][0]["state"], "excluded");
        assert_eq!(v["objects"][1]["state"], "excluded");
    }
    #[test]
    fn historical_success_is_not_current_and_changed_audio_is_unbound() {
        let rows = vec![
            json!({"object_ref":"a","track_id":"1","uuid":"one","path":"C:\\m\\a.flac","expected_before":{"full_sha256":"old"}}),
        ];
        let historical = json!({"items":[{"fact":{"path":"C:\\m\\a.flac","sha256":"old"},"scan":{"status":"success"},"spectrum":{"state":"measured"}}]});
        let v = build(&rows, &json!({"missing_references":[]}), &historical, None).unwrap();
        assert_eq!(v["objects"][0]["state"], "historical");
        let current = json!({"items":[{"fact":{"path":"C:\\m\\a.flac","sha256":"new"},"scan":{"status":"success"}}]});
        let v = build(
            &rows,
            &json!({"missing_references":[]}),
            &historical,
            Some(&current),
        )
        .unwrap();
        assert_eq!(v["objects"][0]["state"], "unmeasured");
        assert_eq!(
            v["objects"][0]["binding"],
            "selected_content_changed_identity_unbound"
        );
    }
}
