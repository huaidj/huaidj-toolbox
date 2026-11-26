// SPDX-License-Identifier: GPL-3.0-or-later
//! 只读浏览层：把「已经读到的曲库快照」整理成 rekordbox 习惯的两栗内容——
//! 左栗的歌单树（文件夹 + 歌单 + 每个节点的真实曲目数）和中栗的曲目页
//! （曲名/艺人/BPM/调/时长/星级/备注/格式/加入日期）。
//!
//! 边界：只读 `catalog.json`（读取曲库时已经导出的快照），不打开音频、不联网、
//! 不写曲库、不写任何数据库；返回的每个数字都来自这份快照，不做估算。
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const MAX_PAGE: usize = 500;

fn alive(row: &Value) -> bool {
    row["rb_local_deleted"].as_i64().unwrap_or(0) == 0
}
fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or("")
}
fn id_of(row: &Value) -> Result<String> {
    row["ID"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "曲库记录缺少编号".to_owned())
}
fn rows<'a>(catalog: &'a Value, table: &str) -> Result<&'a Vec<Value>> {
    catalog["tables"][table]
        .as_array()
        .ok_or_else(|| format!("曲库快照缺少 {table} 表"))
}

pub(super) struct Snapshot {
    pub(super) catalog: Value,
    pub(super) sha: String,
}

/// Read the snapshot that was exported when this library was read. The path is
/// derived from the pinned inventory the controller already holds.
pub(super) fn snapshot(c: &Controller) -> Result<Snapshot> {
    let library = c
        .library
        .as_ref()
        .ok_or("尚未读取曲库，请先读取 rekordbox 音乐收藏")?;
    let inventory = library["inventory"]
        .as_str()
        .ok_or("曲库快照位置缺失，请重新读取")?;
    let path = Path::new(inventory)
        .parent()
        .ok_or("曲库快照目录缺失")?
        .join("catalog.json");
    let pin = ReadOnlyFile::open(&path)?;
    // 曲库快照是「受保护的大文档」：raw_limit 只到 32 MiB，这里必须用同一把
    // SHA/FileID/不跟随链接的门、但上限 128 MiB 的入口（否则真实曲库会读不动）。
    let catalog = serde_json::from_slice(&pin.organization_document_bytes()?)
        .map_err(|e| e.to_string())?;
    pin.check()?;
    Ok(Snapshot {
        catalog,
        sha: pin.fact()["sha256"].as_str().unwrap_or_default().to_owned(),
    })
}


/// content id -> direct track count, over active (non-folder, non-deleted) playlists.
fn position_counts(catalog: &Value, active: &BTreeSet<String>) -> Result<(BTreeMap<String, u64>, BTreeMap<String, Vec<String>>)> {
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut members: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for s in rows(catalog, "djmdSongPlaylist")?.iter().filter(|s| alive(s)) {
        let playlist = text(s, "PlaylistID").to_owned();
        if !active.contains(&playlist) {
            continue;
        }
        *counts.entry(playlist.clone()).or_default() += 1;
        if let Some(content) = s["ContentID"].as_str() {
            members.entry(playlist).or_default().push(content.to_owned());
        }
    }
    Ok((counts, members))
}

