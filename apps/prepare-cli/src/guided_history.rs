//! Inventory/coverage adapters feed the existing source/review/queue writer.
use super::*;
use huaidj_identity_cover::{history::Decision, public_source::origin};
fn checked_origin<T>(
    v: std::result::Result<T, huaidj_identity_cover::public_source::transport::Fault>,
) -> Result<T> {
    v.map_err(|e| format!("{}:{}", e.reason, e.stage))
}
fn store(dir: &Path, root: &Path, name: &str, mut v: Value) -> Result<Value> {
    v["owned_workdir"] = json!(root);
    v["session"] = json!(dir);
    checked_origin(origin::seal_history_document(root, dir, &mut v))?;
    save(&dir.join(name), &v)?;
    Ok(v)
}
pub(super) fn load(dir: &Path, root: &Path) -> Result<(Value, Vec<Value>)> {
    huaidj_audio_prepare::validate_owned_output(root, dir)?;
    let reviewed = if dir.join("history-review.json").is_file() {
        dir.join("history-review.json")
    } else {
        dir.join("history-source-log.json")
    };
    let mut attempts = vec![];
    let mut source_batch = Value::Null;
    let mut prior_review_revisions=Value::Null;
    let (path, decisions) = if reviewed.is_file() {
        let review = read(&reviewed)?;
        checked_origin(origin::verify_history_document(root, dir, &review))?;
        attempts = review["attempts"].as_array().cloned().unwrap_or_default();
        source_batch = review["source_batch"].clone();
        prior_review_revisions=review["prior_review_revisions"].clone();
        for attempt in &attempts {
            require(
                sha(&PathBuf::from(text(attempt, "session")?).join("source-result.json"))?
                    == attempt["result_sha256"],
                "history_source_log_changed",
            )?;
        }
        let path = PathBuf::from(text(&review, "ledger")?);
        require(
            sha(&path)? == review["ledger_sha256"],
            "history_ledger_changed",
        )?;
        (path, rows(&review, "decisions")?.clone())
    } else {
        (dir.join("history-ledger.json"), vec![])
    };
    huaidj_audio_prepare::validate_owned_output(root, &path)?;
    let mut v = read(&path)?;
    checked_origin(origin::verify_history_document(
        root,
        path.parent().ok_or("history_parent")?,
        &v,
    ))?;
    for (field, pin) in [
        ("inventory", "inventory_sha256"),
        ("audit", "audit_sha256"),
        ("catalog", "catalog_sha256"),
    ] {
        let reference=json!({"path":v[field],"sha256":v[pin]});
        let (_,physical)=metadata::pinned(&reference).map_err(|e|if e=="pinned_metadata_document_changed" {"history_input_changed".into()}else{e})?;
        if json!(physical)!=v[field] {
            // The signed source stays untouched. Only this in-memory view and
            // newly created sessions use the verified physical input path.
            v["relocated_input_refs"][field]=reference;
            v[field]=json!(physical);
        }
    }
    v["attempts"] = json!(attempts);
    v["source_batch"] = source_batch;
    v["prior_review_revisions"]=prior_review_revisions;
    Ok((v, decisions))
}
pub(super) fn scoped_rows(v:&Value,field:&str)->Vec<Value> {
    let mut objects = v[field].as_array().cloned().unwrap_or_default();
    if let Some(scope)=v["worklist_scope"]["objects"].as_array() {
        let refs=scope.iter().filter_map(|s|s["object_ref"].as_str()).collect::<BTreeSet<_>>();
        objects.retain(|o|o["object_ref"].as_str().is_some_and(|r|refs.contains(r)));
    }
    objects
}
fn report(v: &Value, decisions: &[Value], session: &Path) -> Value {
    let mut objects=scoped_rows(v,"objects");
    let existing=scoped_rows(v,"existing_objects");
    let scope_refs=v["worklist_scope"]["objects"].as_array().map(|a|a.iter().filter_map(|r|r["object_ref"].as_str()).collect::<BTreeSet<_>>());
    let visible_decisions=decisions.iter().filter(|d|scope_refs.as_ref().map_or(true,|refs|d["object_ref"].as_str().is_some_and(|r|refs.contains(r)))).collect::<Vec<_>>();
    for row in &mut objects {
        if let Some(d) = decisions
            .iter()
            .find(|d| d["object_ref"] == row["object_ref"])
        {
            row["history"]["decision"] = d["decision"].clone();
            row["history"]["review"] = d.clone();
        }
    }
    for row in &mut objects {
        row["history"]["source_attempts"] = json!(v["attempts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["track_id"] == row["track_id"])
            .collect::<Vec<_>>());
    }
    json!({"status":"history_cover_worklist","playlists":v["playlists"],"placements":v["placements"],"worklist_scope":v["worklist_scope"],"library_summary":v["library_summary"],"metadata_lookup":v["metadata_lookup"],"session":session,"inventory":v["inventory"],"history_ledger":v["session"],"history_session":session,"objects":objects,"existing_objects":existing,"counts":v["counts"],"category_counts":v["category_counts"],"missing_rows":v["missing_rows"],"existing_reference_rows":v["existing_reference_rows"],"decisions":visible_decisions,"saved_decisions":decisions,"outside_scope_decisions":decisions.len()-visible_decisions.len(),"eligible":0,"audio_read_attempts":0,"network_requests":0,"source_write":false,"rb_write":false,"summary_text":format!("当前库/歌单范围缺图{}条；已有图片引用{}条（当前图片文件未重新核验）。精确源图须新CAS和用途复核；仅标签保持held，拒绝/未查排除。分类、完整歌单位置与全库覆盖分别保留；决定不自动授权写入。",v["missing_rows"],v["existing_reference_rows"])})
}
fn attach_holds(out: &mut Value, held: &[Value]) {
    out["preview_holds"] = json!(held);
    if let Some(objects) = out["objects"].as_array_mut() {
        for row in objects {
            if let Some(reason) = held
                .iter()
                .find(|r| r["track_id"] == row["track_id"] && r["uuid"] == row["uuid"])
            {
                row["history"]["preview_hold"] = reason.clone();
            }
        }
    }
}
// Enrich only the newly built history. A prior audit, signed ledger or saved
// review remains an immutable input; a declared RB length is matching metadata,
// never a decoded audio measurement or a quality conclusion.
fn inventory_declared_duration(v: &mut Value, i: &inv::Inventory, inventory_ref: &Value) -> Result<()> {
    require(inventory_ref["path"].is_string() && inventory_ref["sha256"].as_str().is_some_and(|s|s.len()==64 && s.bytes().all(|b|b.is_ascii_hexdigit())), "history_duration_inventory_binding")?;
    let (mut filled,mut preserved,mut unknown)=(0usize,0usize,0usize);
    for target in v["objects"].as_array_mut().ok_or("history_duration_objects")? {
        let mut raw=target.clone();raw.as_object_mut().ok_or("history_duration_row")?.remove("history");
        let matches=i.objects.iter().filter(|o|json!(o.input.object_ref)==raw["object_ref"]).collect::<Vec<_>>();
        require(matches.len()==1 && row(matches[0])==raw, "history_duration_inventory_mismatch")?;
        let history=target["history"].as_object_mut().ok_or("history_duration_history")?;
        let metadata=history.entry("raw_metadata").or_insert(Value::Null);
        if metadata.get("seconds").is_some_and(|s|!s.is_null()) {
            // Even an invalid existing value is preserved; this lookup does not
            // resolve disagreements or convert old declarations into measurements.
            preserved+=1;continue;
        }
        if !metadata.is_null() && !metadata.is_object() {unknown+=1;continue;}
        let Some(seconds)=matches[0].input.source_assertions["original_row"]["Length"].as_u64().filter(|s|(1..=86400).contains(s)) else {unknown+=1;continue;};
        if metadata.is_null() {*metadata=json!({});}
        metadata["seconds"]=json!(seconds);
        metadata["seconds_provenance"]=json!({"source":"rekordbox_declared_integer_seconds","field":"djmdContent.Length","unit":"seconds","inventory":inventory_ref,"audio_measurement":false,"quality_claim":false});
        filled+=1;
    }
    v["metadata_lookup"]=json!({"source":"rekordbox_declared_integer_seconds","scope":"new_ledger_missing_reference_rows","filled":filled,"preserved_non_null":preserved,"unknown":unknown,"audio_read_attempts":0,"network_requests":0,"audio_measurement":false,"quality_claim":false});
    Ok(())
}
#[cfg(test)] mod duration_tests {
    use super::*;
    /// Loud-skip guard for tests that need an owned on-disk scratch root.
    /// Set `MIXTAPE_TEST_DATA_ROOT` to a directory this suite may write into
    /// (example: `D:/mixtape-tests`); unset -> prints a SKIPPED notice and
    /// returns None. `MIXTAPE_TEST_DATA_ROOT_REQUIRED=1` fails instead.
    fn owned_root(case: &str) -> Option<PathBuf> {
        if let Some(value) = std::env::var_os("MIXTAPE_TEST_DATA_ROOT") {
            if !value.is_empty() {
                return Some(PathBuf::from(value));
            }
        }
        if std::env::var_os("MIXTAPE_TEST_DATA_ROOT_REQUIRED").as_deref()
            == Some(std::ffi::OsStr::new("1"))
        {
            panic!(
                "missing MIXTAPE_TEST_DATA_ROOT for {case}: set it to the owned scratch root (example: D:\\mixtape-tests)"
            );
        }
        eprintln!(
            "SKIPPED {case}: MIXTAPE_TEST_DATA_ROOT is not set.\n  \
             Set it to the owned scratch root this suite may write into, e.g.\n    \
             cmd.exe:    set \"MIXTAPE_TEST_DATA_ROOT=D:\\mixtape-tests\"\n    \
             PowerShell: $env:MIXTAPE_TEST_DATA_ROOT = 'D:\\mixtape-tests'\n  \
             With it unset these file-writing tests skip by design; set \
             MIXTAPE_TEST_DATA_ROOT_REQUIRED=1 to fail instead."
        );
        None
    }

    fn input(id:&str,path:&str,length:Value) -> inv::ObjectInput {
        let mut protected=inv::Protected::unknown();
        protected.title=inv::Observation::known(json!(format!("原文 é Ａ 😀 {id}")));
        protected.artist=inv::Observation::known(json!("Artist"));protected.album=inv::Observation::known(json!("Album"));
        protected.manual_rating=inv::Observation::known(json!(4));protected.notes=inv::Observation::known(json!("原备注 é Ａ 😀"));
        protected.cues=inv::Observation::known(json!([{"position":1.25,"color":4}]));protected.grid=inv::Observation::known(json!({"bpm":120.0}));
        inv::ObjectInput{object_ref:format!("rb-{id}-u{id}"),source_namespace:format!("readonly_database:{}","a".repeat(64)),canonical_file_path:path.into(),expected_before:inv::ExpectedBefore{size:None,mtime_ns:None,full_sha256:None,file_identity:None},historical_track_id:Some(id.into()),historical_uuid:Some(format!("u{id}")),file_tags:inv::Observation::unknown(),library_protected:protected,source_assertions:json!({"original_row":{"ID":id,"UUID":format!("u{id}"),"FolderPath":path,"ImagePath":"","Length":length}}),quality_observation:inv::Observation::unknown(),scanner_report_sha256:None,uncertainty:vec![]}
    }
    fn inventory_from(objects:Vec<inv::ObjectInput>,source_assertions:Value) -> inv::Inventory {
        let input=inv::SnapshotInput{schema:"mixtape.inventory-input.v1".into(),source_kind:inv::SourceKind::HistoricalExport,observed_at:None,version:Some("rekordbox_active_membership.1".into()),objects,placements:vec![],source_assertions};
        let bytes=serde_json::to_vec(&input).unwrap();inv::parse_snapshot(&bytes,&inv::hash(&bytes),inv::SourceKind::HistoricalExport).unwrap()
    }
    fn one(length:Value,metadata:Value) -> (inv::Inventory,Value,Value) {
        let i=inventory_from(vec![input("1","F:/not-opened/known.mp3",length)],json!({}));
        let mut r=super::super::row(&i.objects[0]);
        r["history"]=json!({"raw_metadata":metadata,"excluded":false,"decision":"unknown","eligible":false,"candidates":[],"audio_snapshot_sha256":null});
        (i,json!({"objects":[r]}),json!({"path":"F:/owned/inventory-active.json","sha256":"a".repeat(64)}))
    }
    #[test] fn declared_seconds_accept_only_bounded_integers_without_audio_claims() {
        let metadata=json!({"title":"旧元数据 é Ａ 😀","artist":"Artist","album":"Album","other":{"preserve":true}});
        for seconds in [1,334,86400] {
            let (i,mut v,pin)=one(json!(seconds),metadata.clone());let old=v["objects"][0].clone();
            inventory_declared_duration(&mut v,&i,&pin).unwrap();
            let m=&v["objects"][0]["history"]["raw_metadata"];
            assert_eq!(m["seconds"],seconds);
            for field in ["title","artist","album","other"] {assert_eq!(m[field],metadata[field]);}
            assert_eq!(m["seconds_provenance"],json!({"source":"rekordbox_declared_integer_seconds","field":"djmdContent.Length","unit":"seconds","inventory":pin,"audio_measurement":false,"quality_claim":false}));
            let mut after=v["objects"][0].clone();after["history"]["raw_metadata"]=metadata.clone();assert_eq!(after,old);
            assert_eq!(v["metadata_lookup"]["filled"],1);assert_eq!(v["metadata_lookup"]["preserved_non_null"],0);assert_eq!(v["metadata_lookup"]["unknown"],0);
            assert_eq!(v["metadata_lookup"]["audio_measurement"],false);assert_eq!(v["metadata_lookup"]["quality_claim"],false);assert_eq!(v["metadata_lookup"]["audio_read_attempts"],0);
        }
        for invalid in [Value::Null,json!(0),json!(-1),json!("334"),json!(334.0),json!(true),json!(86401),json!(u64::MAX),json!([]),json!({})] {
            let (i,mut v,pin)=one(invalid.clone(),metadata.clone());inventory_declared_duration(&mut v,&i,&pin).unwrap();
            assert_eq!(v["objects"][0]["history"]["raw_metadata"],metadata,"invalid Length: {invalid}");assert_eq!(v["metadata_lookup"]["filled"],0);assert_eq!(v["metadata_lookup"]["unknown"],1);
        }
        let (mut i,mut v,pin)=one(json!(334),metadata.clone());i.objects[0].input.source_assertions["original_row"].as_object_mut().unwrap().remove("Length");
        inventory_declared_duration(&mut v,&i,&pin).unwrap();assert_eq!(v["objects"][0]["history"]["raw_metadata"],metadata);assert_eq!(v["metadata_lookup"]["unknown"],1);
    }
    #[test] fn any_nonnull_seconds_and_nonobject_metadata_remain_unchanged() {
        for value in [json!(123),json!(234.25),json!("invalid"),json!(false),json!(0),json!(-1),json!([]),json!({}),json!(u64::MAX)] {
            let metadata=json!({"seconds":value,"seconds_provenance":{"legacy":true},"title":"保留","other":[1,2]});
            let (i,mut v,pin)=one(json!(334),metadata.clone());let old_bytes=serde_json::to_vec(&metadata).unwrap();
            inventory_declared_duration(&mut v,&i,&pin).unwrap();assert_eq!(serde_json::to_vec(&v["objects"][0]["history"]["raw_metadata"]).unwrap(),old_bytes);
            assert_eq!(v["metadata_lookup"]["preserved_non_null"],1);assert_eq!(v["metadata_lookup"]["filled"],0);
        }
        for metadata in [json!("old"),json!(false),json!(123),json!([])] {
            let (i,mut v,pin)=one(json!(334),metadata.clone());inventory_declared_duration(&mut v,&i,&pin).unwrap();
            assert_eq!(v["objects"][0]["history"]["raw_metadata"],metadata);assert_eq!(v["metadata_lookup"]["unknown"],1);
        }
        for metadata in [Value::Null,json!({"seconds":null,"title":"保留"})] {
            let (i,mut v,pin)=one(json!(334),metadata.clone());inventory_declared_duration(&mut v,&i,&pin).unwrap();
            assert_eq!(v["objects"][0]["history"]["raw_metadata"]["seconds"],334);assert_eq!(v["metadata_lookup"]["filled"],1);
            if metadata.is_object() {assert_eq!(v["objects"][0]["history"]["raw_metadata"]["title"],"保留");}
        }
    }
    #[test] fn duration_requires_unique_exact_inventory_row_and_bound_input() {
        let (i,v,pin)=one(json!(334),json!({}));
        for field in ["object_ref","track_id","uuid","path","title","protected","expected_before","cover_path","identity_state"] {
            let mut changed=v.clone();changed["objects"][0][field]=json!("foreign");
            assert_eq!(inventory_declared_duration(&mut changed,&i,&pin).unwrap_err(),"history_duration_inventory_mismatch","field {field}");
        }
        let mut extra=v.clone();extra["objects"][0]["unsigned_extra"]=json!(true);assert_eq!(inventory_declared_duration(&mut extra,&i,&pin).unwrap_err(),"history_duration_inventory_mismatch");
        let mut duplicate=i.clone();duplicate.objects.push(i.objects[0].clone());assert_eq!(inventory_declared_duration(&mut v.clone(),&duplicate,&pin).unwrap_err(),"history_duration_inventory_mismatch");
        for invalid in [json!({"path":pin["path"],"sha256":"wrong"}),json!({"sha256":pin["sha256"]})] {
            assert_eq!(inventory_declared_duration(&mut v.clone(),&i,&invalid).unwrap_err(),"history_duration_inventory_binding");
        }
    }
    fn args(run:&Path) -> Args {let mut a=Args::default();a.0.insert("--run".into(),vec![run.to_string_lossy().into_owned()]);a}
    fn fixture() -> Option<(PathBuf,PathBuf,Vec<(PathBuf,Vec<u8>)>)> {
        let base=owned_root("guided_history::fixture")?;fs::create_dir_all(&base).unwrap();let root=unique_dir(&base,"saved-history").unwrap();
        let library=root.join("library");fs::create_dir(&library).unwrap();
        let objects=vec![input("1","F:/not-opened/one.mp3",json!(334)),input("2","F:/not-opened/two.mp3",json!(234)),input("3","F:/not-opened/denied.mp3",json!(120)),input("4","F:/not-opened/outside.mp3",json!(75)),input("5","f:/NOT-OPENED/denied.mp3",json!(120))];
        let catalog=library.join("catalog.json");save(&catalog,&json!({"database_sha256":"a".repeat(64),"tables":{"djmdContent":objects.iter().map(|o|o.source_assertions["original_row"].clone()).collect::<Vec<_>>(),"djmdPlaylist":[{"ID":"p","Name":"Downtempo é 😀","Attribute":0,"ParentID":"root"},{"ID":"q","Name":"中文","Attribute":0,"ParentID":"root"},{"ID":"r","Name":"范围外","Attribute":0,"ParentID":"root"},{"ID":"empty","Name":"空歌单","Attribute":0,"ParentID":"root"}],"djmdSongPlaylist":[{"PlaylistID":"p","ContentID":"1","TrackNo":1},{"PlaylistID":"p","ContentID":"1","TrackNo":2},{"PlaylistID":"p","ContentID":"2","TrackNo":3},{"PlaylistID":"p","ContentID":"missing","TrackNo":4},{"PlaylistID":"p","ContentID":"3","TrackNo":5},{"PlaylistID":"q","ContentID":"2","TrackNo":1},{"PlaylistID":"q","ContentID":"5","TrackNo":2},{"PlaylistID":"r","ContentID":"4","TrackNo":1}]}})).unwrap();
        let mut i=inventory_from(objects,json!({"catalog_sha256":sha(&catalog).unwrap(),"database_sha256":"a".repeat(64)}));
        let membership=inv::SnapshotInput{schema:"mixtape.inventory-input.v1".into(),source_kind:inv::SourceKind::HistoricalExport,observed_at:None,version:Some("rekordbox_active_membership.1".into()),objects:i.objects.iter().map(|o|o.input.clone()).collect(),placements:rekordbox::active_placements(&read(&catalog).unwrap(),&i).unwrap(),source_assertions:i.source_assertions.clone()};
        let bytes=serde_json::to_vec(&membership).unwrap();i=inv::parse_snapshot(&bytes,&inv::hash(&bytes),inv::SourceKind::HistoricalExport).unwrap();
        let ip=library.join("inventory-active.json");save(&ip,&serde_json::to_value(&i).unwrap()).unwrap();let raw=i.objects.iter().map(super::super::row).collect::<Vec<_>>();
        let references=raw.iter().map(|r|json!({"object_ref":r["object_ref"],"id":r["track_id"],"uuid":r["uuid"],"path":r["path"],"category":if r["track_id"]=="3"{"path_permission_denied"}else{"source_index_not_covered_no_candidate_found"},"audio_readability":if r["track_id"]=="3"{"permission_denied"}else{"readable_size_matches_snapshot"},"audio_snapshot_sha256":null,"candidates":[],"metadata":{"title":r["title"],"artist":r["artist"],"album":r["album"]}})).collect::<Vec<_>>();
        let ap=library.join("legacy-audit.json");let audit=json!({"summary":{"schema":"MixtapeOfflineCoverCoverageAudit.v1.1","source_DB_sha256":"a".repeat(64),"catalog_rows":5,"empty_reference_rows":5},"missing_references":references});save(&ap,&audit).unwrap();
        // Create an upgrade fixture through the original production builder and
        // signer once. No saved document is edited or re-signed to invent activity.
        let mut legacy=huaidj_identity_cover::history::build(&raw,&audit).unwrap();
        for (field,path) in [("inventory",&ip),("audit",&ap),("catalog",&catalog)] {legacy[field]=json!(path);legacy[format!("{field}_sha256")]=json!(sha(path).unwrap());}
        legacy["artwork_root"]=Value::Null;legacy["existing_objects"]=json!([]);
        let choices=worklist::playlists(&ip,&i).unwrap();legacy["playlists"]=json!(choices);legacy["placements"]=json!(i.placements);
        let scope_rows=legacy["objects"].as_array().unwrap().clone();legacy["worklist_scope"]=worklist::scope_many(&i,&choices,&scope_rows,&["p".into(),"q".into()]).unwrap();
        let dir=unique_dir(&root,"legacy-history").unwrap();store(&dir,&root,"history-ledger.json",legacy).unwrap();
        let files=[ip,ap,catalog,dir.join("history-ledger.json")].into_iter().map(|p|{let bytes=fs::read(&p).unwrap();(p,bytes)}).collect();Some((root,dir,files))
    }
    #[test] fn saved_review_and_source_batch_gain_declared_duration_without_rewriting_inputs_or_scope() {
        let Some((root,legacy,mut old_files))=fixture() else {return;};let (old,_)=load(&legacy,&root).unwrap();let old_scope=old["worklist_scope"].clone();
        assert!(old["objects"].as_array().unwrap().iter().all(|r|r["history"]["raw_metadata"].get("seconds").is_none()));
        let mut a=args(&legacy);a.0.insert("--track-id".into(),vec!["2".into()]);a.0.insert("--decision".into(),vec!["wrong".into()]);a.0.insert("--review".into(),vec!["旧候选身份不一致 é 😀".into()]);a.0.insert("--role".into(),vec!["source_image".into()]);
        let reviewed=review(&a,&root).unwrap();let review_dir=PathBuf::from(text(&reviewed,"history_session").unwrap());let prior=load(&review_dir,&root).unwrap().1[0].clone();
        old_files.push((review_dir.join("history-review.json"),fs::read(review_dir.join("history-review.json")).unwrap()));
        let mut b=args(&review_dir);b.0.insert("--route".into(),vec!["offline".into()]);let batch=source_batch(&b,&root).unwrap();let batch_dir=PathBuf::from(text(&batch,"history_session").unwrap());
        let (before,decisions)=load(&batch_dir,&root).unwrap();assert_eq!(decisions,vec![prior.clone()]);assert_eq!(before["attempts"].as_array().unwrap().len(),1);assert_eq!(before["attempts"][0]["track_id"],"1");assert_eq!(before["source_batch"]["completed_this_run"],1);assert_eq!(batch["network_requests"],0);
        let result=Path::new(text(&before["attempts"][0],"session").unwrap()).join("source-result.json");old_files.push((result.clone(),fs::read(&result).unwrap()));
        old_files.push((batch_dir.join("history-source-log.json"),fs::read(batch_dir.join("history-source-log.json")).unwrap()));
        // Retain a real prior CLI review in a new, controlled signed checkpoint.
        // This tests carry-forward without changing either saved review or batch.
        let mut carried=before.clone();carried["prior_review_revisions"]=json!([prior]);let head=batch_checkpoint(&root,&carried,&decisions,&before["source_batch"]).unwrap();
        old_files.push((head.join("history-source-log.json"),fs::read(head.join("history-source-log.json")).unwrap()));
        let mut next=args(&head);next.0.insert("--playlist-id".into(),vec!["q".into(),"p".into()]);let outcome=scope(&next,&root).unwrap();let current=PathBuf::from(text(&outcome,"history_session").unwrap());let (new,retained)=load(&current,&root).unwrap();
        assert_eq!(retained,decisions);assert_eq!(new["attempts"],before["attempts"]);assert_eq!(new["source_batch"],before["source_batch"]);assert_eq!(new["prior_review_revisions"],carried["prior_review_revisions"]);assert_eq!(new["worklist_scope"],old_scope);
        assert_eq!(outcome["objects"].as_array().unwrap().len(),4);assert_eq!(outcome["worklist_scope"]["positions"].as_array().unwrap().len(),7);assert_eq!(outcome["worklist_scope"]["eligible_ids"],json!(["1","2"]));assert_eq!(outcome["worklist_scope"]["holds"].as_array().unwrap().len(),2);
        assert_eq!(outcome["metadata_lookup"]["filled"],5);assert_eq!(outcome["metadata_lookup"]["preserved_non_null"],0);assert_eq!(outcome["metadata_lookup"]["unknown"],0);assert_eq!(outcome["audio_read_attempts"],0);assert_eq!(outcome["network_requests"],0);assert_eq!(outcome["eligible"],0);assert_eq!(new["source_write"],false);assert_eq!(new["rb_write"],false);
        for old_row in old["objects"].as_array().unwrap() {
            let new_row=new["objects"].as_array().unwrap().iter().find(|r|r["object_ref"]==old_row["object_ref"]).unwrap();
            let mut unchanged=new_row.clone();unchanged["history"]["raw_metadata"]=old_row["history"]["raw_metadata"].clone();assert_eq!(unchanged,*old_row);
            assert_eq!(new_row["history"]["raw_metadata"]["seconds_provenance"]["inventory"],json!({"path":new["inventory"],"sha256":new["inventory_sha256"]}));
        }
        let known=new["objects"].as_array().unwrap().iter().find(|r|r["track_id"]=="1").unwrap();assert_eq!(online_cover::metadata(known).duration_ms,Some(334000));
        let observation=cover_duration::cached_observe(known,&root,&root,&root.join("no-cancel.json")).unwrap();assert_eq!(observation["state"],"not_needed");assert_eq!(observation["audio_read_attempts"],0);assert_eq!(observation["current_audio_read_attempts"],0);assert_eq!(cover_query_metadata(known,&observation).unwrap()["duration_ms"],334000);
        for (path,bytes) in &old_files {assert_eq!(fs::read(path).unwrap(),*bytes,"old document changed: {}",path.display());}
        let mut denied=args(&current);denied.0.insert("--track-id".into(),vec!["5".into()]);assert_eq!(source(&denied,&root).unwrap_err(),"history_denied_unchecked_excluded_no_audio_or_source_attempt");
        next.0.insert("--playlist-id".into(),vec!["p".into(),"p".into()]);assert_eq!(scope(&next,&root).unwrap_err(),"worklist_playlist_selection_invalid");next.0.insert("--playlist-id".into(),vec!["missing".into()]);assert_eq!(scope(&next,&root).unwrap_err(),"worklist_exact_playlist_required");
        next.0.insert("--playlist-id".into(),vec!["empty".into()]);let empty=scope(&next,&root).unwrap();assert_eq!(empty["objects"],json!([]));assert_eq!(empty["worklist_scope"]["eligible_ids"],json!([]));assert_eq!(empty["saved_decisions"],json!(decisions));
        let ip=PathBuf::from(text(&new,"inventory").unwrap());let bytes=fs::read(&ip).unwrap();fs::write(&ip,[bytes.as_slice(),b" "].concat()).unwrap();assert_eq!(scope(&args(&current),&root).unwrap_err(),"history_input_changed");fs::write(&ip,&bytes).unwrap();
        for (path,bytes) in old_files {assert_eq!(fs::read(&path).unwrap(),bytes,"old document changed: {}",path.display());}
    }
}
pub(super) fn ledger(a: &Args, root: &Path) -> Result<Value> {
    let ip = a.path("--inventory")?;
    // Keep the exact inventory lease through derivation and signing, rather than
    // pairing rows read earlier with a subsequently changed document's hash.
    let inventory_pin=ReadOnlyFile::open(&ip)?;
    let i=inv::read_inventory(&inventory_pin.raw_limit(32*1024*1024)?)?;
    let inventory_ref=json!({"path":ip,"sha256":inventory_pin.fact()["sha256"]});
    let ap = a.path("--coverage-audit")?;
    let audit = read(&ap)?;
    let cat = ip.parent().ok_or("inventory_parent")?.join("catalog.json");
    let catalog = read(&cat)?;
    require(
        i.source_assertions["catalog_sha256"] == json!(sha(&cat)?)
            && audit["summary"]["source_DB_sha256"] == catalog["database_sha256"],
        "history_snapshot_binding",
    )?;
    let raw = i.objects.iter().map(row).collect::<Vec<_>>();
    let mut v = huaidj_identity_cover::history::build(&raw, &audit)?;
    inventory_declared_duration(&mut v,&i,&inventory_ref)?;
    v["existing_objects"]=json!(raw.iter().filter(|r|r["cover_path"].as_str().is_some_and(|p|!p.is_empty())).map(|r|{let mut r=r.clone();r["cover_state"]=json!("existing_reference_unverified_current_image");r}).collect::<Vec<_>>());
    let dir = unique_dir(root, "history-cover")?;
    v["inventory"] = json!(ip);
    v["inventory_sha256"] = inventory_ref["sha256"].clone();
    v["audit"] = json!(ap);
    v["audit_sha256"] = json!(sha(&ap)?);
    v["catalog"] = json!(cat);
    v["catalog_sha256"] = json!(sha(&cat)?);
    v["artwork_root"] = json!(a.opt("--artwork-root"));
    let choices=worklist::playlists(&ip,&i)?;
    v["playlists"]=json!(choices);
    v["placements"]=json!(i.placements);
    let missing=rows(&v,"objects")?.iter().map(|r|(r["object_ref"].as_str().unwrap_or(""),r)).collect::<BTreeMap<_,_>>();
    let scope_objects=raw.iter().map(|r|json!({"object_ref":r["object_ref"],"track_id":r["track_id"],"uuid":r["uuid"],"path":r["path"],"history":{"excluded":missing.get(r["object_ref"].as_str().unwrap_or("")).is_some_and(|m|m["history"]["excluded"]==true)}})).collect::<Vec<_>>();
    let selected_playlists=worklist::requested(a,&json!({}))?;
    v["worklist_scope"]=worklist::scope_many(&i,&choices,&scope_objects,&selected_playlists)?;
    v["library_summary"]=json!({"missing_rows":v["missing_rows"],"existing_reference_rows":v["existing_reference_rows"],"counts":v["counts"],"category_counts":v["category_counts"]});
    if !selected_playlists.is_empty() {
        let selected=scoped_rows(&v,"objects");
        let mut counts=BTreeMap::<String,usize>::new();let mut categories=BTreeMap::<String,usize>::new();
        for o in &selected {*counts.entry(text(&o["history"],"state")?.into()).or_default()+=1;*categories.entry(text(&o["history"],"audit_category")?.into()).or_default()+=1;}
        let referenced=v["worklist_scope"]["objects"].as_array().map_or(0,Vec::len);
        v["missing_rows"]=json!(selected.len());v["existing_reference_rows"]=json!(referenced.saturating_sub(selected.len()));v["counts"]=json!(counts);v["category_counts"]=json!(categories);
    }
    inventory_pin.check()?;
    let v = store(&dir, root, "history-ledger.json", v)?;
    finish(&dir, report(&v, &[], &dir))
}
pub(super) fn status(a: &Args, root: &Path) -> Result<Value> {
    let dir = a.path("--run")?;
    let (v, d) = load(&dir, root)?;
    let mut out = report(&v, &d, &dir);
    out["source_batch"] = v["source_batch"].clone();
    out["prior_review_revisions"]=v["prior_review_revisions"].clone();
    Ok(out)
}

