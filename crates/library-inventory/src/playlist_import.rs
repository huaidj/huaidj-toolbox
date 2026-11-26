//! Bounded UTF-8 CSV and rekordbox attribute-only XML export adapters.
//! XML format: https://cdn.rekordbox.com/files/20200410160904/xml_format_list.pdf
//! No DTD, external entity, network, database, or source writes.
use super::*;
use std::collections::BTreeMap;
fn local_location(s: &str) -> Result<String> {
    let s = if let Some(s) = s
        .strip_prefix("file://localhost/")
        .or_else(|| s.strip_prefix("file:///"))
    {
        let mut out = Vec::new();
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' {
                require(i + 2 < b.len(), "URL escape")?;
                out.push(
                    u8::from_str_radix(
                        std::str::from_utf8(&b[i + 1..i + 3]).map_err(|e| e.to_string())?,
                        16,
                    )
                    .map_err(|e| e.to_string())?,
                );
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8(out).map_err(|e| e.to_string())?
    } else {
        s.to_owned()
    };
    require(
        path_ok(&s),
        "export location must be an explicit local Windows file",
    )?;
    Ok(s)
}
pub fn csv(raw: &str, name: &str) -> Result<Value> {
    require(raw.len() <= 8 * 1024 * 1024, "CSV size")?;
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut closed = false;
    let mut chars = raw.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                    closed = true;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' {
            require(field.is_empty() && !closed, "CSV quote position")?;
            quoted = true;
        } else if c == ',' {
            row.push(std::mem::take(&mut field));
            closed = false;
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            if row.iter().any(|s| !s.is_empty()) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
            closed = false;
        } else {
            require(!closed, "CSV trailing quoted data")?;
            field.push(c);
        }
        require(
            field.len() <= 65536 && row.len() <= 256 && rows.len() <= 100000,
            "CSV bounds",
        )?;
    }
    require(!quoted, "CSV unterminated quote")?;
    if !field.is_empty() || !row.is_empty() || closed {
        row.push(field);
        rows.push(row);
    }
    require(!rows.is_empty(), "CSV header required")?;
    let headers = rows.remove(0);
    let norm = |s: &str| s.trim().to_lowercase().replace([' ', '_'], "");
    let keys: Vec<_> = headers.iter().map(|s| norm(s)).collect();
    require(
        keys.iter().collect::<BTreeSet<_>>().len() == keys.len(),
        "CSV duplicate header",
    )?;
    let mut entries = Vec::new();
    let mut protected = Vec::new();
    for (ordinal, r) in rows.iter().enumerate() {
        require(r.len() == headers.len(), "CSV column count")?;
        let get = |names: &[&str]| {
            keys.iter()
                .position(|s| names.contains(&s.as_str()))
                .and_then(|i| (!r[i].trim().is_empty()).then(|| r[i].clone()))
        };
        let path = get(&["path", "location", "filepath"])
            .map(|s| local_location(&s))
            .transpose()?;
        let title = get(&["title", "name"]);
        let artist = get(&["artist"]);
        let version = get(&["version", "mix"]);
        let id = get(&["trackid"]);
        let ns = get(&["sourcenamespace"]);
        let db = get(&["databaseuuid"]);
        require(
            path.is_some()
                || (title.is_some() && artist.is_some())
                || (id.is_some() && ns.is_some() && db.is_some()),
            "CSV identity columns required",
        )?;
        entries.push(json!({"path":path,"title":title,"artist":artist,"version":version,"track_id":id,"source_namespace":ns,"database_uuid":db}));
        let export: BTreeMap<_, _> = headers.iter().cloned().zip(r.iter().cloned()).collect();
        protected.push(json!({"ordinal":ordinal,"all_export_fields":export}));
    }
    Ok(
        json!({"request":{"schema":"mixtape.playlist-migration-request.v1","playlist":name,"entries":entries},"protected_export":protected,"format":"UTF8 CSV with header and RFC4180 quoting; comma delimiter"}),
    )
}
#[derive(Debug)]
struct Node {
    name: String,
    attrs: BTreeMap<String, String>,
    children: Vec<Node>,
}
fn xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r')
        || (c >= '\u{20}' && c <= '\u{d7ff}')
        || (c >= '\u{e000}' && c <= '\u{fffd}')
        || (c >= '\u{10000}' && c <= '\u{10ffff}')
}
fn entity(s: &str) -> Result<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let e = &rest[at + 1..];
        let end = e.find(';').ok_or("XML entity end")?;
        let e = &e[..end];
        let c = match e {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let (v, radix) = if let Some(v) = e.strip_prefix("#x") {
                    (v, 16)
                } else if let Some(v) = e.strip_prefix('#') {
                    (v, 10)
                } else {
                    return Err("XML custom entity rejected".into());
                };
                char::from_u32(u32::from_str_radix(v, radix).map_err(|e| e.to_string())?)
                    .ok_or("XML character")?
            }
        };
        require(xml_char(c), "XML invalid character")?;
        out.push(c);
        rest = &rest[at + 1 + end + 1..];
    }
    out.push_str(rest);
    require(out.chars().all(xml_char), "XML invalid character")?;
    Ok(out)
}
fn attributes(s: &str) -> Result<(String, BTreeMap<String, String>)> {
    let name_end = s.find(char::is_whitespace).unwrap_or(s.len());
    let name = s[..name_end].to_owned();
    require(
        !name.is_empty()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_:-".contains(&c)),
        "XML tag name",
    )?;
    let mut rest = &s[name_end..];
    let mut attrs = BTreeMap::new();
    while !rest.trim().is_empty() {
        rest = rest.trim_start();
        let eq = rest.find('=').ok_or("XML attribute equals")?;
        let key = rest[..eq].trim();
        require(
            !key.is_empty()
                && key
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_:-".contains(&c)),
            "XML attribute name",
        )?;
        rest = rest[eq + 1..].trim_start();
        let quote = rest.chars().next().ok_or("XML attribute quote")?;
        require(
            matches!(quote, '\'' | '"'),
            "XML quoted attributes required",
        )?;
        let end = rest[1..].find(quote).ok_or("XML unclosed attribute")? + 1;
        require(
            !rest[1..end].contains('<') && end <= 65536,
            "XML attribute size/content",
        )?;
        let value = entity(&rest[1..end].replace(['\r', '\n', '\t'], " "))?;
        require(
            attrs.insert(key.into(), value).is_none() && attrs.len() <= 256,
            "XML duplicate/too many attributes",
        )?;
        rest = &rest[end + 1..];
        require(
            rest.is_empty() || rest.starts_with(char::is_whitespace),
            "XML attribute separator",
        )?;
    }
    Ok((name, attrs))
}
fn parse_xml(raw: &str) -> Result<Node> {
    require(raw.len() <= 32 * 1024 * 1024, "XML size")?;
    let mut rest = raw.trim_start_matches('\u{feff}');
    let mut stack: Vec<Node> = Vec::new();
    let mut root = None;
    let mut count = 0;
    while !rest.trim().is_empty() {
        rest = rest.trim_start();
        require(rest.starts_with('<'), "XML export text unsupported")?;
        if rest.starts_with("<?") {
            let end = rest.find("?>").ok_or("XML declaration")?;
            rest = &rest[end + 2..];
            continue;
        }
        if rest.starts_with("<!--") {
            let end = rest.find("-->").ok_or("XML comment")?;
            require(!rest[4..end].contains("--"), "XML comment syntax")?;
            rest = &rest[end + 3..];
            continue;
        }
        require(
            !rest.starts_with("<!"),
            "XML DTD/CDATA/entities unsupported",
        )?;
        let mut quote = None;
        let mut end = None;
        for (at, c) in rest.char_indices().skip(1) {
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else if c == '\'' || c == '"' {
                quote = Some(c);
            } else if c == '>' {
                end = Some(at);
                break;
            }
        }
        let end = end.ok_or("XML tag end")?;
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        if let Some(close) = tag.strip_prefix('/') {
            let n = stack.pop().ok_or("XML unexpected closing tag")?;
            require(close.trim() == n.name, "XML mismatched tags")?;
            if let Some(parent) = stack.last_mut() {
                parent.children.push(n);
            } else {
                require(root.is_none(), "XML multiple roots")?;
                root = Some(n);
            }
        } else {
            count += 1;
            require(count <= 200000 && stack.len() < 64, "XML node/depth bounds")?;
            let empty = tag.ends_with('/');
            let tag = if empty { &tag[..tag.len() - 1] } else { tag };
            let (name, attrs) = attributes(tag)?;
            let n = Node {
                name,
                attrs,
                children: vec![],
            };
            if empty {
                if let Some(p) = stack.last_mut() {
                    p.children.push(n);
                } else {
                    require(root.is_none(), "XML multiple roots")?;
                    root = Some(n);
                }
            } else {
                stack.push(n);
            }
        }
    }
    require(stack.is_empty(), "XML unclosed tags")?;
    root.ok_or("XML root required".into())
}
pub fn xml(i: &Inventory, raw: &str) -> Result<Value> {
    validate_inventory(i)?;
    let root = parse_xml(raw)?;
    require(
        root.name == "DJ_PLAYLISTS",
        "rekordbox DJ_PLAYLISTS root required",
    )?;
    let collection: Vec<_> = root
        .children
        .iter()
        .filter(|n| n.name == "COLLECTION")
        .collect();
    let pls: Vec<_> = root
        .children
        .iter()
        .filter(|n| n.name == "PLAYLISTS")
        .collect();
    require(
        collection.len() == 1 && pls.len() == 1,
        "one COLLECTION and PLAYLISTS required",
    )?;
    let mut ids = BTreeMap::new();
    let mut locations = BTreeMap::new();
    let mut exports = Vec::new();
    for t in &collection[0].children {
        require(
            t.name == "TRACK" && ids.len() < MAX_OBJECTS,
            "XML collection TRACK limit",
        )?;
        let id = t.attrs.get("TrackID").ok_or("XML TrackID required")?;
        let loc = t.attrs.get("Location").ok_or("XML Location required")?;
        let path = local_location(loc)?;
        require(ids.insert(id.clone(), t).is_none(), "XML duplicate TrackID")?;
        require(
            locations
                .insert(path.to_lowercase().replace('/', "\\"), t)
                .is_none(),
            "XML duplicate Location requires review",
        )?;
        exports.push(json!({"track_id":id,"path":path,"attributes":t.attrs,"cues":t.children.iter().filter(|n|n.name=="POSITION_MARK").map(|n|&n.attrs).collect::<Vec<_>>(),"grid":t.children.iter().filter(|n|n.name=="TEMPO").map(|n|&n.attrs).collect::<Vec<_>>(),"current_db_identity":"not_inferred"}));
    }
    let mut results = Vec::new();
    let mut nodes: Vec<(&Node, String)> = pls[0]
        .children
        .iter()
        .rev()
        .map(|n| (n, String::new()))
        .collect();
    let mut placements = 0;
    while let Some((n, parent)) = nodes.pop() {
        require(n.name == "NODE", "XML PLAYLISTS NODE required")?;
        let name = n.attrs.get("Name").ok_or("XML NODE Name")?;
        let path = format!("{parent}/{name}");
        match n.attrs.get("Type").map(String::as_str) {
            Some("0") => {
                for child in n.children.iter().rev() {
                    nodes.push((child, path.clone()));
                }
            }
            Some("1") => {
                let kt = n.attrs.get("KeyType").map(String::as_str).unwrap_or("0");
                require(matches!(kt, "0" | "1"), "XML KeyType")?;
                let mut entries = Vec::new();
                let mut keys = Vec::new();
                let mut found_ordinals = Vec::new();
                for tr in &n.children {
                    require(tr.name == "TRACK", "XML playlist TRACK required")?;
                    let key = tr.attrs.get("Key").ok_or("XML playlist Key")?;
                    let t = if kt == "0" {
                        ids.get(key)
                    } else {
                        locations.get(&local_location(key)?.to_lowercase().replace('/', "\\"))
                    };
                    let e = if let Some(t) = t {
                        Some(
                            json!({"path":local_location(t.attrs.get("Location").unwrap())?,"title":t.attrs.get("Name"),"artist":t.attrs.get("Artist"),"version":t.attrs.get("Mix").filter(|s|!s.is_empty())}),
                        )
                    } else if kt == "1" {
                        Some(json!({"path":local_location(key)?}))
                    } else {
                        None
                    };
                    if let Some(e) = e {
                        found_ordinals.push(keys.len());
                        entries.push(e);
                    }
                    keys.push(key.clone());
                    placements += 1;
                    require(placements <= 100000, "XML playlist entry limit")?;
                }
                let request = json!({"schema":"mixtape.playlist-migration-request.v1","playlist":path,"entries":entries});
                let mut result = workflow::playlist(i, &request)?;
                let matched = result["entries"]
                    .as_array()
                    .ok_or("XML migration entries")?;
                let by_ordinal: BTreeMap<_, _> = found_ordinals
                    .iter()
                    .copied()
                    .zip(matched.iter().cloned())
                    .collect();
                let ordered:Vec<Value>=keys.iter().enumerate().map(|(ordinal,key)| {
                let mut e=by_ordinal.get(&ordinal).cloned().unwrap_or_else(||json!({"state":"missing","object_refs":[],"candidates":[],"reason":"collection_key_missing","requested":{"export_key":key,"KeyType":kt}}));
                e["ordinal"]=json!(ordinal);e
            }).collect();
                result["missing"] = json!(ordered
                    .iter()
                    .filter(|e| e["state"] == "missing")
                    .collect::<Vec<_>>());
                result["ambiguous"] = json!(ordered
                    .iter()
                    .filter(|e| e["state"] == "ambiguous")
                    .collect::<Vec<_>>());
                result["entries"] = json!(ordered);
                result["export_keys"] = json!(keys);
                results.push(result);
            }
            _ => return Err("XML NODE Type".into()),
        }
    }
    Ok(
        json!({"schema":"mixtape.xml-playlist-migration-result.v1","playlists":results,"protected_export":exports,"collection_tracks":ids.len(),"playlist_entries":placements,"order_and_duplicates_preserved":true,"rb_write":false,"can_write":false}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_collection_key_preserves_playlist_order_and_export_fields() {
        let q = SnapshotInput {
            schema: "mixtape.inventory-input.v1".into(),
            source_kind: SourceKind::SyntheticSnapshot,
            observed_at: None,
            version: None,
            objects: vec![ObjectInput {
                object_ref: "one".into(),
                source_namespace: "fixture".into(),
                canonical_file_path: r"C:\a.wav".into(),
                expected_before: ExpectedBefore {
                    size: None,
                    mtime_ns: None,
                    full_sha256: None,
                    file_identity: None,
                },
                historical_track_id: None,
                historical_uuid: None,
                file_tags: Observation::unknown(),
                library_protected: Protected::unknown(),
                source_assertions: Value::Null,
                quality_observation: Observation::unknown(),
                scanner_report_sha256: None,
                uncertainty: vec![],
            }],
            placements: vec![],
            source_assertions: Value::Null,
        };
        let raw = serde_json::to_vec(&q).unwrap();
        let i = parse_snapshot(&raw, &hash(&raw), SourceKind::SyntheticSnapshot).unwrap();
        let v=xml(&i,r#"<DJ_PLAYLISTS><COLLECTION><TRACK TrackID="1" Location="file://localhost/C:/a.wav" Rating="255"/></COLLECTION><PLAYLISTS><NODE Type="1" Name="P" KeyType="0"><TRACK Key="1"/><TRACK Key="1"/><TRACK Key="99"/></NODE></PLAYLISTS></DJ_PLAYLISTS>"#).unwrap();
        assert_eq!(v["playlists"][0]["entries"][0]["state"], "matched");
        assert_eq!(v["playlists"][0]["entries"][1]["state"], "matched");
        assert_eq!(v["playlists"][0]["entries"][2]["state"], "missing");
        assert_eq!(v["playlists"][0]["entries"][2]["ordinal"], 2);
        assert_eq!(v["protected_export"][0]["attributes"]["Rating"], "255");
    }
    #[test]
    fn csv_unicode_multiline_quotes_and_duplicate_order() {
        let v=csv("Path,Title,Artist,Notes\r\nC:\\a.wav,\"同曲, Edit\",A,\"line1\nline2\"\r\nC:\\a.wav,\"同曲, Edit\",A,x","p").unwrap();
        assert_eq!(v["request"]["entries"].as_array().unwrap().len(), 2);
        assert_eq!(v["request"]["entries"][0]["title"], "同曲, Edit");
        assert_eq!(
            v["protected_export"][0]["all_export_fields"]["Notes"],
            "line1\nline2"
        );
        assert!(csv("Path,Path\nC:\\a,C:\\b", "p").is_err());
        assert!(csv("Path\n\"C:\\a", "p").is_err());
    }
    #[test]
    fn xml_entities_quotes_uris_and_bad_boundaries() {
        let n=parse_xml("<?xml version=\"1.0\"?><DJ_PLAYLISTS><TRACK Name=\"A &amp; B &#x4e2d;\" Location='file://localhost/C:/A%20B.wav'/></DJ_PLAYLISTS>").unwrap();
        assert_eq!(n.children[0].attrs["Name"], "A & B 中");
        assert_eq!(
            local_location(&n.children[0].attrs["Location"]).unwrap(),
            "C:/A B.wav"
        );
        for bad in [
            "<!DOCTYPE x><x/>",
            "<a><b/></c>",
            "<a X='1' X='2'/>",
            "<a X='&xx;'/>",
            "<a X='&#0;'/>",
            "<a/><a/>",
        ] {
            assert!(parse_xml(bad).is_err(), "{bad}");
        }
    }
}
