//! Metadata-only first-use inputs. No decoder, network lookup or media open.
//! Prior denied identities and paths survive database revisions in owned state.
use super::*;

fn initial_metadata(raw: &Value, length: &Value) -> Value {
    let mut metadata=json!({"title":raw["title"],"artist":raw["artist"],"album":raw["album"]});
    // djmdContent.Length is declared integer seconds, not an audio measurement.
    // Invalid/missing values remain unknown rather than being coerced to zero.
    if let Some(seconds)=length.as_u64().filter(|s| (1..=86400).contains(s)) {
        metadata["seconds"]=json!(seconds);
        metadata["seconds_provenance"]=json!({"source":"rekordbox_declared_integer_seconds","field":"djmdContent.Length","unit":"seconds","audio_measurement":false,"quality_claim":false});
    }
    metadata
}

fn inherit(state: &Path, database: &Value) -> Result<(Vec<Value>, Vec<Value>)> {
    let base=state.join("坏DJ工具箱-State").join("rekordbox");
    huaidj_identity_cover::source_index::no_links(&base)?;
    if !base.exists() {return Ok((vec![],vec![]));}
    let mut holds=vec![];let mut evidence=vec![];let mut count=0;
    for entry in fs::read_dir(&base).map_err(|e|e.to_string())? {
        let entry=entry.map_err(|e|e.to_string())?;
        let name=entry.file_name().to_string_lossy().into_owned();
        if name.len()!=64 || !name.bytes().all(|c|c.is_ascii_hexdigit()) {continue;}
        count+=1;require(count<=256,"rekordbox_initial_context_history_limit")?;
        require(entry.file_type().map_err(|e|e.to_string())?.is_dir(),"rekordbox_initial_context_history_not_directory")?;
        let found=match latest(state,&name) {Ok(v)=>v,Err(e) if e=="rekordbox_internal_context_unavailable"=>continue,Err(e)=>return Err(e)};
        let ctx=&found["document"];
        let old_db=Path::new(text(ctx,"database")?);
        let new_db=Path::new(database.as_str().ok_or("rekordbox_initial_database_path")?);
        if key(&old_db.to_string_lossy())!=key(&new_db.to_string_lossy()) {continue;}
        let quality=pinned(&ctx["quality_session"])?;
        require(quality["inputs"]==ctx["quality_inputs"],"rekordbox_initial_prior_quality_binding_changed")?;
        let inputs=&ctx["quality_inputs"];
        let iv=pinned(&inputs["inventory"])?;let audit=pinned(&inputs["audit"])?;pinned(&inputs["historical"])?;
        let old=inv::read_inventory(&serde_json::to_vec(&iv).map_err(|e|e.to_string())?)?;
        require(old.source_assertions["database_sha256"]==ctx["database_sha256"] && audit["summary"]["source_DB_sha256"]==ctx["database_sha256"],"rekordbox_initial_prior_snapshot_changed")?;
        let mut args=Args::default();
        for (arg,field) in [("--inventory","inventory"),("--coverage-audit","audit"),("--cache","historical")] {args.0.insert(arg.into(),vec![text(&inputs[field],"path")?.into()]);}
        require(quality::inputs(&args)?==*inputs,"rekordbox_initial_prior_inputs_changed")?;
        let index=old.objects.iter().map(|o|(o.input.object_ref.as_str(),&o.input)).collect::<BTreeMap<_,_>>();
        for field in ["missing_references","existing_references"] {
            for r in rows(&audit,field)? {
                // Historical existing-cover rows without a readability field
                // did not establish an audio denial. Initial rows always do.
                if field=="existing_references" && !huaidj_identity_cover::history::initial_read_policy(&audit)
                    && r["audio_readability"].as_str().is_none()
                    && !matches!(r["category"].as_str(),Some("path_permission_denied"|"path_not_checked_permission_branch_stopped")) {continue;}
                if !huaidj_identity_cover::history::audio_read_excluded(r,&audit) {continue;}
                let o=index.get(text(r,"object_ref")?).ok_or("rekordbox_initial_prior_identity_missing")?;
                holds.push(json!({"id":o.historical_track_id,"uuid":o.historical_uuid,"path":o.canonical_file_path,"reason":r["audio_readability"],"category":r["category"],"context":found["reference"]}));
            }
        }
        evidence.push(found["reference"].clone());
    }
    Ok((holds,evidence))
}