// Range orchestration only: reuse the exact single-source adapter and signed
// history ledger. Every new checkpoint is immutable; no second acquisition core.
fn public_selection(v: &Value, a: &Args) -> Result<(Vec<String>, Vec<Value>)> {
    let requested = a.many("--track-id");
    let scoped = scoped_rows(v, "objects");
    if !requested.is_empty() {
        require(requested.iter().collect::<BTreeSet<_>>().len() == requested.len(), "history_batch_duplicate_ID")?;
        require(requested.iter().all(|id| scoped.iter().any(|r| r["track_id"] == *id)), "history_selection_outside_playlist")?;
    }
    let mut ids = vec![];
    let mut held = vec![];
    for row in scoped {
        let id = text(&row, "track_id")?;
        if !requested.is_empty() && !requested.iter().any(|s| s == id) { continue; }
        let mut one = Args::default(); one.0.insert("--track-id".into(), vec![id.into()]);
        match exact(v, &one) {
            Ok(_) => ids.push(id.to_owned()),
            Err(reason) => held.push(json!({"track_id":id,"uuid":row["uuid"],"reason":reason})),
        }
    }
    Ok((ids, held))
}
fn batch_checkpoint(root: &Path, v: &Value, decisions: &[Value], batch: &Value) -> Result<PathBuf> {
    let dir = unique_dir(root, "history-public-checkpoint")?;
    let lp = PathBuf::from(text(v, "session")?).join("history-ledger.json");
    store(&dir, root, "history-source-log.json", json!({"schema":"mixtape.history-cover-source-log.v1","ledger":lp,"ledger_sha256":sha(&lp)?,"decisions":decisions,"attempts":v["attempts"],"source_batch":batch,"prior_review_revisions":v["prior_review_revisions"]}))?;
    Ok(dir)
}
pub(super) fn source_batch(a: &Args, root: &Path) -> Result<Value> {
    huaidj_identity_cover::public_source::transport::Route::parse(a.opt("--route").unwrap_or("offline"))?;
    let limit = a.opt("--limit").unwrap_or("25").parse::<usize>().map_err(|_| "history_batch_limit_1_to_100")?;
    require((1..=100).contains(&limit), "history_batch_limit_1_to_100")?;
    let (mut v, decisions) = load(&a.path("--run")?, root)?;
    require(a.opt("--scope").map_or(true,|s|s=="all") && !(a.opt("--scope")==Some("all") && a.opt("--playlist-id").is_some()),"history_choose_all_or_exact_playlist")?;
    if !a.many("--playlist-id").is_empty(){require(worklist::saved_ids(&v["worklist_scope"])?==worklist::requested(a,&json!({}))?,"history_public_batch_scope_changed_preview_scope_first")?;}
    if a.opt("--scope")==Some("all"){require(worklist::saved_ids(&v["worklist_scope"])?.is_empty(),"history_public_batch_scope_changed_preview_scope_first")?;}
    let (ids, held) = public_selection(&v, a)?;
    let route = a.opt("--route").unwrap_or("offline");
    let mut batch = json!({"selected_ids":ids,"held":held,"route":route,"limit":limit,"completed_this_run":0,"status":"running","inflight_id":null,"resumed_from":a.path("--run")?,"automatic_decisions":false});
    let dir = batch_checkpoint(root, &v, &decisions, &batch)?;
    let cancel = dir.join("cancel.json");
    batch["cancel_marker"] = json!(cancel);
    // An interrupted request has unknown network outcome. Hold it until its
    // saved source is explicitly opened; never replay it merely on resume.
    let old_inflight = v["source_batch"]["inflight_id"].as_str().or(v["source_batch"]["interrupted_request_held"].as_str()).map(str::to_owned);
    let mut attempted = 0usize;
    let mut requests = 0u64;
    for id in &ids {
        let already = v["attempts"].as_array().into_iter().flatten().any(|t| t["track_id"] == *id && (route=="offline" || t["status"]!="cacheMiss"));
        let reviewed = decisions.iter().any(|d| d["track_id"] == *id && matches!(d["decision"].as_str(), Some("correct" | "wrong")));
        if already || reviewed || old_inflight.as_deref() == Some(id) { continue; }
        if cancel.exists() { batch["status"] = json!("cancelled"); break; }
        if attempted == limit { batch["status"] = json!("batch_limit_saved"); break; }
        batch["inflight_id"] = json!(id);
        let head = batch_checkpoint(root, &v, &decisions, &batch)?;
        note(&dir, &format!("公共来源 {}/{}，当前 {}；请求前保存检查点 {}；只发送标题和艺人", attempted+1, ids.len(), id,head.display()))?;
        let mut next = Args::default();
        for (k, val) in [("--run", head.to_string_lossy().into_owned()), ("--track-id", id.clone()), ("--route", route.into())] {next.0.insert(k.into(), vec![val]);}
        // Keep the batch marker active during the child provider request.
        next.0.insert("--cancel-marker".into(),vec![cancel.to_string_lossy().into_owned()]);
        let result = source(&next, root)?;
        requests += huaidj_identity_cover::public_source::acquisition::network_requests(&result["public_source"]);
        let source_head = PathBuf::from(text(&result, "history_session")?);
        v = load(&source_head, root)?.0;
        attempted += 1;
        batch["completed_this_run"] = json!(attempted);
        batch["inflight_id"] = Value::Null;
        let status = result["status"].as_str().unwrap_or("unknown");
        if status == "cancelled" || cancel.exists() {batch["status"] = json!("cancelled");}
        else if result["public_source"]["fault"].is_object() && !matches!(status, "cacheMiss" | "noCandidate" | "stale" | "identityUncertain") {batch["status"] = json!("provider_stopped_saved");batch["provider_stop"] = result["public_source"]["fault"].clone();}
        let head = batch_checkpoint(root, &v, &decisions, &batch)?;
        note(&dir, &format!("已保存 {} 项；最新检查点 {}", attempted, head.display()))?;
        if batch["status"] != "running" {break;}
    }
    if batch["status"] == "running" {batch["status"] = json!("completed_saved_candidates");}
    if let Some(id) = old_inflight {batch["interrupted_request_held"] = json!(id);}
    let head = batch_checkpoint(root, &v, &decisions, &batch)?;
    let mut out = report(&v, &decisions, &head);
    out["source_batch"] = batch.clone();
    out["batch_session"] = json!(dir);
    out["network_requests"] = json!(requests);
    out["exit_code"] = json!(if batch["status"] == "cancelled" {5} else if batch["status"] == "provider_stopped_saved" {4} else {0});
    out["summary_text"] = json!(format!("公开来源范围已保存：本次检索 {} 项，状态 {}。已有尝试、正确/错误复核和排除项不重发；不自动选择录音、发行或图片。选一曲后打开保存来源继续复核。",attempted,batch["status"].as_str().unwrap_or("held")));
    finish(&head, out)
}
pub(super) fn batch_control(a: &Args, root: &Path, op: &str) -> Result<Value> {
    let run = a.path("--run")?;
    let (v, _) = load(&run, root)?;
    require(v["source_batch"].is_object(), "history_no_saved_public_batch")?;
    if op == "cancel" {
        let marker=v["source_batch"]["cancel_marker"].as_str().map(PathBuf::from).unwrap_or_else(||run.join("cancel.json"));
        huaidj_audio_prepare::validate_owned_output(root,&marker)?;
        if marker.exists(){require(read(&marker)?["cancel_requested"]==true,"history_batch_cancel_marker_changed")?;}else{save(&marker,&json!({"cancel_requested":true}))?;}
        return Ok(json!({"status":"cancel_requested","marker":marker,"history_session":run,"audio_read_attempts":0,"network_requests":0,"source_write":false,"rb_write":false}));
    }
    if op == "resume" {
        let mut next = Args::default();
        next.0.insert("--run".into(),vec![run.to_string_lossy().into_owned()]);
        next.0.insert("--track-id".into(),v["source_batch"]["selected_ids"].as_array().ok_or("history_batch_selection")?.iter().map(|i|i.as_str().map(str::to_owned).ok_or("history_batch_ID".into())).collect::<Result<_>>()?);
        next.0.insert("--limit".into(),vec![v["source_batch"]["limit"].to_string()]);
        next.0.insert("--route".into(),vec![a.opt("--route").unwrap_or("offline").into()]);
        return source_batch(&next,root);
    }
    require(op == "status", "history_batch_cancel_use_active_batch_marker_restore_not_applicable")?;
    status(a,root)
}
pub(super) fn open_source(a: &Args, root: &Path) -> Result<Value> {
    let (v,decisions) = load(&a.path("--run")?, root)?;
    let row = exact(&v,a)?;
    let reviewed=decisions.iter().find(|d|d["object_ref"]==row["object_ref"] && d["uuid"]==row["uuid"] && d["selection"]["kind"]=="public_source").map(|d|&d["selection"]);
    let attempt = reviewed.or_else(||v["attempts"].as_array().into_iter().flatten().rev().find(|t|t["track_id"] == row["track_id"] && t["uuid"] == row["uuid"])).ok_or("history_no_saved_source_attempt")?;
    require(sha(&Path::new(text(attempt,"session")?).join("source-result.json"))?==attempt["result_sha256"],"history_source_log_changed")?;
    let mut next = Args::default(); next.0.insert("--run".into(),vec![text(attempt,"session")?.into()]);
    let mut out = public_source::control(&next,root,"status")?;
    let mut raw=row.clone();raw.as_object_mut().ok_or("history_target_shape")?.remove("history");
    require(out["public_source"]["target"]["protected"]==raw,"history_source_exact_raw_target_required")?;
    out["session_original"] = out["session"].clone();
    out["history_session"] = json!(a.path("--run")?);
    out["history_ledger"] = v["session"].clone();
    Ok(out)
}
pub(super) fn scope(a:&Args,root:&Path)->Result<Value> {
    scope_into(a,root,root)
}
/// Read the prior signed ledger under its own root; create the next session
/// in the caller's data root. Never migrate or rewrite the prior ledger.
pub(super) fn scope_into(a:&Args,source_root:&Path,root:&Path)->Result<Value> {
    require(a.opt("--scope").map_or(true,|s|s=="all") && !(a.opt("--scope")==Some("all") && a.opt("--playlist-id").is_some()),"history_choose_all_or_exact_playlist")?;
    let (mut old,mut decisions)=load(&a.path("--run")?,source_root)?;
    if let Some(extra)=a.opt("--source-session") {
        let (other,other_decisions)=load(Path::new(extra),source_root)?;
        require(old["audit_sha256"]==other["audit_sha256"],"history_merge_audit_changed")?;
        rekordbox::compatible_inventory(&inventory(Path::new(text(&old,"inventory")?))?,&inventory(Path::new(text(&other,"inventory")?))?)?;
        merge_saved_activity(&mut old,&mut decisions,&other,&other_decisions)?;
    }
    let mut next=Args::default();
    for (arg,field) in [("--inventory","inventory"),("--coverage-audit","audit"),("--artwork-root","artwork_root")] {
        if let Some(s)=old[field].as_str(){next.0.insert(arg.into(),vec![s.into()]);}
    }
    if let Some(ip)=a.opt("--inventory") {
        rekordbox::compatible_inventory(&inventory(Path::new(text(&old,"inventory")?))?,&inventory(Path::new(ip))?)?;
        next.0.insert("--inventory".into(),vec![ip.into()]);
    }
    let playlists=worklist::requested(a,&json!({}))?;
    if !playlists.is_empty(){next.0.insert("--playlist-id".into(),playlists);}
    let created=ledger(&next,root)?;let ledger=Path::new(text(&created,"history_ledger")?).join("history-ledger.json");
    let v=read(&ledger)?;let dir=unique_dir(root,"history-scope")?;
    store(&dir,root,"history-review.json",json!({"schema":"mixtape.history-cover-review.v1","ledger":ledger,"ledger_sha256":sha(&ledger)?,"decisions":decisions,"attempts":old["attempts"],"source_batch":old["source_batch"],"prior_review_revisions":old["prior_review_revisions"],"resumed_from":a.path("--run")?,"activity_merged_from":a.opt("--source-session")}))?;
    let mut result=report(&v,&decisions,&dir);result["prior_review_revisions"]=old["prior_review_revisions"].clone();finish(&dir,result)
}
fn same_correct_review_identity(a:&Value,b:&Value)->bool {
    if a["decision"]!="correct" || b["decision"]!="correct" || !matches!(a["value"]["role"].as_str(),Some("source_image"|"front_reviewed")) {return false;}
    let normalize=|v:&Value|{let mut n=v.clone();if let Some(o)=n.as_object_mut(){o.remove("public_preview");if let Some(value)=o.get_mut("value").and_then(Value::as_object_mut){value.remove("statement");}}n};
    normalize(a)==normalize(b)
}
pub(super) fn merge_saved_activity(primary:&mut Value,decisions:&mut Vec<Value>,other:&Value,other_decisions:&[Value])->Result<()> {
    let mut revisions=primary["prior_review_revisions"].as_array().cloned().unwrap_or_default();
    for d in other_decisions {
        if let Some(existing)=decisions.iter().find(|p|p["object_ref"]==d["object_ref"]) {
            if existing!=d {require(same_correct_review_identity(existing,d),"history_saved_review_conflict")?;if !revisions.contains(d){revisions.push(d.clone());}}
        } else {decisions.push(d.clone());}
    }
    for d in other["prior_review_revisions"].as_array().into_iter().flatten() {if !revisions.contains(d){revisions.push(d.clone());}}
    primary["prior_review_revisions"]=json!(revisions);
    let mut attempts=primary["attempts"].as_array().cloned().unwrap_or_default();
    for a in rows(other,"attempts")? {
        if let Some(existing)=attempts.iter().find(|p|p["session"]==a["session"]) {require(existing==a,"history_saved_attempt_conflict")?;} else {attempts.push(a.clone());}
    }
    primary["attempts"]=json!(attempts);
    if other["source_batch"].is_object() {require(primary["source_batch"].is_null() || primary["source_batch"]==other["source_batch"],"history_saved_batch_conflict")?;primary["source_batch"]=other["source_batch"].clone();}
    Ok(())
}
#[cfg(test)] mod scope_tests {
    use super::*;
    #[test] fn independent_saved_activity_preserves_reviews_and_provider_stop_without_retry() {
        let mut p=json!({"attempts":[{"session":"old","result_sha256":"one"}],"source_batch":null});let mut d=vec![json!({"object_ref":"local","decision":"correct","review":"保留复核"})];
        let other=json!({"attempts":[{"session":"old","result_sha256":"one"},{"session":"failed503","result_sha256":"two"}],"source_batch":{"provider_stop":{"http_status":503},"completed_this_run":7}});
        merge_saved_activity(&mut p,&mut d,&other,&[]).unwrap();assert_eq!(p["attempts"].as_array().unwrap().len(),2);assert_eq!(p["source_batch"]["provider_stop"]["http_status"],503);assert_eq!(d.len(),1);assert_eq!(d[0]["review"],"保留复核");
        assert_eq!(merge_saved_activity(&mut p,&mut d,&other,&[json!({"object_ref":"local","decision":"wrong"})]).unwrap_err(),"history_saved_review_conflict");
        let changed=json!({"attempts":[{"session":"old","result_sha256":"changed"}],"source_batch":null});assert_eq!(merge_saved_activity(&mut p,&mut d,&changed,&[]).unwrap_err(),"history_saved_attempt_conflict");
        let chosen=json!({"object_ref":"same","decision":"correct","selection":{"source":"exact","image_sha256":"same"},"value":{"role":"source_image","statement":"当前复核"},"public_preview":{"path":"current","sha256":"current"}});let mut earlier=chosen.clone();earlier["value"]["statement"]=json!("较早说明");earlier["public_preview"]=json!({"path":"prior","sha256":"prior"});
        let mut primary=json!({"attempts":[],"source_batch":null});let mut decisions=vec![chosen.clone()];merge_saved_activity(&mut primary,&mut decisions,&json!({"attempts":[],"source_batch":null}),&[earlier.clone()]).unwrap();assert_eq!(decisions,vec![chosen]);assert_eq!(primary["prior_review_revisions"],json!([earlier]));
        let mut changed=decisions[0].clone();changed["selection"]["image_sha256"]=json!("foreign");assert!(merge_saved_activity(&mut primary,&mut decisions,&json!({"attempts":[],"source_batch":null}),&[changed]).is_err());
    }
    #[test] fn batch_scope_excludes_aliases_and_does_not_expand_explicit_selection() {
        let v=json!({"objects":[{"track_id":"1","object_ref":"a","history":{"excluded":false}},{"track_id":"2","object_ref":"b","history":{"excluded":false}},{"track_id":"3","object_ref":"c","history":{"excluded":true}},{"track_id":"4","object_ref":"d","history":{"excluded":false}}],"worklist_scope":{"objects":[{"object_ref":"a"},{"object_ref":"b"},{"object_ref":"c"}],"holds":[{"object_ref":"b","reason":"excluded_identity_or_path_alias"}]}});
        let mut a=Args::default();let (ids,held)=public_selection(&v,&a).unwrap();assert_eq!(ids,vec!["1"]);assert_eq!(held.len(),2);
        a.0.insert("--track-id".into(),vec!["4".into()]);assert_eq!(public_selection(&v,&a).unwrap_err(),"history_selection_outside_playlist");
        a.0.insert("--track-id".into(),vec!["1".into(),"1".into()]);assert_eq!(public_selection(&v,&a).unwrap_err(),"history_batch_duplicate_ID");
        a.0.insert("--track-id".into(),vec!["3".into()]);let (ids,held)=public_selection(&v,&a).unwrap();assert!(ids.is_empty());assert_eq!(held.len(),1);
    }
    #[test] fn report_keeps_existing_references_separate_from_missing_targets() {
        let v=json!({"objects":[{"object_ref":"missing","track_id":"1","history":{}}],"existing_objects":[{"object_ref":"existing","track_id":"2","cover_state":"existing_reference_unverified_current_image"}],"worklist_scope":{"objects":[{"object_ref":"missing"},{"object_ref":"existing"}]},"missing_rows":1,"existing_reference_rows":1});
        let out=report(&v,&[],Path::new("C:/owned/report"));
        assert_eq!(out["objects"].as_array().unwrap().len(),1);
        assert_eq!(out["existing_objects"].as_array().unwrap().len(),1);
        assert_eq!(out["existing_objects"][0]["cover_state"],"existing_reference_unverified_current_image");
    }
    #[test] fn local_source_requires_unique_active_exact_id_and_uuid() {
        let row=json!({"ID":"1","UUID":"u","rb_local_deleted":0});
        let c=json!({"source_id":"1","source_uuid":"u"});
        assert!(source_record(&json!({"tables":{"djmdContent":[row.clone()]}}),&c).is_ok());
        for rows in [json!([row.clone(),row]),json!([{"ID":"1","UUID":"other"}]),json!([{"ID":"1","UUID":"u","rb_local_deleted":1}])] {
            assert_eq!(source_record(&json!({"tables":{"djmdContent":rows}}),&c).unwrap_err(),"history_candidate_source_identity");
        }
    }
    #[test] fn excluded_alias_is_rejected_even_when_other_identity_is_outside_playlist() {
        let mut a=Args::default();a.0.insert("--track-id".into(),vec!["1".into()]);
        let mut v=json!({"objects":[{"track_id":"1","object_ref":"a","history":{"excluded":false}}],"worklist_scope":{"objects":[{"object_ref":"a"}],"holds":[{"object_ref":"a","reason":"excluded_identity_or_path_alias"}]}});
        assert_eq!(exact(&v,&a).unwrap_err(),"history_denied_unchecked_excluded_no_audio_or_source_attempt");
        v["worklist_scope"]["holds"]=json!([]);assert!(exact(&v,&a).is_ok());
        v["worklist_scope"]["objects"]=json!([]);assert_eq!(exact(&v,&a).unwrap_err(),"history_selection_outside_playlist");
    }
}
fn exact<'a>(v: &'a Value, a: &Args) -> Result<&'a Value> {
    let id = a.get("--track-id")?;
    let found = rows(v, "objects")?
        .iter()
        .filter(|r| r["track_id"] == id)
        .collect::<Vec<_>>();
    require(found.len() == 1, "history_exact_ID_required")?;
    let row = found[0];
    if let Some(scope)=v["worklist_scope"]["objects"].as_array() {
        require(scope.iter().any(|o|o["object_ref"]==row["object_ref"]),"history_selection_outside_playlist")?;
    }
    require(!v["worklist_scope"]["holds"].as_array().is_some_and(|holds|holds.iter().any(|h|h["object_ref"]==row["object_ref"] && h["reason"]=="excluded_identity_or_path_alias")),"history_denied_unchecked_excluded_no_audio_or_source_attempt")?;
    require(
        row["history"]["excluded"] == false,
        "history_denied_unchecked_excluded_no_audio_or_source_attempt",
    )?;
    Ok(row)
}
pub(super) fn source(a: &Args, root: &Path) -> Result<Value> {
    let (v, decisions) = load(&a.path("--run")?, root)?;
    let row = exact(&v, a)?;
    let mut attempts = v["attempts"].as_array().cloned().unwrap_or_default();
    let prior=attempts.iter().rev().find(|attempt|attempt["track_id"]==row["track_id"]);
    require(
        prior.is_none() || (a.opt("--route").unwrap_or("offline")!="offline" && prior.unwrap()["status"]=="cacheMiss"),
        "history_existing_source_attempt_open_select_review_no_unchanged_refetch",
    )?;
    let mut next = Args::default();
    for (k, value) in [
        ("--inventory", text(&v, "inventory")?.to_owned()),
        ("--track-id", text(row, "track_id")?.to_owned()),
        ("--route", a.opt("--route").unwrap_or("offline").to_owned()),
        ("--coverage-audit", text(&v, "audit")?.to_owned()),
    ] {
        next.0.insert(k.into(), vec![value]);
    }
    if let Some(prior)=prior {next.0.insert("--run".into(),vec![text(prior,"session")?.into()]);}
    if let Some(marker) = a.opt("--cancel-marker") {next.0.insert("--cancel-marker".into(), vec![marker.into()]);}
    let mut result = public_source::source(&next, root)?;
    let session = PathBuf::from(text(&result, "session")?);
    attempts.push(json!({"track_id":row["track_id"],"uuid":row["uuid"],"session":session,"result_sha256":sha(&session.join("source-result.json"))?,"status":result["status"],"fault":result["public_source"]["fault"],"route":a.opt("--route").unwrap_or("offline")}));
    let dir = unique_dir(root, "history-source-log")?;
    let lp = PathBuf::from(text(&v, "session")?).join("history-ledger.json");
    store(
        &dir,
        root,
        "history-source-log.json",
        json!({"schema":"mixtape.history-cover-source-log.v1","ledger":lp,"ledger_sha256":sha(&lp)?,"decisions":decisions,"attempts":attempts,"prior_review_revisions":v["prior_review_revisions"]}),
    )?;
    result["history_ledger"] = v["session"].clone();
    result["history_session"] = json!(dir);
    result["session_original"] = json!(session);
    finish(&dir, result)
}
pub(super) fn candidate(a: &Args, root: &Path) -> Result<Value> {
    let run = a.path("--run")?;
    let (v, _) = load(&run, root)?;
    let row = exact(&v, a)?;
    let id = a.get("--candidate")?;
    let c = rows(&row["history"], "candidates")?
        .iter()
        .find(|c| c["kind"] == "existing_snapshot_record_artwork" && c["source_id"] == id)
        .ok_or("history_local_candidate_not_declared")?;
    let catalog = read(Path::new(text(&v, "catalog")?))?;
    let source=source_record(&catalog,c)?;
    let image=candidate_image(&v,c,source)?;
    let dir = unique_dir(root, "history-candidate")?;
    let copy = dir.join("selected-source-image.jpg");
    image.intake_copy(&copy)?;
    image.check()?;
    let mut raw = row.clone();
    raw["image"] = json!(copy);
    raw["binding"] = json!("declared_same_audio_record_source_image_role_unverified");
    finish(
        &dir,
        json!({"status":"history_candidate_review_required","history_session":run,"history_ledger":v["session"],"inventory":v["inventory"],"objects":[raw],"candidate":c,"source_record_metadata":source,"image_sha256":sha(&copy)?,"eligible":0,"verified_identifier":false,"front_role_verified":false,"audio_read_attempts":0,"summary_text":"显示经SHA核验的原记录图，仅供人工用途复核；未证明录音/发行/front身份，尚未打开音频或写库。"}),
    )
}
fn source_record<'a>(catalog:&'a Value,c:&Value)->Result<&'a Value> {
    let found = rows(&catalog["tables"], "djmdContent")?
        .iter()
        .filter(|r| {
            r["ID"] == c["source_id"]
                && r["UUID"] == c["source_uuid"]
                && r["rb_local_deleted"].as_i64().unwrap_or(0) == 0
        }).collect::<Vec<_>>();
    require(found.len()==1,"history_candidate_source_identity")?;
    Ok(found[0])
}
fn candidate_image(v:&Value,c:&Value,source:&Value)->Result<ReadOnlyFile> {
    let rel = PathBuf::from(
        text(source, "ImagePath")?
            .trim_start_matches(['/', '\\'])
            .replace('/', "\\"),
    );
    require(
        rel.components()
            .all(|c| matches!(c, std::path::Component::Normal(_))),
        "history_candidate_relative_path",
    )?;
    let image = ReadOnlyFile::open(
        &PathBuf::from(v["artwork_root"].as_str().ok_or("history_artwork_root")?).join(rel),
    )?;
    require(
        image.fact()["sha256"] == c["image_sha256"],
        "history_candidate_image_changed",
    )?;
    require(
        huaidj_identity_cover::validate_image(&image.raw_limit(8 * 1024 * 1024)?).is_some(),
        "history_candidate_image_decode",
    )?;
    image.check()?;
    Ok(image)
}
pub(super) fn local_index(a:&Args,root:&Path)->Result<Value> {
    let run=a.path("--run")?;let (v,_)=load(&run,root)?;
    let catalog=read(Path::new(text(&v,"catalog")?))?;
    let ids=a.many("--track-id");
    for id in &ids {let mut x=Args::default();x.0.insert("--track-id".into(),vec![id.clone()]);exact(&v,&x)?;}
    let dir=unique_dir(root,"history-local-index")?;let mut entries=vec![];let mut ready=0;let mut image_attempts=0;
    for row in scoped_rows(&v,"objects").iter().filter(|r|ids.is_empty()||ids.iter().any(|id|r["track_id"]==*id)) {
        let mut x=Args::default();x.0.insert("--track-id".into(),vec![text(row,"track_id")?.into()]);
        let mut candidates=vec![];let mut reason=Value::Null;
        if let Err(e)=exact(&v,&x){reason=json!(e);}else {
            for c in rows(&row["history"],"candidates")?.iter().filter(|c|c["kind"]=="existing_snapshot_record_artwork") {
                let mut item=json!({"candidate":c,"state":"held","eligible":false,"front_role_verified":false,"verified_identifier":false});
                let result=(||->Result<Value>{
                    require(c["source_audio_sha256"].is_string() && c["source_audio_sha256"]==row["history"]["audio_snapshot_sha256"],"history_candidate_audio_snapshot_binding")?;
                    let source=source_record(&catalog,c)?;image_attempts+=1;let image=candidate_image(&v,c,source)?;
                    let copy=dir.join(format!("source-image-{}.jpg",image_attempts));image.intake_copy(&copy)?;image.check()?;ready+=1;
                    Ok(json!({"path":copy,"sha256":sha(&copy)?}))
                })();
                match result {Ok(image)=>{item["state"]=json!("review_required");item["image"]=image;},Err(e)=>item["reason"]=json!(e)}
                candidates.push(item);
            }
            if candidates.is_empty(){reason=json!("no_declared_database_image_candidate");}
        }
        entries.push(json!({"track_id":row["track_id"],"uuid":row["uuid"],"object_ref":row["object_ref"],"metadata":row["history"]["raw_metadata"],"candidates":candidates,"reason":reason,"eligible":false}));
    }
    let result=json!({"status":"history_local_source_index","history_session":run,"playlist_id":v["worklist_scope"]["playlist_id"],"positions":v["worklist_scope"]["positions"],"entries":entries,"ready_images":ready,"image_read_attempts":image_attempts,"audio_read_attempts":0,"network_requests":0,"eligible":0,"automatic_decisions":false,"summary_text":format!("已核对现有数据库图 {} 张；逐项保留无图、排除和失败原因。图片仅供逐曲复核，未自动批准或写库，无需加密原文件。",ready)});
    save(&dir.join("local-source-index.json"),&result)?;finish(&dir,result)
}
pub(super) fn review(a: &Args, root: &Path) -> Result<Value> {
    let (v, mut decisions) = load(&a.path("--run")?, root)?;
    let row = exact(&v, a)?;
    let decision: Decision = serde_json::from_value(json!(a.get("--decision")?))
        .map_err(|_| "history_typed_decision_required")?;
    let value = cover_review(a)?;
    let mut selection = Value::Null;
    let mut public_preview = Value::Null;
    if let Some(source) = a.opt("--source-session") {
        let (req, result) = checked_origin(origin::load_saved(root, Path::new(source)))?;
        let mut raw = row.clone();
        raw.as_object_mut().unwrap().remove("history");
        require(
            json!(req.target.protected) == raw,
            "history_source_exact_raw_target_required",
        )?;
        selection = json!({"kind":"public_source","session":source,"result_sha256":sha(&Path::new(source).join("source-result.json"))?,"recording_id":req.recording,"release_id":req.release,"candidate":a.opt("--candidate"),"status":result["status"],"fault":result["fault"]});
        if decision == Decision::Correct {
            let mut next = Args::default();
            for key in ["--candidate", "--decision", "--review", "--role"] {
                next.0.insert(key.into(), vec![a.get(key)?.into()]);
            }
            next.0.insert("--run".into(), vec![source.into()]);
            let outcome = public_source::review(&next, root)?;
            require(
                outcome["eligible"] == 1 && outcome["preview"].is_string(),
                "history_correct_requires_real_bound_public_image_not_display_or_synthetic",
            )?;
            public_preview = json!({"path":outcome["preview"],"sha256":outcome["preview_sha256"]});
        }
    } else if let Some(candidate) = a.opt("--candidate") {
        if decision == Decision::Correct {
            require(
                row["history"]["audit_category"]
                    == "exact_traceable_snapshot_ID_or_audio_hash_candidate",
                "history_correct_requires_exact_local_or_public_candidate",
            )?;
        }
        let matches = rows(&row["history"], "candidates")?
            .iter()
            .filter(|c| {
                c["kind"] == "existing_snapshot_record_artwork"
                    && c["source_id"] == candidate
                    && (decision != Decision::Correct
                        || c["source_audio_sha256"] == row["history"]["audio_snapshot_sha256"])
            })
            .collect::<Vec<_>>();
        require(
            matches.len() == 1,
            "history_unique_same_audio_source_candidate_required",
        )?;
        selection = matches[0].clone();
    } else if decision == Decision::Correct {
        return Err("history_correct_requires_explicit_candidate".into());
    }
    let d = json!({"object_ref":row["object_ref"],"track_id":row["track_id"],"uuid":row["uuid"],"decision":decision,"value":value,"selection":selection,"public_preview":public_preview,"protected":row["protected"],"eligible":false,"verified_identifier":false,"front_role_verified":false});
    decisions.retain(|old| old["object_ref"] != row["object_ref"]);
    decisions.push(d);
    let dir = unique_dir(root, "history-review")?;
    let lp = PathBuf::from(text(&v, "session")?).join("history-ledger.json");
    store(
        &dir,
        root,
        "history-review.json",
        json!({"schema":"mixtape.history-cover-review.v1","ledger":lp,"ledger_sha256":sha(&lp)?,"decisions":decisions,"attempts":v["attempts"],"source_batch":v["source_batch"],"prior_review_revisions":v["prior_review_revisions"]}),
    )?;
    finish(&dir, report(&v, &decisions, &dir))
}
pub(super) fn preview(a: &Args, root: &Path) -> Result<Value> {
    let run = a.path("--run")?;
    let (v, decisions) = load(&run, root)?;
    let ids = a.many("--track-id");
    let all = scoped_rows(&v,"objects");
    for id in &ids {
        require(
            all.iter().any(|r| r["track_id"] == *id),
            "history_preview_unknown_ID",
        )?;
    }
    let correct = decisions
        .iter()
        .filter(|d| {
            d["decision"] == "correct"
                && all.iter().any(|r|r["object_ref"]==d["object_ref"] && r["uuid"]==d["uuid"])
                && (ids.is_empty() || ids.iter().any(|id| d["track_id"] == *id))
        })
        .collect::<Vec<_>>();
    if correct.is_empty() {
        let dir = unique_dir(root, "history-held")?;
        let mut out = report(&v, &decisions, &run);
        out["status"] = json!("held");
        out["summary_text"] = json!(
            "无已批准且有绑定候选的条目；保留完整缺口和四种复核决定，不生成空库/伪图片/写入预览。"
        );
        return finish(&dir, out);
    }
    let dir = unique_dir(root, "history-batch-preview")?;
    let mut local_ids = vec![];
    let mut public_tracks = vec![];
    let mut preview_holds = vec![];
    let mut audit = read(Path::new(text(&v, "audit")?))?;
    let catalog = read(Path::new(text(&v, "catalog")?))?;
    for d in &correct {
        let r = all
            .iter()
            .find(|r| r["object_ref"] == d["object_ref"] && r["uuid"] == d["uuid"])
            .ok_or("history_review_target_changed")?;
        require(
            r["history"]["excluded"] == false && r["protected"] == d["protected"],
            "history_review_protected_or_excluded_changed",
        )?;
        if d["public_preview"].is_object() {
            let p = Path::new(text(&d["public_preview"], "path")?);
            let receipt = p.join("preview-receipt.json");
            require(
                sha(&receipt)? == d["public_preview"]["sha256"],
                "history_public_preview_changed",
            )?;
            let saved = read(&receipt)?;
            checked_origin(origin::verify_cover_preview(root, p, &saved, true))?;
            let pilot = read(Path::new(text(&saved, "plan")?))?;
            let mut t = rows(&pilot, "tracks")?
                .first()
                .ok_or("history_public_track")?
                .clone();
            require(
                t["id"] == d["track_id"]
                    && t["uuid"] == d["uuid"]
                    && pilot["schema"] == "mixtape.isolated-cover-pilot-request.v2",
                "history_public_exact_target_required",
            )?;
            t["source_context"] = saved["public_source_review"].clone();
            public_tracks.push(t);
        } else {
            // An index audio-hash candidate can come from another path. The
            // accepted duplicate-ID exception requires the exact current path;
            // keep these reviewed candidates held instead of aborting siblings.
            let source = rows(&catalog["tables"], "djmdContent")?
                .iter()
                .find(|source| {
                    source["ID"] == d["selection"]["source_id"]
                        && source["UUID"] == d["selection"]["source_uuid"]
                        && source["rb_local_deleted"].as_i64().unwrap_or(0) == 0
                });
            if !source.is_some_and(|source| {
                source["FolderPath"]
                    .as_str()
                    .is_some_and(|path| key(path) == key(r["path"].as_str().unwrap_or("")))
            }) {
                preview_holds.push(json!({"track_id":d["track_id"],"uuid":d["uuid"],"decision":"correct","eligible":false,"reason":"existing_source_same_audio_but_different_current_path_or_inactive; writer duplicate exception remains held"}));
                continue;
            }
            let ar = audit["missing_references"]
                .as_array_mut()
                .ok_or("history_audit_rows")?
                .iter_mut()
                .find(|r| r["id"] == d["track_id"] && r["uuid"] == d["uuid"])
                .ok_or("history_local_audit_target")?;
            require(
                ar["candidates"]
                    .as_array()
                    .is_some_and(|cs| cs.contains(&d["selection"]))
                    && d["selection"]["kind"] == "existing_snapshot_record_artwork",
                "history_local_candidate_changed",
            )?;
            ar["candidates"] = json!([d["selection"]]);
            ar["candidate_count"] = json!(1);
            local_ids.push(text(d, "track_id")?.to_string());
        }
    }
    if local_ids.is_empty() && public_tracks.is_empty() {
        let mut out = report(&v, &decisions, &run);
        out["status"] = json!("held");
        attach_holds(&mut out, &preview_holds);
        out["summary_text"] = json!(
            "已复核候选未满足现有来源路径保护；保留held原因，不生成空库预览。请选择其他精确候选。"
        );
        return finish(&dir, out);
    }
    let local_count = local_ids.len();
    let mut q = if !local_ids.is_empty() {
        // An explicit signed decision selects from the unchanged input audit.
        // This is a new derived audit, never an edit to the original source.
        audit["history_selection_basis"] = json!({"original_audit":v["audit"],"original_sha256":v["audit_sha256"],"signed_review":run});
        let ap = dir.join("selected-audit.json");
        save(&ap, &audit)?;
        let mut next = Args::default();
        next.0
            .insert("--inventory".into(), vec![text(&v, "inventory")?.into()]);
        next.0.insert(
            "--coverage-audit".into(),
            vec![ap.to_string_lossy().into_owned()],
        );
        next.0.insert(
            "--artwork-root".into(),
            vec![v["artwork_root"]
                .as_str()
                .ok_or("history_local_artwork_root_required")?
                .into()],
        );
        next.0.insert("--track-id".into(), local_ids);
        let outcome = coverage(&next, root)?;
        let qp = PathBuf::from(text(&outcome, "preview")?).join("queue-request.json");
        let q = read(&qp)?;
        require(
            rows(&q, "tracks")?.len() == local_count,
            "history_selected_local_candidate_not_freshly_eligible",
        )?;
        q
    } else {
        let cat = PathBuf::from(text(&v, "catalog")?);
        let c = read(&cat)?;
        let snap = dir.join("input-master.db");
        ReadOnlyFile::open(Path::new(text(&c, "snapshot")?))?.intake_copy(&snap)?;
        require(sha(&snap)? == c["database_sha256"], "history_snapshot_CAS")?;
        let tp = tools(root, &dir)?;
        let tool = read(&tp)?;
        json!({"schema":"mixtape.cover-queue-request.v1","owned_workdir":root,"snapshot":snap,"snapshot_sha256":sha(&snap)?,"catalog":cat,"catalog_sha256":sha(&cat)?,"ffmpeg":tool["conversion_ffmpeg"]["path"],"ffmpeg_sha256":tool["conversion_ffmpeg"]["sha256"],"tracks":[],"restore_snapshot":snap,"restore_snapshot_sha256":sha(&snap)?,"restore_catalog":cat})
    };
    q["tracks"]
        .as_array_mut()
        .ok_or("history_batch_tracks")?
        .extend(public_tracks);
    let total = rows(&q, "tracks")?.len();
    q["output"] = json!(dir.join("isolated-library"));
    q["held_count"] = json!(all.len() - total);
    q["source_catalog"] = json!({"path":v["catalog"],"sha256":v["catalog_sha256"]});
    let lp = PathBuf::from(text(&v, "session")?).join("history-ledger.json");
    let rp = run.join("history-review.json");
    q["history_context"] = json!({"ledger":lp,"ledger_sha256":sha(&lp)?,"review":rp,"review_sha256":sha(&rp)?,"review_session":run,"missing_rows":v["missing_rows"],"reviewed_items":total,"unreviewed_or_held_or_excluded":all.len()-total});
    q["objects"] = json!(rows(&q, "tracks")?
        .iter()
        .map(|t| all
            .iter()
            .find(|r| r["track_id"] == t["id"] && r["uuid"] == t["uuid"])
            .unwrap())
        .collect::<Vec<_>>());
    let qp = dir.join("queue-request.json");
    save(&qp, &q)?;
    save_cover_preview(
        &dir,
        root,
        json!({"schema":"mixtape.guided-preview.v1","kind":"cover_queue","owned_workdir":root,"session":dir,"plan":qp,"plan_sha256":sha(&qp)?,"output":q["output"],"cancel_marker":dir.join("cancel.json")}),
    )?;
    let mut out = report(&v, &decisions, &run);
    out["status"] = json!("preview");
    out["preview"] = json!(dir);
    out["preview_sha256"] = json!(sha(&dir.join("preview-receipt.json"))?);
    out["eligible"] = json!(total);
    out["held"] = q["held_count"].clone();
    attach_holds(&mut out, &preview_holds);
    out["summary_text"]=json!(format!("历史缺图批量预览：已明确复核并核验新绑定{}条，{}条未复核/held/排除仍保留；只建立新隔离库，每批检查点与恢复，非front/发行verified。",total,all.len()-total));
    finish(&dir, out)
}
