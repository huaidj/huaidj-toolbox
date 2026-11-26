//! Source-bound position bridge; audio authority remains in verified preparation.
use super::*;
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    schema: String,
    origin: String,
    document: huaidj_batch_workflow::Document,
    playlist: Option<String>,
    selection: Vec<String>,
}
pub(super) fn input(a: &Args) -> Result<Option<Value>> {
    let (origin, path, playlist) = if let Some(run) = a.opt("--run") {
        require(
            a.opt("--inventory").is_none()
                && a.many("--source").is_empty()
                && a.many("--root").is_empty(),
            "playlist_audit_choose_saved_or_files",
        )?;
        let p = Path::new(run).join("organization-session.json");
        require(
            sha(&p)? == a.get("--session-sha")?,
            "playlist_saved_source_changed",
        )?;
        ("organization", p, None)
    } else if let (Some(ip), Some(id)) = (a.opt("--inventory"), a.opt("--playlist-id")) {
        require(
            a.many("--source").is_empty() && a.many("--root").is_empty(),
            "playlist_audit_choose_saved_or_files",
        )?;
        ("inventory_playlist", PathBuf::from(ip), Some(id.to_owned()))
    } else {
        return Ok(None);
    };
    let selection = a.many("--track-id");
    require(
        !selection.is_empty() && selection.len() == selection.iter().collect::<BTreeSet<_>>().len(),
        "playlist_explicit_unique_selection_required",
    )?;
    Ok(Some(json!(Input {
        schema: "mixtape.playlist-preparation-input.v1".into(),
        origin: origin.into(),
        document: huaidj_batch_workflow::Document {
            sha256: sha(&path)?,
            path
        },
        playlist,
        selection
    })))
}
fn binding(o: &inv::Object) -> Value {
    json!({"object_ref":o.input.object_ref,"track_id":o.input.historical_track_id,"uuid":o.input.historical_uuid,"source_namespace":o.input.source_namespace,"path":o.input.canonical_file_path,"protected":o.input.library_protected})
}
fn key(p: &str) -> String {
    p.replace('/', "\\").to_lowercase()
}
pub(super) fn derive(v: &Value) -> Result<Value> {
    let q: Input = serde_json::from_value(v.clone()).map_err(|e| e.to_string())?;
    require(
        q.schema == "mixtape.playlist-preparation-input.v1"
            && !q.selection.is_empty()
            && q.selection.len() == q.selection.iter().collect::<BTreeSet<_>>().len(),
        "playlist_input_contract",
    )?;
    let pin = ReadOnlyFile::open(&q.document.path)?;
    require(
        pin.fact()["sha256"] == q.document.sha256,
        "playlist_source_document_changed",
    )?;
    let (ip, mut positions) = if q.origin == "organization" {
        require(q.playlist.is_none(), "playlist_saved_scope")?;
        let report = organization::preparation_snapshot(
            q.document.path.parent().ok_or("playlist_session_parent")?,
            &q.document.sha256,
        )?;
        let ip = PathBuf::from(text(&report, "inventory")?);
        let i = inventory(&ip)?;
        let mut positions = Vec::new();
        let mut found = BTreeSet::new();
        for (at, row) in rows(&report, "objects")?.iter().enumerate() {
            let review = text(row, "review_key")?;
            let selected = q.selection.iter().any(|s| s == review);
            if selected {
                found.insert(review.to_owned());
            }
            if report["kind"] != "playlist" && !selected {
                continue;
            }
            let resolved = if report["kind"] == "playlist" {
                row["resolved_object_ref"].as_str()
            } else {
                row["object_ref"].as_str()
            };
            let target = resolved
                .and_then(|r| i.objects.iter().find(|o| o.input.object_ref == r))
                .map(binding);
            let state = if row["decision"] == "exclude" {
                "excluded"
            } else if row["decision"] == "held" {
                "held"
            } else if target.is_none() {
                row["migration_state"].as_str().unwrap_or("unresolved")
            } else if !selected {
                "not_selected"
            } else {
                "selected"
            };
            let list_index = if report["kind"] == "playlist" {
                review
                    .split(':')
                    .nth(1)
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or("playlist_review_key")?
            } else {
                0
            };
            positions.push(json!({"position_key":review,"playlist_index":list_index,"playlist":row["migration_playlist"].as_str().unwrap_or("保存曲库明确选择"),"ordinal":row["migration_ordinal"].as_u64().unwrap_or(at as u64),"state":state,"selected":selected,"binding":target,"source_row":row,"requested":row["migration_requested"],"candidates":row["migration_candidates"],"reason":row["review_reason"],"prepared_output":null}));
        }
        require(
            found.len() == q.selection.len(),
            "playlist_saved_review_key_missing",
        )?;
        (ip, positions)
    } else if q.origin == "inventory_playlist" {
        let i = inventory(&q.document.path)?;
        let list = q.playlist.as_ref().ok_or("playlist_id_required")?;
        let mut selected = BTreeSet::new();
        for choice in &q.selection {
            let found: Vec<_> = i
                .objects
                .iter()
                .filter(|o| {
                    o.input.object_ref == *choice
                        || o.input.historical_track_id.as_ref() == Some(choice)
                })
                .collect();
            require(found.len() == 1, "playlist_track_not_unique")?;
            selected.insert(found[0].input.object_ref.clone());
        }
        let mut placements: Vec<_> = i
            .placements
            .iter()
            .filter(|p| p.playlist_ref == *list)
            .collect();
        placements.sort_by_key(|p| p.ordinal);
        require(
            !placements.is_empty() && placements.len() <= 10000,
            "playlist_missing_empty_or_large",
        )?;
        let mut seen = BTreeSet::new();
        let mut positions = Vec::new();
        for (at, p) in placements.iter().enumerate() {
            let target = if p.object_refs.len() == 1 {
                i.objects
                    .iter()
                    .find(|o| o.input.object_ref == p.object_refs[0])
                    .map(binding)
            } else {
                None
            };
            let chosen = p.object_refs.iter().any(|r| selected.contains(r));
            for r in &p.object_refs {
                if selected.contains(r) {
                    seen.insert(r.clone());
                }
            }
            positions.push(json!({"position_key":format!("placement:{list}:{at}"),"playlist_index":0,"playlist":list,"ordinal":p.ordinal,"state":if p.object_refs.len()>1{"ambiguous"}else if chosen && target.is_some(){"selected"}else if target.is_none(){"missing"}else{"not_selected"},"selected":chosen,"binding":target,"requested":target,"candidates":p.object_refs,"source_row":{"placement":p,"requested":target,"manual_mapping_is_exact_match":false},"prepared_output":null}));
        }
        require(seen == selected, "playlist_selected_track_not_placed")?;
        (q.document.path.clone(), positions)
    } else {
        return Err("playlist_input_origin".into());
    };
    // One exact library identity can repeat; conflicting path identities are held before IO.
    let mut aliases = BTreeMap::<String, BTreeSet<String>>::new();
    for r in &positions {
        if r["state"] == "selected" {
            aliases
                .entry(key(text(&r["binding"], "path")?))
                .or_default()
                .insert(text(&r["binding"], "object_ref")?.into());
        }
    }
    for r in &mut positions {
        if r["state"] == "selected" && aliases[&key(text(&r["binding"], "path")?)].len() > 1 {
            r["state"] = json!("held_path_identity_conflict");
        }
    }
    let mut refs = Vec::new();
    let mut sources = Vec::new();
    let mut seen = BTreeSet::new();
    for r in &positions {
        if r["state"] == "selected" && seen.insert(text(&r["binding"], "object_ref")?.to_owned()) {
            refs.push(r["binding"]["object_ref"].clone());
            sources.push(r["binding"]["path"].clone());
        }
    }
    pin.check()?;
    Ok(
        json!({"schema":"mixtape.playlist-preparation-scope.v1","input":v,"inventory":{"path":ip,"sha256":sha(&ip)?},"positions":positions,"library_selected":refs,"sources":sources,"source_write":false,"rb_write":false}),
    )
}
pub(super) fn saved_input(q: &Value) -> Result<Option<Value>> {
    if q["playlist_input"].is_null() {
        return Ok(None);
    }
    let r = &q["playlist_input"];
    let p = Path::new(text(r, "path")?);
    require(sha(p)? == r["sha256"], "playlist_input_changed")?;
    Ok(Some(read(p)?))
}
pub(super) fn positions(q: &Value, objects: &[Value], items: &[Value]) -> Result<Vec<Value>> {
    let Some(input) = saved_input(q)? else {
        return Ok(vec![]);
    };
    let scope = derive(&input)?;
    let mut out = rows(&scope, "positions")?.clone();
    let selected = q["selected_keys"]
        .as_array()
        .ok_or("playlist_tag_selection")?;
    for r in &mut out {
        if r["state"] != "selected" {
            continue;
        }
        let found = objects.iter().find(|o| {
            o["library_identity"]["object_ref"] == r["binding"]["object_ref"]
                && o["path"]
                    .as_str()
                    .zip(r["binding"]["path"].as_str())
                    .is_some_and(|(a, b)| key(a) == key(b))
        });
        let Some(o) = found else {
            r["state"] = json!("source_unavailable");
            continue;
        };
        r["tag_key"] = o["key"].clone();
        let result = items.iter().find(|i| i["key"] == o["key"]);
        r["state"] = json!(if o["decision"]["action"] == "hold" {
            "held_tag_decision"
        } else if !selected.is_empty() && !selected.contains(&o["key"]) {
            "not_selected_for_preparation"
        } else if let Some(i) = result {
            if i["row"]["state"] == "success" {
                "matched"
            } else {
                i["row"]["state"].as_str().unwrap_or("output_unavailable")
            }
        } else if o["decision"].is_null() {
            "unreviewed"
        } else {
            "reviewed_not_prepared"
        });
        if r["state"] == "matched" {
            let i = result.ok_or("playlist_result")?;
            r["prepared_output"] =
                json!({"path":i["row"]["ready"]["path"],"sha256":i["row"]["ready"]["sha256"]});
            r["preparation_evidence"] = i["batch_evidence"].clone();
        }
    }
    Ok(out)
}
pub(super) fn ordered(positions: &[Value]) -> Result<Value> {
    let mut groups = BTreeMap::<u64, Vec<Value>>::new();
    for p in positions {
        groups
            .entry(p["playlist_index"].as_u64().ok_or("playlist_index")?)
            .or_default()
            .push(p.clone());
    }
    let mut lists = Vec::new();
    for (index, entries) in groups {
        lists.push(json!({"playlist_index":index,"playlist":entries[0]["playlist"],"entries":entries,"protected_export":true}));
    }
    Ok(
        json!({"schema":"mixtape.ordered-prepared-playlists.v1","playlists":lists,"source_write":false,"rb_write":false}),
    )
}
pub(super) fn summary(positions: &[Value], execution: &str) -> Value {
    let available = positions
        .iter()
        .filter(|p| matches!(p["state"].as_str(), Some("matched" | "available")))
        .count();
    let (status, code) = if execution == "cancelled" {
        ("cancelled", 5)
    } else if !positions.is_empty() && available == positions.len() && execution == "completed" {
        ("completed", 0)
    } else if available > 0 {
        ("partial", 4)
    } else if execution == "failed" {
        ("failed", 3)
    } else {
        ("held", 4)
    };
    json!({"status":status,"exit_code":code,"available":available,"positions":positions.len(),"held":positions.len()-available})
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_ready_positions_and_missing_are_partial_even_when_audio_completed() {
        let p = vec![
            json!({"state":"matched","ordinal":0}),
            json!({"state":"missing","ordinal":1}),
            json!({"state":"matched","ordinal":2}),
        ];
        assert_eq!(
            summary(&p, "completed"),
            json!({"status":"partial","exit_code":4,"available":2,"positions":3,"held":1})
        );
        assert_eq!(summary(&p, "cancelled")["status"], "cancelled");
        let o = ordered(
            &p.iter()
                .cloned()
                .map(|mut x| {
                    x["playlist_index"] = json!(0);
                    x["playlist"] = json!("原名 é 中文");
                    x
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(o["playlists"][0]["entries"][2]["ordinal"], 2);
        assert_eq!(o["playlists"][0]["playlist"], "原名 é 中文");
    }
}
pub(super) fn batch_playlists(
    q: &Value,
    dir: &Path,
    active: &[String],
    objects: &[Value],
) -> Result<Vec<Value>> {
    let positions = positions(q, objects, &[])?;
    if positions.is_empty() {
        return Ok(vec![]);
    }
    let lists = ordered(&positions)?;
    let mut out = Vec::new();
    for (index, list) in rows(&lists, "playlists")?.iter().enumerate() {
        let entries=rows(list,"entries")?.iter().map(|r|{let active=r["tag_key"].as_str().is_some_and(|k|active.iter().any(|a|a==k));json!({"path":if active{r["binding"]["path"].clone()}else{Value::Null},"title":if active{Value::Null}else{json!(format!("__held_playlist_position_{}_{}__",q["playlist_input"]["sha256"],r["position_key"]))},"artist":if active{Value::Null}else{json!("__held_position_unresolved__")},"version":null,"track_id":null,"database_uuid":null,"source_namespace":null})}).collect::<Vec<_>>();
        let doc = json!({"schema":"mixtape.playlist-migration-request.v1","playlist":list["playlist"],"entries":entries});
        let path = dir.join(format!("active-playlist-{index:03}.json"));
        if path.exists() {
            require(read(&path)? == doc, "playlist_active_document_changed")?;
        } else {
            save(&path, &doc)?;
        }
        out.push(json!({"path":path,"sha256":sha(&path)?,"format":"json","name":list["playlist"]}));
    }
    Ok(out)
}