pub(super) fn create(auto: &Value, root: &Path, state: &Path) -> Result<Value> {
    state_directory(state,text(auto,"database_sha256")?)?;
    let ip=Path::new(text(&auto["inventory"],"path")?);
    let iv=pinned(&auto["inventory"])?;
    let i=inv::read_inventory(&serde_json::to_vec(&iv).map_err(|e|e.to_string())?)?;
    require(i.source_assertions["database_sha256"]==auto["database_sha256"],"rekordbox_initial_snapshot_changed")?;
    let (prior,evidence)=inherit(state,&auto["database"])?;
    let denied_paths=prior.iter().filter_map(|p|p["path"].as_str()).map(key).collect::<BTreeSet<_>>();
    let denied_uuids=prior.iter().filter_map(|p|p["uuid"].as_str()).filter(|u|!u.is_empty()).collect::<BTreeSet<_>>();
    let mut blocked_paths=denied_paths;
    for o in &i.objects {
        if o.input.historical_uuid.as_deref().is_some_and(|u|denied_uuids.contains(u)) {blocked_paths.insert(key(&o.input.canonical_file_path));}
    }
    let dir=unique_dir(root,"library-initial")?;
    let mut missing=vec![];let mut existing=vec![];let mut blocked=0;
    for o in &i.objects {
        let raw=row(o);let excluded=blocked_paths.contains(&key(&o.input.canonical_file_path));
        if excluded {blocked+=1;}
        let r=json!({"object_ref":raw["object_ref"],"id":raw["track_id"],"uuid":raw["uuid"],"path":raw["path"],
            "category":if excluded{"inherited_audio_read_exclusion"}else{"local_sources_not_checked"},
            "audio_readability":if excluded{"inherited_original_or_path_alias_excluded"}else{"not_checked_explicit_selected_read_only"},
            "audio_snapshot_sha256":null,"candidates":[],"metadata":initial_metadata(&raw,&o.input.source_assertions["original_row"]["Length"])});
        if raw["cover_path"].as_str().is_some_and(|p|!p.is_empty()) {existing.push(r);} else {missing.push(r);}
    }
    let audit=dir.join("initial-coverage.json");
    save(&audit,&json!({"summary":{"schema":"MixtapeOfflineCoverCoverageAudit.v1.1","initial_read_policy":"mixtape.library-initial-read-policy.v1","source_DB_sha256":auto["database_sha256"],"catalog_rows":i.objects.len(),"empty_reference_rows":missing.len(),"existing_reference_rows":existing.len(),"excluded_records":blocked,"audio_read_attempts":0},"missing_references":missing,"existing_references":existing,"inherited_exclusions":prior,"inherited_contexts":evidence}))?;
    let empty=dir.join("unmeasured-health.json");
    save(&empty,&json!({"schema":"mixtape.health-scan-result.v1","status":"not_started","items":[],"audio_read_attempts":0,"fresh_scanner_batches":0,"initial_metadata_only":true}))?;
    let mut args=Args::default();
    for (name,path) in [("--inventory",ip),("--coverage-audit",audit.as_path()),("--cache",empty.as_path())] {args.0.insert(name.into(),vec![path.to_string_lossy().into_owned()]);}
    let quality=quality::open(&args,root)?;
    let quality_dir=Path::new(text(&quality,"quality_session")?);
    let quality_path=quality_dir.join("quality-session.json");let saved_quality=pinned(&reference(&quality_path)?)?;
    let history=history::ledger(&args,root)?;let history_dir=Path::new(text(&history,"history_session")?);
    for r in rows(&read(&audit)?,"inherited_contexts")? {pinned(r)?;}
    let registry=state_directory(state,text(auto,"database_sha256")?)?;fs::create_dir_all(&registry).map_err(|e|e.to_string())?;
    let context=registry.join(format!("context-{}.json",dir.file_name().ok_or("rekordbox_initial_revision")?.to_string_lossy().trim_start_matches("library-initial-")));
    let document=json!({"schema":"mixtape.rekordbox-workflow-context.v1","database":auto["database"],"database_sha256":auto["database_sha256"],"quality_session":reference(&quality_path)?,"quality_inputs":saved_quality["inputs"],"history_saved":{"session":history_dir,"owned_root":root,"head":reference(&history_dir.join("history-ledger.json"))?},"additional_history":null,"initial_library":true,"inherited_excluded_records":blocked,"automatic_scan":false,"original_library_write":false});
    save(&context,&document)?;
    Ok(json!({"reference":reference(&context)?,"document":document}))
}

