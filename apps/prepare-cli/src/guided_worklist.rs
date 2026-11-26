//! Shared metadata-only choices for the quality and database-artwork entrances.
use super::*;
pub(super) fn playlists(ip: &Path, i: &inv::Inventory) -> Result<Vec<Value>> {
    let cat=ip.parent().ok_or("worklist_inventory_parent")?.join("catalog.json");
    require(i.source_assertions["catalog_sha256"]==json!(sha(&cat)?),"worklist_catalog_changed")?;
    let catalog=read(&cat)?;
    if i.sources.iter().any(|s|s.version.as_deref()==Some("rekordbox_active_membership.1")) {
        require(rekordbox::active_placements(&catalog,i)?==i.placements,"rekordbox_active_membership_changed")?;
        return rekordbox::playlist_choices(&catalog,i);
    }
    let mut counts=BTreeMap::<String,usize>::new();
    for p in &i.placements {*counts.entry(p.playlist_ref.clone()).or_default()+=1;}
    Ok(rows(&catalog["tables"],"djmdPlaylist")?.iter().filter(|p|p["Attribute"]==0 || counts.contains_key(p["ID"].as_str().unwrap_or(""))).map(|p|json!({"id":p["ID"],"name":p["Name"],"entries":counts.get(p["ID"].as_str().unwrap_or("")).copied().unwrap_or(0)})).collect())
}
pub(super) fn scope(i: &inv::Inventory, choices: &[Value], objects: &[Value], playlist: Option<&str>) -> Result<Value> {
    if let Some(id)=playlist {require(!choices.iter().any(|p|p["id"]==id && p["membership_state"]=="dynamic_members_not_evaluated"),"rekordbox_smart_playlist_membership_not_evaluated")?;}
    let positions=serde_json::to_value(&i.placements).map_err(|e|e.to_string())?;
    inv::worklist_scope::select(objects,positions.as_array().ok_or("worklist_positions")?,choices,playlist)
}
pub(super) fn scope_many(i:&inv::Inventory, choices:&[Value], objects:&[Value], ids:&[String])->Result<Value> {
    let positions=serde_json::to_value(&i.placements).map_err(|e|e.to_string())?;
    inv::worklist_scope::select_many(objects,positions.as_array().ok_or("worklist_positions")?,choices,ids)
}
pub(super) fn saved_ids(q:&Value)->Result<Vec<String>> {
    let ids=if let Some(v)=q.get("playlist_ids") {
        rows(&json!({"ids":v}),"ids")?.iter().map(|v|v.as_str().map(str::to_owned).ok_or("worklist_playlist_id".into())).collect::<Result<Vec<_>>>()?
    } else {q["playlist_id"].as_str().map(str::to_owned).into_iter().collect()};
    validate_ids(&ids)?;Ok(ids)
}
fn validate_ids(ids:&[String])->Result<()> {
    require(ids.len()<=1024 && ids.iter().all(|s|!s.trim().is_empty()) && ids.iter().collect::<BTreeSet<_>>().len()==ids.len(),"worklist_playlist_selection_invalid")
}
pub(super) fn requested(a:&Args,q:&Value)->Result<Vec<String>> {
    require(a.opt("--scope").map_or(true,|s|s=="all"),"worklist_scope_all_or_playlists")?;
    let explicit=a.many("--playlist-id");
    require(a.opt("--scope")!=Some("all") || explicit.is_empty(),"worklist_choose_library_or_playlists")?;
    let mut ids=if a.opt("--scope")==Some("all"){vec![]}else if !explicit.is_empty(){explicit}else{saved_ids(q)?};
    validate_ids(&ids)?;ids.sort();Ok(ids)
}
pub(super) fn set_selection(q:&mut Value,ids:&[String]) {
    q["playlist_id"]=if ids.len()==1 {json!(ids[0])}else{Value::Null};q["playlist_ids"]=json!(ids);
}
#[cfg(test)] mod multi_tests {
    use super::*;
    #[test] fn exact_multi_selection_roundtrips_and_explicit_all_clears_saved_scope() {
        let mut a=Args::default();a.0.insert("--playlist-id".into(),vec!["b".into(),"a".into()]);
        let ids=requested(&a,&json!({"playlist_id":"older"})).unwrap();assert_eq!(ids,vec!["a","b"]);
        let mut q=json!({});set_selection(&mut q,&ids);assert_eq!(saved_ids(&q).unwrap(),ids);
        assert!(q["playlist_id"].is_null());
        a.0.clear();a.0.insert("--scope".into(),vec!["all".into()]);assert!(requested(&a,&q).unwrap().is_empty());
        a.0.insert("--playlist-id".into(),vec!["a".into()]);assert!(requested(&a,&q).is_err());
        a.0.clear();a.0.insert("--playlist-id".into(),vec!["a".into(),"a".into()]);assert!(requested(&a,&q).is_err());
    }
}