/// The playlist tree: folders and playlists with parents, depth and real counts.
pub(super) fn tree(c: &Controller) -> Result<Value> {
    let s = snapshot(c)?;
    let library = c.library.as_ref().ok_or("尚未读取曲库")?;
    let all: Vec<&Value> = rows(&s.catalog, "djmdPlaylist")?
        .iter()
        .filter(|p| alive(p) && p["Attribute"].as_i64() != Some(1))
        .collect();
    let nodes_by_id: BTreeMap<String, &Value> = rows(&s.catalog, "djmdPlaylist")?
        .iter()
        .filter(|p| alive(p))
        .filter_map(|p| id_of(p).ok().map(|id| (id, p)))
        .collect();
    let active_ids: BTreeSet<String> = all.iter().filter_map(|p| id_of(p).ok()).collect();
    let (counts, members) = position_counts(&s.catalog, &active_ids)?;
    let folders = rows(&s.catalog, "djmdPlaylist")?
        .iter()
        .filter(|p| alive(p) && p["Attribute"].as_i64() == Some(1))
        .count();
    let mut nodes = vec![];
    for p in &all {
        let id = id_of(p)?;
        let mut path = vec![text(p, "Name").to_owned()];
        let mut seen = BTreeSet::from([id.clone()]);
        let mut parent = text(p, "ParentID").to_owned();
        let mut depth = 0usize;
        while !parent.is_empty() && parent != "root" && parent != "0" {
            if !seen.insert(parent.clone()) {
                break;
            }
            let Some(node) = nodes_by_id.get(&parent) else {
                break;
            };
            path.push(text(node, "Name").to_owned());
            parent = text(node, "ParentID").to_owned();
            depth += 1;
        }
        path.reverse();
        let smart = p["Attribute"].as_i64() == Some(4)
            || p["SmartList"].as_str().is_some_and(|v| !v.is_empty());
        let entries = counts.get(&id).copied().unwrap_or(0);
        nodes.push(json!({
            "id":id,
            "name":text(p, "Name"),
            "display_name":path.join(" / "),
            "parent_id":text(p, "ParentID"),
            "depth":depth,
            "is_folder":false,
            "seq":p["Seq"].as_i64().unwrap_or(0),
            "entries":entries,
            "empty":entries==0,
            "smart":smart,
            "membership_state":if smart && entries==0 {"dynamic_members_not_evaluated"} else {"stored_playlist_positions"},
        }));
    }
    // Folders are part of the tree even though they never hold songs themselves.
    let mut folder_nodes = vec![];
    for (id, p) in nodes_by_id.iter().filter(|(_, p)| p["Attribute"].as_i64() == Some(1)) {
        let mut path = vec![text(p, "Name").to_owned()];
        let mut seen = BTreeSet::from([id.clone()]);
        let mut parent = text(p, "ParentID").to_owned();
        let mut depth = 0usize;
        while !parent.is_empty() && parent != "root" && parent != "0" {
            if !seen.insert(parent.clone()) {
                break;
            }
            let Some(node) = nodes_by_id.get(&parent) else { break };
            path.push(text(node, "Name").to_owned());
            parent = text(node, "ParentID").to_owned();
            depth += 1;
        }
        path.reverse();
        // Unique tracks under this folder, counted over its playlist descendants.
        let mut subtree: BTreeSet<&str> = BTreeSet::new();
        for (child_id, child) in nodes_by_id.iter().filter(|(_, c)| c["Attribute"].as_i64() != Some(1)) {
            let mut walk = text(child, "ParentID").to_owned();
            let mut guard = BTreeSet::new();
            while !walk.is_empty() && walk != "root" && walk != "0" {
                if !guard.insert(walk.clone()) { break }
                if walk == *id {
                    if let Some(list) = members.get(child_id) {
                        for m in list { subtree.insert(m.as_str()); }
                    }
                    break;
                }
                match nodes_by_id.get(&walk) {
                    Some(node) => walk = text(node, "ParentID").to_owned(),
                    None => break,
                }
            }
        }
        let direct = nodes_by_id
            .iter()
            .filter(|(_, c)| c["Attribute"].as_i64() != Some(1) && text(c, "ParentID") == *id)
            .count();
        folder_nodes.push(json!({
            "id":id,
            "name":text(p, "Name"),
            "display_name":path.join(" / "),
            "parent_id":text(p, "ParentID"),
            "depth":depth,
            "is_folder":true,
            "seq":p["Seq"].as_i64().unwrap_or(0),
            "entries":subtree.len(),
            "child_playlists":direct,
            "empty":subtree.is_empty(),
            "smart":false,
            "membership_state":"folder",
        }));
    }
    nodes.extend(folder_nodes);
    nodes.sort_by(|a, b| {
        a["display_name"]
            .as_str()
            .unwrap_or("")
            .cmp(b["display_name"].as_str().unwrap_or(""))
            .then(a["id"].as_str().cmp(&b["id"].as_str()))
    });
    let positions: u64 = counts.values().sum();
    let unique: BTreeSet<&str> = members.values().flatten().map(String::as_str).collect();
    let records = rows(&s.catalog, "djmdContent")?
        .iter()
        .filter(|r| alive(r))
        .count();
    let summary = library["library_summary"].clone();
    Ok(json!({
        "schema":"mixtape.library-browse.v1",
        "read_only":true,"rb_write":false,"audio_read_attempts":0,"network_requests":0,"source_write":false,
        "database_sha256":library["database_sha256"],
        "catalog_sha256":s.sha,
        "counts":{
            "records":records,
            "playlists":all.len(),
            "folders":folders,
            "nodes":nodes.len(),
            "positions":positions,
            "tracks_in_playlists":unique.len(),
            "library_summary":summary,
        },
        "nodes":nodes,
    }))
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
fn bpm_text(raw: &Value) -> Value {
    match raw.as_i64() {
        Some(v) if v > 0 => json!(format!("{:.1}", v as f64 / 100.0)),
        _ => Value::Null,
    }
}
fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// One page of the current selection's tracks. `playlists` empty = the whole
/// music collection. Duplicated songs appear once, in playlist order.
pub(super) fn tracks(
    c: &Controller,
    playlists: &[String],
    offset: usize,
    limit: usize,
    sort: &str,
) -> Result<Value> {
    let s = snapshot(c)?;
    let library = c.library.as_ref().ok_or("尚未读取曲库")?;
    let content: Vec<&Value> = rows(&s.catalog, "djmdContent")?
        .iter()
        .filter(|r| alive(r))
        .collect();
    let by_id: BTreeMap<String, &Value> = content
        .iter()
        .filter_map(|r| id_of(r).ok().map(|id| (id, *r)))
        .collect();
    let artists: BTreeMap<String, String> = rows(&s.catalog, "djmdArtist")?
        .iter()
        .filter(|r| alive(r))
        .filter_map(|r| {
            r["Name"]
                .as_str()
                .map(|n| (text(r, "ID").to_owned(), n.to_owned()))
        })
        .collect();
    let genres: BTreeMap<String, String> = rows(&s.catalog, "djmdGenre")?
        .iter()
        .filter(|r| alive(r))
        .filter_map(|r| {
            r["Name"]
                .as_str()
                .map(|n| (text(r, "ID").to_owned(), n.to_owned()))
        })
        .collect();
    let albums: BTreeMap<String, String> = rows(&s.catalog, "djmdAlbum")?
        .iter()
        .filter(|r| alive(r))
        .filter_map(|r| {
            r["Name"]
                .as_str()
                .map(|n| (text(r, "ID").to_owned(), n.to_owned()))
        })
        .collect();
    let playlist_nodes: BTreeMap<String, &Value> = rows(&s.catalog, "djmdPlaylist")?
        .iter()
        .filter(|p| alive(p))
        .filter_map(|p| id_of(p).ok().map(|id| (id, p)))
        .collect();
    let mut chosen = playlists.to_vec();
    chosen.sort();
    chosen.dedup();
    let mut order: Vec<(String, u64, String)> = vec![]; // (content id, track no, playlist id)
    if chosen.is_empty() {
        let mut all: Vec<&Value> = by_id.values().copied().collect();
        all.sort_by(|a, b| {
            lower(text(a, "Title"))
                .cmp(&lower(text(b, "Title")))
                .then(text(a, "ID").cmp(text(b, "ID")))
        });
        for r in all {
            order.push((id_of(r)?, 0, String::new()));
        }
    } else {
        for id in &chosen {
            match playlist_nodes.get(id) {
                Some(node) if node["Attribute"].as_i64() == Some(1) => {
                    return Err("文件夹本身不放歌，请选择里面的歌单".into())
                }
                Some(_) => {}
                None => return Err("所选歌单已变化，请重新读取".into()),
            }
        }
        let wanted: BTreeSet<&String> = chosen.iter().collect();
        let mut grouped: BTreeMap<String, Vec<(&Value, u64)>> = BTreeMap::new();
        for row in rows(&s.catalog, "djmdSongPlaylist")?.iter().filter(|s| alive(s)) {
            let playlist = text(row, "PlaylistID").to_owned();
            if wanted.contains(&playlist) {
                grouped
                    .entry(playlist)
                    .or_default()
                    .push((row, row["TrackNo"].as_u64().unwrap_or(0)));
            }
        }
        for id in &chosen {
            let mut list = grouped.remove(id).unwrap_or_default();
            list.sort_by_key(|(_, no)| *no);
            for (row, no) in list {
                if let Some(content_id) = row["ContentID"].as_str() {
                    order.push((content_id.to_owned(), no, id.clone()));
                } else {
                    order.push((String::new(), no, id.clone()));
                }
            }
        }
    }
    // Rekordbox promises the same song is only handled once.
    let mut seen = BTreeSet::new();
    order.retain(|(content_id, _, _)| content_id.is_empty() || seen.insert(content_id.clone()));
    // 列表排序：照 rekordbox 的列头点击（曲名/艺人/调/时长/星级/格式/加入日期）。
    let key = |id: &str| -> (String, String, i64, i64, i64, String, String) {
        match by_id.get(id) {
            Some(row) => (
                lower(text(row, "Title")),
                row["ArtistID"].as_str().and_then(|a| artists.get(a)).map(String::clone).unwrap_or_default(),
                row["BPM"].as_i64().unwrap_or(0),
                row["Length"].as_i64().unwrap_or(0),
                row["Rating"].as_i64().unwrap_or(0),
                text(row, "DateCreated").to_owned(),
                text(row, "FolderPath").to_owned(),
            ),
            None => (String::new(), String::new(), 0, 0, 0, String::new(), String::new()),
        }
    };
    match sort {
        "title" => order.sort_by_key(|(id, _, _)| key(id).0),
        "artist" => order.sort_by_key(|(id, _, _)| key(id).1),
        "bpm" => order.sort_by_key(|(id, _, _)| std::cmp::Reverse(key(id).2)),
        "length" => order.sort_by_key(|(id, _, _)| std::cmp::Reverse(key(id).3)),
        "rating" => order.sort_by_key(|(id, _, _)| std::cmp::Reverse(key(id).4)),
        "added" => order.sort_by_key(|(id, _, _)| key(id).5),
        "format" => order.sort_by_key(|(id, _, _)| key(id).6),
        _ => {}
    }
    let total = order.len();
    let limit = limit.clamp(1, MAX_PAGE);
    let page = order
        .iter()
        .skip(offset)
        .take(limit)
        .map(|(content_id, track_no, playlist_id)| {
            let Some(row) = by_id.get(content_id) else {
                return json!({
                    "track_id":content_id,"missing":true,
                    "title":"这首歌在曲库里找不到了","artist":"","album":"",
                    "bpm":Value::Null,"length":Value::Null,"seconds":Value::Null,
                    "rating":0,"notes":"","format":"","added":"","cover":false,
                    "playlist_id":playlist_id,"track_no":track_no,"state":"missing",
                });
            };
            let path = text(row, "FolderPath");
            let format = path
                .rsplit('.')
                .next()
                .filter(|ext| ext.len() <= 5 && *ext != path)
                .map(|ext| ext.to_uppercase())
                .unwrap_or_default();
            let rating = row["Rating"].as_i64().unwrap_or(0).clamp(0, 5);
            let seconds = row["Length"].as_i64().filter(|v| *v > 0);
            let notes = row["Commnt"].as_str().unwrap_or("").to_owned();
            let has_bpm = row["BPM"].as_i64().is_some_and(|v| v > 0);
            let cover = !text(row, "ImagePath").is_empty();
            json!({
                "track_id":content_id,
                "missing":false,
                "title":text(row, "Title"),
                "artist":row["ArtistID"].as_str().and_then(|id| artists.get(id)).map(String::clone).unwrap_or_default(),
                "album":row["AlbumID"].as_str().and_then(|id| albums.get(id)).map(String::clone).unwrap_or_default(),
                "genre":row["GenreID"].as_str().and_then(|id| genres.get(id)).map(String::clone).unwrap_or_default(),
                "bpm":bpm_text(&row["BPM"]),
                "has_bpm":has_bpm,
                "seconds":seconds,
                "length":seconds.map(|v| clock(v as u64)),
                "rating":rating,
                "notes":notes,
                "format":format,
                "path":path,
                "added":text(row, "DateCreated"),
                "cover":cover,
                "playlist_id":playlist_id,
                "track_no":track_no,
                "state":if missing_fields(&row, cover, has_bpm, rating, &notes) { "incomplete" } else { "ok" },
            })
        })
        .collect::<Vec<_>>();
    let playlist_names: Vec<Value> = chosen
        .iter()
        .filter_map(|id| playlist_nodes.get(id))
        .map(|p| json!({"id":id_of(p).unwrap_or_default(),"name":text(p,"Name"),"display_name":playlist_display(&playlist_nodes, p)}))
        .collect();
    Ok(json!({
        "schema":"mixtape.library-tracks.v1",
        "read_only":true,"rb_write":false,"audio_read_attempts":0,"network_requests":0,
        "total":total,
        "offset":offset,
        "limit":limit,
        "returned":page.len(),
        "whole_library":chosen.is_empty(),
        "playlists":playlist_names,
        "catalog_sha256":s.sha,
        "database_sha256":library["database_sha256"],
        "tracks":page,
        "sort":sort,
    }))
}

/// What a DJ would want called out in the list: no cover, no tempo, no rating, no notes.
fn missing_fields(row: &Value, cover: bool, has_bpm: bool, rating: i64, notes: &str) -> bool {
    !cover || !has_bpm || rating == 0 || notes.is_empty() || text(row, "ImagePath").is_empty()
}

fn playlist_display(nodes: &BTreeMap<String, &Value>, p: &Value) -> String {
    let mut path = vec![text(p, "Name").to_owned()];
    let mut seen = BTreeSet::new();
    let mut parent = text(p, "ParentID").to_owned();
    while !parent.is_empty() && parent != "root" && parent != "0" {
        if !seen.insert(parent.clone()) { break }
        let Some(node) = nodes.get(&parent) else { break };
        path.push(text(node, "Name").to_owned());
        parent = text(node, "ParentID").to_owned();
    }
    path.reverse();
    path.join(" / ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture(state: &Path, catalog: Value) -> Result<Controller> {
        let backend = state.join("unused-backend.exe");
        fs::write(&backend, b"not executed").map_err(|e| e.to_string())?;
        let library_dir = state.join("library");
        fs::create_dir_all(&library_dir).map_err(|e| e.to_string())?;
        let path = library_dir.join("catalog.json");
        fs::write(&path, serde_json::to_vec(&catalog).unwrap()).map_err(|e| e.to_string())?;
        let inventory = library_dir.join("inventory-active.json");
        fs::write(&inventory, b"{}").map_err(|e| e.to_string())?;
        let mut c = Controller::new(Tool::Toolbox, backend, state.to_path_buf())?;
        c.library = Some(json!({
            "database_sha256":"snapshot",
            "inventory":inventory,
            "library_summary":{"records":3,"playlists":2},
        }));
        Ok(c)
    }

    fn catalog() -> Value {
        json!({"tables":{
            "djmdPlaylist":[
                {"ID":"f","Name":"演出","Attribute":1,"ParentID":"root","rb_local_deleted":0},
                {"ID":"p","Name":"暖场","Attribute":0,"ParentID":"f","Seq":1,"rb_local_deleted":0},
                {"ID":"q","Name":"收场","Attribute":0,"ParentID":"root","Seq":2,"rb_local_deleted":0},
                {"ID":"dead","Name":"已删除","Attribute":0,"ParentID":"root","rb_local_deleted":1}
            ],
            "djmdSongPlaylist":[
                {"PlaylistID":"p","ContentID":"1","TrackNo":1,"rb_local_deleted":0},
                {"PlaylistID":"p","ContentID":"2","TrackNo":2,"rb_local_deleted":0},
                {"PlaylistID":"q","ContentID":"2","TrackNo":1,"rb_local_deleted":0},
                {"PlaylistID":"q","ContentID":"3","TrackNo":2,"rb_local_deleted":0},
                {"PlaylistID":"q","ContentID":"9","TrackNo":3,"rb_local_deleted":1},
                {"PlaylistID":"dead","ContentID":"1","TrackNo":1,"rb_local_deleted":0}
            ],
            "djmdContent":[
                {"ID":"1","Title":"Alpha","ArtistID":"a1","AlbumID":"al1","GenreID":"g1","BPM":12800,"Length":272,"Rating":4,"Commnt":"备注一","ImagePath":"/PIONEER/Artwork/x/a.png","FolderPath":"C:/m/a.mp3","DateCreated":"2021-01-02","rb_local_deleted":0},
                {"ID":"2","Title":"beta","BPM":0,"Length":0,"Rating":0,"Commnt":null,"ImagePath":"","FolderPath":"C:/m/b.wav","DateCreated":"2022-02-03","rb_local_deleted":0},
                {"ID":"3","Title":"Gamma","BPM":17400,"Length":185,"Rating":5,"Commnt":"备注三","ImagePath":"/PIONEER/Artwork/x/c.png","FolderPath":"C:/m/c.flac","DateCreated":"2023-03-04","rb_local_deleted":0}
            ],
            "djmdArtist":[{"ID":"a1","Name":"Artist One","rb_local_deleted":0}],
            "djmdGenre":[{"ID":"g1","Name":"House","rb_local_deleted":0}],
            "djmdAlbum":[{"ID":"al1","Name":"Album One","rb_local_deleted":0}]
        }})
    }

    #[test] fn tree_counts_are_real_and_deleted_rows_stay_out() {
        let root = std::env::temp_dir().join(format!("library-view-tree-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&root).unwrap();
        let c = fixture(&root, catalog()).unwrap();
        let tree = tree(&c).unwrap();
        assert_eq!(tree["counts"]["playlists"], 2);
        assert_eq!(tree["counts"]["folders"], 1);
        assert_eq!(tree["counts"]["positions"], 4);
        assert_eq!(tree["counts"]["records"], 3);
        assert_eq!(tree["counts"]["tracks_in_playlists"], 3);
        assert_eq!(tree["rb_write"], false);
        let folder = tree["nodes"].as_array().unwrap().iter().find(|n| n["is_folder"] == true).unwrap();
        assert_eq!(folder["name"], "演出");
        assert_eq!(folder["entries"], 2);
        assert_eq!(folder["child_playlists"], 1);
        let warm = tree["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "p").unwrap();
        assert_eq!(warm["display_name"], "演出 / 暖场");
        assert_eq!(warm["depth"], 1);
        assert_eq!(warm["entries"], 2);
        fs::remove_dir_all(&root).ok();
    }

    #[test] fn whole_library_and_playlist_pages_report_real_totals_and_duplicates_once() {
        let root = std::env::temp_dir().join(format!("library-view-tracks-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&root).unwrap();
        let c = fixture(&root, catalog()).unwrap();
        let all = tracks(&c, &[], 0, 500, "playlist").unwrap();
        assert_eq!(all["total"], 3);
        assert_eq!(all["whole_library"], true);
        assert_eq!(all["tracks"][0]["title"], "Alpha");
        assert_eq!(all["tracks"][0]["bpm"], "128.0");
        assert_eq!(all["tracks"][0]["length"], "4:32");
        assert_eq!(all["tracks"][0]["artist"], "Artist One");
        assert_eq!(all["tracks"][0]["genre"], "House");
        assert_eq!(all["tracks"][0]["rating"], 4);
        assert_eq!(all["tracks"][0]["notes"], "备注一");
        assert_eq!(all["tracks"][0]["format"], "MP3");
        let both = tracks(&c, &["q".into(), "p".into()], 0, 500, "playlist").unwrap();
        assert_eq!(both["total"], 3);
        let ids: Vec<_> = both["tracks"].as_array().unwrap().iter().map(|t| t["track_id"].clone()).collect();
        assert_eq!(ids, vec![json!("1"), json!("2"), json!("3")]);
        assert_eq!(both["tracks"][0]["playlist_id"], "p");
        assert_eq!(both["tracks"][2]["playlist_id"], "q");
        let page = tracks(&c, &["p".into()], 1, 1, "playlist").unwrap();
        assert_eq!(page["total"], 2);
        assert_eq!(page["returned"], 1);
        assert_eq!(page["tracks"][0]["track_id"], json!("2"));
        assert_eq!(page["tracks"][0]["bpm"], Value::Null);
        assert_eq!(page["tracks"][0]["state"], "incomplete");
        assert_eq!(page["rb_write"], false);
        assert!(tracks(&c, &["f".into()], 0, 10, "playlist").is_err());
        assert!(tracks(&c, &["gone".into()], 0, 10, "playlist").is_err());
        fs::remove_dir_all(&root).ok();
    }

    #[test] fn browse_needs_the_library_and_never_writes() {
        let root = std::env::temp_dir().join(format!("library-view-empty-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&root).unwrap();
        let backend = root.join("unused-backend.exe");
        fs::write(&backend, b"not executed").unwrap();
        let c = Controller::new(Tool::Toolbox, backend, root.clone()).unwrap();
        assert!(tree(&c).is_err());
        assert!(tracks(&c, &[], 0, 10, "playlist").is_err());
        fs::remove_dir_all(&root).ok();
    }
}