#[cfg(test)] mod tests {
    use super::*;
    fn root() -> PathBuf {
        unique_dir(&std::env::temp_dir(),"rekordbox-first-use").unwrap()
    }
    fn fixture(root:&Path,hash:&str,tracks:&[(&str,&str,&str,bool)]) -> Value {
        fixture_lengths(root,hash,tracks,&[])
    }
    fn fixture_lengths(root:&Path,hash:&str,tracks:&[(&str,&str,&str,bool)],lengths:&[(&str,Value)]) -> Value {
        let session=unique_dir(root,"auto-fixture").unwrap();let library=session.join("library");fs::create_dir(&library).unwrap();
        let catalog=library.join("catalog.json");
        let placements=tracks.iter().enumerate().map(|(n,(id,_,_,_))|json!({"PlaylistID":"p","ContentID":id,"TrackNo":n+1})).chain([json!({"PlaylistID":"p","ContentID":tracks[0].0,"TrackNo":tracks.len()+1}),json!({"PlaylistID":"p","ContentID":"missing","TrackNo":tracks.len()+2})]).collect::<Vec<_>>();
        let original_rows=tracks.iter().map(|(id,uuid,path,cover)| {
            let mut r=json!({"ID":id,"UUID":uuid,"FolderPath":path,"ImagePath":if *cover{"old.jpg"}else{""}});
            if let Some((_,length))=lengths.iter().find(|(target,_)|target==id) {r["Length"]=length.clone();}
            r
        }).collect::<Vec<_>>();
        save(&catalog,&json!({"database_sha256":hash,"tables":{"djmdContent":original_rows,"djmdPlaylist":[{"ID":"p","Name":"演出 / é 😀","Attribute":0,"ParentID":"root"},{"ID":"empty","Name":"空歌单","Attribute":0,"ParentID":"root"}],"djmdSongPlaylist":placements}})).unwrap();
        let mut protected=inv::Protected::unknown();protected.manual_rating=inv::Observation::known(json!(4));protected.notes=inv::Observation::known(json!("保留 é Ａ 😀"));
        let objects=tracks.iter().enumerate().map(|(n,(id,uuid,path,_))|inv::ObjectInput{object_ref:format!("rb-{id}-{uuid}"),source_namespace:format!("readonly_database:{hash}"),canonical_file_path:(*path).into(),expected_before:inv::ExpectedBefore{size:None,mtime_ns:None,full_sha256:None,file_identity:None},historical_track_id:Some((*id).into()),historical_uuid:Some((*uuid).into()),file_tags:inv::Observation::unknown(),library_protected:protected.clone(),source_assertions:json!({"original_row":original_rows[n]}),quality_observation:inv::Observation::unknown(),scanner_report_sha256:None,uncertainty:vec![]}).collect();
        let mut input=inv::SnapshotInput{schema:"mixtape.inventory-input.v1".into(),source_kind:inv::SourceKind::HistoricalExport,observed_at:None,version:Some("rekordbox_active_membership.1".into()),objects,placements:vec![],source_assertions:json!({"catalog_sha256":sha(&catalog).unwrap(),"database_sha256":hash})};
        let bytes=serde_json::to_vec(&input).unwrap();let original=inv::parse_snapshot(&bytes,&inv::hash(&bytes),inv::SourceKind::HistoricalExport).unwrap();input.placements=rekordbox::active_placements(&read(&catalog).unwrap(),&original).unwrap();
        let bytes=serde_json::to_vec(&input).unwrap();let i=inv::parse_snapshot(&bytes,&inv::hash(&bytes),inv::SourceKind::HistoricalExport).unwrap();
        let ip=library.join("inventory-active.json");save(&ip,&serde_json::to_value(i).unwrap()).unwrap();
        json!({"schema":"mixtape.rekordbox-auto-session.v1","session":session,"owned_workdir":root,"database":"C:/not-opened/master.db","database_sha256":hash,"inventory":reference(&ip).unwrap(),"catalog_sha256":sha(&catalog).unwrap(),"playlist_id":null,"state_root":root})
    }
    fn entry(auto:&Value,root:&Path,cover:bool,playlist:Option<&str>) -> Value {
        let session=Path::new(auto["session"].as_str().unwrap());let mut a=Args::default();
        a.0.insert("--run".into(),vec![session.to_string_lossy().into_owned()]);a.0.insert("--session-sha".into(),vec![sha(&session.join("rekordbox-session.json")).unwrap()]);
        if let Some(id)=playlist {a.0.insert("--playlist-id".into(),vec![id.into()]);}
        super::super::open(&a,root,cover).unwrap()
    }
    #[test] fn declared_length_is_integer_seconds_only_with_explicit_provenance() {
        let raw=json!({"title":"原文 é Ａ 😀","artist":"Artist","album":"Album"});
        for seconds in [1,334,86400] {
            let m=initial_metadata(&raw,&json!(seconds));
            for field in ["title","artist","album"] {assert_eq!(m[field],raw[field]);}
            assert_eq!(m["seconds"],seconds);
            assert_eq!(m["seconds_provenance"],json!({"source":"rekordbox_declared_integer_seconds","field":"djmdContent.Length","unit":"seconds","audio_measurement":false,"quality_claim":false}));
        }
        for invalid in [Value::Null,json!(0),json!(-1),json!("334"),json!(334.0),json!(true),json!(86401),json!(u64::MAX),json!({"real_bits":334.0_f64.to_bits()})] {
            let m=initial_metadata(&raw,&invalid);
            assert_eq!(m,raw,"invalid Length must remain absent: {invalid}");
            assert!(m.get("seconds").is_none());assert!(m.get("seconds_provenance").is_none());
        }
        assert_eq!(initial_metadata(&raw,&json!({})["Length"]),raw);
    }
    #[test] fn initialized_declared_length_reaches_signed_history_and_skips_audio_inspection() {
        let root=root();let mut auto=fixture_lengths(&root,&"a".repeat(64),&[("1","u1","C:/not-opened/known.mp3",false),("2","u2","C:/not-opened/malformed.mp3",false),("3","u3","C:/not-opened/unknown.mp3",false)],&[("1",json!(334)),("2",json!("234"))]);
        let ip=Path::new(auto["inventory"]["path"].as_str().unwrap()).to_owned();let original_inventory=fs::read(&ip).unwrap();
        super::super::prepare(&mut auto,&root).unwrap();let session=Path::new(auto["session"].as_str().unwrap());save(&session.join("rekordbox-session.json"),&auto).unwrap();
        let h=entry(&auto,&root,true,Some("p"));let history_dir=Path::new(h["history_session"].as_str().unwrap());
        let (ledger,decisions)=history::load(history_dir,&root).unwrap();assert!(decisions.is_empty());
        let objects=ledger["objects"].as_array().unwrap();let known=objects.iter().find(|r|r["track_id"]=="1").unwrap();
        assert_eq!(known["history"]["raw_metadata"]["seconds"],334);assert_eq!(known["history"]["raw_metadata"]["seconds_provenance"]["source"],"rekordbox_declared_integer_seconds");
        assert_eq!(online_cover::metadata(known).duration_ms,Some(334000));
        let observation=cover_duration::cached_observe(known,&root,&root,&root.join("no-cancel.json")).unwrap();
        assert_eq!(observation["state"],"not_needed");assert_eq!(observation["audio_read_attempts"],0);assert_eq!(observation["current_audio_read_attempts"],0);
        assert_eq!(cover_query_metadata(known,&observation).unwrap()["duration_ms"],334000);
        for id in ["2","3"] {
            let r=objects.iter().find(|r|r["track_id"]==id).unwrap();assert!(r["history"]["raw_metadata"].get("seconds").is_none());assert_eq!(online_cover::metadata(r).duration_ms,None);
        }
        assert!(objects.iter().all(|r|r["history"]["excluded"]==false));assert_eq!(h["worklist_scope"]["positions"].as_array().unwrap().len(),5);assert_eq!(h["audio_read_attempts"],0);assert_eq!(h["network_requests"],0);
        let quality=entry(&auto,&root,false,Some("p"));assert_eq!(quality["counts"]["unmeasured"],3);assert_eq!(quality["fresh_scanner_batches"],0);assert_eq!(quality["audio_read_attempts"],0);
        let signed_path=Path::new(ledger["session"].as_str().unwrap()).join("history-ledger.json");
        let signed_before=fs::read(&signed_path).unwrap();
        super::super::prepare(&mut auto,&root).unwrap();assert_eq!(fs::read(&signed_path).unwrap(),signed_before);assert_eq!(fs::read(ip).unwrap(),original_inventory);
    }
    #[test] fn first_library_has_both_worklists_without_audio_or_internal_file_selection() {
        let root=root();let mut auto=fixture(&root,&"a".repeat(64),&[("1","u1","C:/not-opened/new.wav",false),("2","u2","c:/NOT-OPENED/new.wav",false),("3","u3","C:/not-opened/other.wav",true)]);
        super::super::prepare(&mut auto,&root).unwrap();let session=Path::new(auto["session"].as_str().unwrap());save(&session.join("rekordbox-session.json"),&auto).unwrap();
        let before=fs::read(session.join("rekordbox-session.json")).unwrap();
        let quality=entry(&auto,&root,false,Some("p"));assert_eq!(quality["counts"]["unmeasured"],3);assert_eq!(quality["initial_library"],true);assert_eq!(quality["fresh_scanner_batches"],0);assert_eq!(quality["audio_read_attempts"],0);assert_eq!(quality["worklist_scope"]["positions"].as_array().unwrap().len(),5);assert_eq!(quality["objects"][0]["notes"],"保留 é Ａ 😀");assert!(quality["objects"][0]["quality"].is_null());
        let history=entry(&auto,&root,true,Some("p"));assert_eq!(history["counts"]["local_source_inspection_needed"],2);assert_eq!(history["existing_reference_rows"],1);assert_eq!(history["eligible"],0);assert_eq!(history["network_requests"],0);assert_eq!(history["audio_read_attempts"],0);assert_eq!(history["automatic_dependencies"]["manual_internal_file_selection"],false);
        let empty=entry(&auto,&root,false,Some("empty"));assert_eq!(empty["scope_summary"]["records"],0);assert_eq!(fs::read(session.join("rekordbox-session.json")).unwrap(),before);
        let found=latest(&root,&"a".repeat(64)).unwrap();let audit=Path::new(found["document"]["quality_inputs"]["audit"]["path"].as_str().unwrap());let original=fs::read(audit).unwrap();fs::write(audit,[original.as_slice(),b" "].concat()).unwrap();
        let mut a=Args::default();a.0.insert("--run".into(),vec![session.to_string_lossy().into_owned()]);a.0.insert("--session-sha".into(),vec![sha(&session.join("rekordbox-session.json")).unwrap()]);assert_eq!(super::super::open(&a,&root,false).unwrap_err(),"rekordbox_internal_context_input_changed");fs::write(audit,original).unwrap();
    }
    #[test] fn changed_database_preserves_denied_uuid_moved_path_and_new_alias_and_rejects_changed_prior_evidence() {
        let root=root();let old=fixture(&root,&"a".repeat(64),&[("1","u-denied","C:/not-opened/denied.wav",false),("2","u-ok","C:/not-opened/ok.wav",true)]);
        let ip=Path::new(old["inventory"]["path"].as_str().unwrap());let i=inventory(ip).unwrap();let mut refs=i.objects.iter().map(|o|json!({"object_ref":o.input.object_ref,"id":o.input.historical_track_id,"uuid":o.input.historical_uuid,"audio_readability":"readable_size_matches_snapshot","category":"source_index_not_covered_no_candidate_found","candidates":[]})).collect::<Vec<_>>();refs[0]["audio_readability"]=json!("permission_denied");refs[0]["category"]=json!("path_permission_denied");
        let ap=root.join("prior-audit.json");save(&ap,&json!({"summary":{"schema":"MixtapeOfflineCoverCoverageAudit.v1.1","source_DB_sha256":"a".repeat(64),"catalog_rows":2,"empty_reference_rows":1},"missing_references":[refs[0]],"existing_references":[refs[1]]})).unwrap();
        let hp=root.join("prior-health.json");save(&hp,&json!({"schema":"mixtape.health-scan-result.v1","items":[]})).unwrap();let mut args=Args::default();for (arg,path) in [("--inventory",ip),("--coverage-audit",ap.as_path()),("--cache",hp.as_path())]{args.0.insert(arg.into(),vec![path.to_string_lossy().into_owned()]);}
        let quality=quality::open(&args,&root).unwrap();let qp=Path::new(quality["quality_session"].as_str().unwrap()).join("quality-session.json");let q=read(&qp).unwrap();let registry=state_directory(&root,&"a".repeat(64)).unwrap();fs::create_dir_all(&registry).unwrap();
        save(&registry.join("context-1.json"),&json!({"schema":"mixtape.rekordbox-workflow-context.v1","database":old["database"],"database_sha256":old["database_sha256"],"quality_session":reference(&qp).unwrap(),"quality_inputs":q["inputs"]})).unwrap();
        let mut current=fixture_lengths(&root,&"b".repeat(64),&[("9","u-denied","C:/not-opened/moved.wav",true),("10","u-new","c:/NOT-OPENED/denied.wav",false),("11","u-alias","c:/NOT-OPENED/moved.wav",false),("12","u-ok","C:/not-opened/ok.wav",false)],&[("9",json!(120)),("10",json!(120)),("11",json!(120)),("12",json!(150))]);
        super::super::prepare(&mut current,&root).unwrap();let session=Path::new(current["session"].as_str().unwrap());save(&session.join("rekordbox-session.json"),&current).unwrap();
        let quality=entry(&current,&root,false,None);assert_eq!(quality["counts"]["excluded"],3);assert_eq!(quality["counts"]["unmeasured"],1);assert_eq!(quality["worklist_scope"]["eligible_ids"],json!(["12"]));
        let cover=entry(&current,&root,true,None);assert_eq!(cover["counts"]["excluded"],2);assert_eq!(cover["counts"]["local_source_inspection_needed"],1);assert_eq!(cover["worklist_scope"]["holds"].as_array().unwrap().len(),3);
        let original=fs::read(&ap).unwrap();fs::write(&ap,[original.as_slice(),b" "].concat()).unwrap();let mut third=fixture(&root,&"c".repeat(64),&[("1","fresh","C:/not-opened/new.wav",false)]);assert_eq!(super::super::prepare(&mut third,&root).unwrap_err(),"rekordbox_internal_context_input_changed");assert!(latest(&root,&"c".repeat(64)).is_err());fs::write(ap,original).unwrap();
    }
}
