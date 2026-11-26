//! Pure proposals and explicit playlist decisions. Never opens or writes music/DB.
use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub key: String,
    pub action: String,
    pub candidate: Option<String>,
    pub reason: String,
}
fn row(o: &Object) -> Value {
    let x = &o.input;
    let p = &x.library_protected;
    json!({"object_ref":x.object_ref,"track_id":x.historical_track_id,"uuid":x.historical_uuid,"path":x.canonical_file_path,"title":p.title.value,"artist":p.artist.value,"album":p.album.value,"genre":p.genre.value,"version":p.version,"manual_rating":p.manual_rating.value,"notes":p.notes.value,"protected":p,"expected_before":x.expected_before,"identity_state":o.identity_state})
}
pub fn plan(i: &Inventory, kind: &str, payload: &Value, decisions: &[Decision]) -> Result<Value> {
    require(decisions.len() <= MAX_OBJECTS, "review_decision_limit")?;
    let mut chosen = BTreeMap::new();
    for d in decisions {
        require(
            !d.reason.trim().is_empty()
                && d.reason.len() <= 4096
                && chosen.insert(d.key.clone(), d).is_none(),
            "invalid_or_duplicate_review_decision",
        )?;
    }
    let mut objects = vec![];
    if kind == "preferences" {
        let base = workflow::assistant(i, payload)?;
        for (o, s) in i
            .objects
            .iter()
            .zip(base["objects"].as_array().ok_or("suggestion_objects")?)
        {
            let key = format!("object:{}", o.input.object_ref);
            let mut r = row(o);
            r["review_key"] = json!(key);
            r["suggestions"] = s["suggestions"].clone();
            r["quality_observation"] = s["quality_observation"].clone();
            r["proposal_overlay"] = Value::Null;
            r["decision"] = json!("pending");
            if let Some(d) = chosen.remove(&key) {
                require(
                    d.candidate.is_none()
                        && matches!(d.action.as_str(), "accept" | "reject" | "held"),
                    "invalid_preference_decision",
                )?;
                r["decision"] = json!(d.action);
                r["review_reason"] = json!(d.reason);
                if d.action == "accept" {
                    r["proposal_overlay"] = json!({"namespace":"user_reviewed_proposal_only","taste_rating":s["suggestions"]["taste_rating"],"classification":s["suggestions"]["classification"],"notes":s["suggestions"]["notes"],"writes_manual_fields":false});
                }
            }
            objects.push(r);
        }
    } else {
        require(kind == "playlist", "unknown_organization_kind")?;
        if let Some(source) = payload.get("source_input") {
            let raw = source["raw_text"]
                .as_str()
                .ok_or("saved_import_raw_required")?;
            let sha = hash(raw.as_bytes());
            require(
                source["fact"]["sha256"] == sha
                    && source["fact"]["bytes"].as_u64() == Some(raw.len() as u64)
                    && payload["request_sha256"] == sha,
                "saved_import_source_changed",
            )?;
            let path = Path::new(source["fact"]["path"].as_str().ok_or("saved_import_path")?);
            let mut derived = workflow::import_text(
                i,
                source["kind"].as_str().ok_or("saved_import_kind")?,
                raw,
                path,
            )?;
            derived["request_sha256"] = json!(sha);
            derived["source_input"] = source.clone();
            require(derived == *payload, "saved_import_derivation_changed")?;
        }
        let lists = payload["playlists"]
            .as_array()
            .cloned()
            .unwrap_or_else(|| vec![payload.clone()]);
        for (list_at, list) in lists.iter().enumerate() {
            let name = list["playlist"].as_str().ok_or("playlist_name")?;
            let input = list["entries"].as_array().ok_or("playlist_entries")?;
            let requests: Vec<_> = input
                .iter()
                .filter(|e| e["reason"] != "collection_key_missing")
                .map(|e| e["requested"].clone())
                .collect();
            let derived = workflow::playlist(
                i,
                &json!({"schema":"mixtape.playlist-migration-request.v1","playlist":name,"entries":requests}),
            )?;
            let mut derived_entries = derived["entries"]
                .as_array()
                .ok_or("derived_playlist_entries")?
                .iter();
            for (ordinal, e) in list["entries"]
                .as_array()
                .ok_or("playlist_entries")?
                .iter()
                .enumerate()
            {
                require(
                    e["ordinal"].as_u64() == Some(ordinal as u64),
                    "playlist_ordinal_changed",
                )?;
                // Recompute every candidate from the snapshot. XML missing collection keys
                // carry their original key but cannot gain an invented candidate.
                let current = if e["reason"] == "collection_key_missing" {
                    require(
                        e["requested"]["export_key"].is_string()
                            && e["requested"]["KeyType"] == "0",
                        "missing_XML_key_invalid",
                    )?;
                    json!({"state":"missing","object_refs":[],"candidates":[]})
                } else {
                    derived_entries
                        .next()
                        .ok_or("derived_playlist_entry_missing")?
                        .clone()
                };
                for k in ["state", "object_refs", "candidates"] {
                    require(current[k] == e[k], "migration_candidate_derivation_changed")?;
                }
                let key = format!("entry:{list_at}:{ordinal}");
                let mut resolved = if e["state"] == "matched" {
                    e["object_refs"][0].as_str().map(str::to_owned)
                } else {
                    None
                };
                let mut decision = if resolved.is_some() {
                    "matched".to_owned()
                } else {
                    "pending".to_owned()
                };
                let mut reason = Value::Null;
                if let Some(d) = chosen.remove(&key) {
                    require(
                        matches!(d.action.as_str(), "select" | "map" | "exclude" | "held"),
                        "invalid_playlist_decision",
                    )?;
                    if matches!(d.action.as_str(), "select" | "map") {
                        let c = d.candidate.as_ref().ok_or("explicit_candidate_required")?;
                        require(
                            i.objects.iter().any(|o| &o.input.object_ref == c),
                            "candidate_not_in_snapshot",
                        )?;
                        if d.action == "select" {
                            require(
                                e["candidates"]
                                    .as_array()
                                    .is_some_and(|v| v.iter().any(|x| x["object_ref"] == *c)),
                                "candidate_not_in_entry",
                            )?;
                        } else {
                            require(e["state"] == "missing", "manual_map_only_missing_entry")?;
                        }
                        resolved = Some(c.clone());
                    } else {
                        require(d.candidate.is_none(), "unexpected_candidate")?;
                        resolved = None;
                    }
                    decision = d.action.clone();
                    reason = json!(d.reason);
                }
                let mut r = if let Some(c) = &resolved {
                    row(i
                        .objects
                        .iter()
                        .find(|o| &o.input.object_ref == c)
                        .ok_or("resolved_object_missing")?)
                } else if e["state"] == "matched" {
                    row(i
                        .objects
                        .iter()
                        .find(|o| json!(o.input.object_ref) == e["object_refs"][0])
                        .ok_or("original_match_missing")?)
                } else {
                    json!({"title":e["requested"]["title"],"artist":e["requested"]["artist"],"path":e["requested"]["path"],"object_ref":null,"track_id":null})
                };
                r["review_key"] = json!(key);
                r["decision"] = json!(decision);
                r["review_reason"] = reason;
                r["migration_state"] = e["state"].clone();
                r["migration_ordinal"] = json!(ordinal);
                r["migration_playlist"] = json!(name);
                r["migration_requested"] = e["requested"].clone();
                r["migration_candidates"] = e["candidates"].clone();
                let details: Vec<_> = e["candidates"]
                    .as_array()
                    .ok_or("entry_candidates")?
                    .iter()
                    .map(|c| {
                        i.objects
                            .iter()
                            .find(|o| json!(o.input.object_ref) == c["object_ref"])
                            .map(row)
                            .ok_or_else(|| "candidate_record_missing".to_owned())
                    })
                    .collect::<Result<Vec<_>>>()?;
                r["candidate_records"] = json!(details);
                r["resolved_object_ref"] = json!(resolved);
                r["manual_mapping_is_exact_match"] = json!(false);
                r["migration_reason"] = json!(match decision.as_str() {
                    "map" => "用户明确映射替代曲目；不是精确自动匹配",
                    "select" => "用户明确选择此条目候选",
                    "exclude" => "用户明确排除，原始位置仍保留",
                    "held" => "用户暂缓核对",
                    _ => "原始匹配状态及候选保持可见",
                });
                objects.push(r);
            }
        }
    }
    require(
        objects.len() <= MAX_OBJECTS && chosen.is_empty(),
        "unknown_review_key_or_queue_limit",
    )?;
    let pending = objects
        .iter()
        .filter(|o| matches!(o["decision"].as_str(), Some("pending" | "held")))
        .count();
    let actionable: Vec<_> = objects
        .iter()
        .filter(|o| {
            kind == "playlist" && o["resolved_object_ref"].is_null() && o["decision"] != "exclude"
        })
        .cloned()
        .collect();
    Ok(
        json!({"schema":"mixtape.organization-plan.v1","kind":kind,"inventory_sha256":i.inventory_sha256,"profile":if kind=="preferences"{payload.clone()}else{Value::Null},"import_source":payload["source_input"],"import_protected_export":payload["protected_export"],"objects":objects,"placements":i.placements,"decisions":decisions,"pending":pending,"actionable":actionable,"order_and_duplicates_preserved":true,"quality_used_for_taste":false,"can_write":false,"rb_write":false,"source_write":false}),
    )
}
fn csv(v: &Value) -> String {
    format!(
        "\"{}\"",
        v.as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| v.to_string())
            .replace('"', "\"\"")
    )
}
pub fn export(plan: &Value) -> Result<(String, String)> {
    let rows = plan["objects"].as_array().ok_or("plan_objects")?;
    let mut report=String::from("review_key,decision,playlist,ordinal,path,title,artist,original_manual_rating,original_notes,suggested_rating,suggested_classification,suggested_notes,requested,candidates,review_reason\r\n");
    let mut m3u=String::from("#EXTM3U\n# 坏DJ工具箱 reference playlist; audio not included. Full unresolved positions in plan.json\n");
    for r in rows {
        let vals = [
            &r["review_key"],
            &r["decision"],
            &r["migration_playlist"],
            &r["migration_ordinal"],
            &r["path"],
            &r["title"],
            &r["artist"],
            &r["manual_rating"],
            &r["notes"],
            &r["suggestions"]["taste_rating"],
            &r["suggestions"]["classification"],
            &r["suggestions"]["notes"],
            &r["migration_requested"],
            &r["migration_candidates"],
            &r["review_reason"],
        ];
        report.push_str(&vals.iter().map(|v| csv(v)).collect::<Vec<_>>().join(","));
        report.push_str("\r\n");
        if plan["kind"] == "playlist" {
            m3u.push_str(&format!(
                "#ENTRY {} {}\n",
                csv(&r["review_key"]),
                csv(&r["decision"])
            ));
            if r["resolved_object_ref"].is_string() {
                let path = r["path"].as_str().ok_or("playlist_path")?;
                require(
                    !path.contains(['\r', '\n', '\0']) && !path.starts_with('#'),
                    "playlist_path_line_injection",
                )?;
                m3u.push_str(path);
                m3u.push('\n');
            } else {
                m3u.push_str("#UNRESOLVED_OR_EXCLUDED see plan.json\n");
            }
        }
    }
    Ok((report, m3u))
}
