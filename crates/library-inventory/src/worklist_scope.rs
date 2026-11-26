//! Metadata-only playlist scope for quality and missing-artwork worklists.
//! Selection never opens audio or authorizes a database write.
use serde_json::{json, Value};
use std::collections::BTreeSet;
pub fn select(objects: &[Value], placements: &[Value], playlists: &[Value], playlist: Option<&str>) -> Result<Value, String> {
    select_many(objects, placements, playlists, &playlist.map(str::to_owned).into_iter().collect::<Vec<_>>())
}
/// A union of exact playlist IDs preserves positions but processes each identity once.
/// Empty IDs explicitly mean the whole library; an empty selected playlist stays empty.
pub fn select_many(objects: &[Value], placements: &[Value], playlists: &[Value], ids: &[String]) -> Result<Value, String> {
    let chosen = ids.iter().map(String::as_str).collect::<BTreeSet<_>>();
    if ids.len()>1024 || chosen.len()!=ids.len() || chosen.iter().any(|id|id.trim().is_empty()) {return Err("worklist_playlist_selection_invalid".into());}
    for id in &chosen {
        let matched=playlists.iter().filter(|p|p["id"]==*id).collect::<Vec<_>>();
        if matched.len()!=1 {return Err("worklist_exact_playlist_required".into());}
        if matched[0]["membership_state"]=="dynamic_members_not_evaluated" {return Err("rekordbox_smart_playlist_membership_not_evaluated".into());}
    }
    let scoped=!chosen.is_empty();
    let playlist=if chosen.len()==1 {chosen.iter().next().copied()} else {None};
    let positions: Vec<_> = placements.iter().filter(|p| !scoped || p["playlist_ref"].as_str().is_some_and(|id|chosen.contains(id))).cloned().collect();
    let blocked: BTreeSet<_> = objects.iter().filter(|o| o["state"] == "excluded" || o["history"]["excluded"] == true)
        .filter_map(|o| o["path"].as_str()).map(super::quality_coverage::path_key).collect();
    let wanted: BTreeSet<_> = if scoped { positions.iter().flat_map(|p| p["object_refs"].as_array().into_iter().flatten())
        .filter_map(Value::as_str).map(str::to_owned).collect() } else { objects.iter().filter_map(|o|o["object_ref"].as_str()).map(str::to_owned).collect() };
    let unambiguous: BTreeSet<_> = positions.iter().filter(|p| p["state"] == "present" && p["object_refs"].as_array().is_some_and(|a| a.len()==1))
        .filter_map(|p| p["object_refs"][0].as_str()).collect();
    let mut selected=vec![];let mut ids=BTreeSet::new();let mut holds=vec![];
    for o in objects {
        let object=o["object_ref"].as_str().ok_or("worklist_object_ref")?;
        if !wanted.contains(object) {continue;}
        selected.push(json!({"object_ref":object,"track_id":o["track_id"],"uuid":o["uuid"],"path":o["path"],"state":o["state"],"excluded":o["history"]["excluded"]}));
        let reason = if o["path"].as_str().is_some_and(|p|blocked.contains(&super::quality_coverage::path_key(p))) {Some("excluded_identity_or_path_alias")}
            else if scoped && !unambiguous.contains(object) {Some("ambiguous_or_missing_playlist_position")}
            else if !o["track_id"].is_string() {Some("exact_track_id_missing")} else {None};
        if let Some(reason)=reason {holds.push(json!({"object_ref":object,"track_id":o["track_id"],"reason":reason}));}
        else {ids.insert(o["track_id"].as_str().unwrap().to_owned());}
    }
    let mut result=json!({"schema":"mixtape.library-worklist-scope.v1","playlist_id":playlist,"mode":if chosen.len()>1{"playlists"}else if scoped{"playlist"}else{"whole_library"},"objects":selected,"positions":positions,"eligible_ids":ids,"holds":holds,"audio_read_attempts":0,"network_requests":0,"rb_write":false});
    if chosen.len()>1 {result["playlist_ids"]=json!(chosen);}
    Ok(result)
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn repeats_missing_ambiguous_and_excluded_alias_do_not_expand_audio_scope() {
        let objects=vec![json!({"object_ref":"a","track_id":"1","path":"D:/x.wav"}),json!({"object_ref":"alias","track_id":"2","path":"d:\\X.wav","state":"excluded"}),json!({"object_ref":"b","track_id":"3","path":"D:/b.wav"}),json!({"object_ref":"c","track_id":"4","path":"D:/c.wav"})];
        let placements=vec![json!({"playlist_ref":"p","ordinal":2,"object_refs":["a"],"state":"present"}),json!({"playlist_ref":"p","ordinal":5,"object_refs":["b"],"state":"present"}),json!({"playlist_ref":"p","ordinal":7,"object_refs":["b"],"state":"present"}),json!({"playlist_ref":"p","ordinal":8,"object_refs":[],"state":"missing"}),json!({"playlist_ref":"p","ordinal":9,"object_refs":["c","alias"],"state":"ambiguous"})];
        let playlists=vec![json!({"id":"p"}),json!({"id":"empty"})];
        let v=select(&objects,&placements,&playlists,Some("p")).unwrap();
        assert_eq!(v["eligible_ids"],json!(["3"]));assert_eq!(v["positions"],json!(placements));assert_eq!(v["holds"].as_array().unwrap().len(),3);
        assert!(select(&objects,&placements,&playlists,Some("wrong")).is_err());
        assert_eq!(select(&objects,&placements,&playlists,Some("empty")).unwrap()["eligible_ids"],json!([]));
        assert_eq!(select(&objects,&placements,&playlists,None).unwrap()["eligible_ids"],json!(["3","4"]));
    }
    #[test] fn multi_playlist_union_deduplicates_tracks_preserves_positions_and_excluded_aliases() {
        let objects=vec![json!({"object_ref":"a","track_id":"1","path":"F:/a.wav"}),json!({"object_ref":"b","track_id":"2","path":"F:/b.wav"}),json!({"object_ref":"alias","track_id":"3","path":"f:\\B.wav","state":"excluded"}),json!({"object_ref":"outside","track_id":"4","path":"F:/outside.wav"})];
        let placements=vec![json!({"playlist_ref":"p","ordinal":1,"object_refs":["a"],"state":"present"}),json!({"playlist_ref":"q","ordinal":2,"object_refs":["a"],"state":"present"}),json!({"playlist_ref":"q","ordinal":3,"object_refs":["b"],"state":"present"}),json!({"playlist_ref":"q","ordinal":4,"object_refs":[],"state":"missing"}),json!({"playlist_ref":"r","ordinal":1,"object_refs":["outside"],"state":"present"})];
        let playlists=vec![json!({"id":"p"}),json!({"id":"q"}),json!({"id":"empty"})];
        let scope=select_many(&objects,&placements,&playlists,&["q".into(),"p".into()]).unwrap();
        assert_eq!(scope["mode"],"playlists");assert_eq!(scope["playlist_ids"],json!(["p","q"]));assert_eq!(scope["eligible_ids"],json!(["1"]));
        assert_eq!(scope["objects"].as_array().unwrap().len(),2);assert_eq!(scope["positions"].as_array().unwrap().len(),4);
        assert_eq!(scope["holds"][0]["reason"],"excluded_identity_or_path_alias");
        assert_eq!(select_many(&objects,&placements,&playlists,&["empty".into()]).unwrap()["objects"],json!([]));
        assert!(select_many(&objects,&placements,&playlists,&["p".into(),"p".into()]).is_err());
        assert!(select_many(&objects,&placements,&playlists,&["missing".into()]).is_err());
    }
    #[test] fn unresolved_smart_playlist_cannot_silently_become_an_empty_or_whole_library_scan() {
        let playlists=vec![json!({"id":"p","membership_state":"dynamic_members_not_evaluated"})];
        assert_eq!(select_many(&[],&[],&playlists,&["p".into()]).unwrap_err(),"rekordbox_smart_playlist_membership_not_evaluated");
    }
}
