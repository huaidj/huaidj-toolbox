//! Read-only library suggestions and playlist migration, built on sealed inventory identities.
use super::*;
use std::collections::BTreeMap;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    schema: String,
    profile_source: String,
    preferred_genres: BTreeMap<String, u8>,
    use_context: Option<String>,
    #[serde(default)]
    derive_from_manual_stars: bool,
    #[serde(default = "minimum_examples")]
    min_manual_examples: usize,
}
fn minimum_examples() -> usize {
    3
}
fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
pub fn assistant(i: &Inventory, q: &Value) -> Result<Value> {
    let q: Profile = serde_json::from_value(q.clone()).map_err(|e| e.to_string())?;
    require(
        q.schema == "mixtape.library-assistant-request.v1"
            && !q.profile_source.trim().is_empty()
            && q.preferred_genres.len() <= 128
            && q.preferred_genres.values().all(|v| *v <= 5)
            && (1..=1000).contains(&q.min_manual_examples),
        "invalid_preference_profile",
    )?;
    let mut preference_keys = BTreeSet::new();
    for key in q.preferred_genres.keys() {
        require(!norm(key).is_empty() && preference_keys.insert(norm(key)), "duplicate_normalized_preference_genre")?;
    }
    let mut objects = Vec::new();
    let mut learned = BTreeMap::<String, Vec<(String, u8)>>::new();
    let mut aliases=BTreeMap::<String,Vec<(String,String,u8)>>::new();
    let paths:BTreeMap<_,_>=i.objects.iter().map(|o|(o.input.object_ref.as_str(),path_key(&o.input.canonical_file_path))).collect();
    let mut conflicting_alias_groups=0usize;
    if q.derive_from_manual_stars {
        for o in &i.objects {
            let p=&o.input.library_protected;
            if let (Some(g),Some(r))=(p.genre.value.as_ref().and_then(Value::as_str),p.manual_rating.value.as_ref().and_then(Value::as_u64)) {
                if p.genre.observed && p.manual_rating.observed && (1..=5).contains(&r) && !norm(g).is_empty() {
                    aliases.entry(path_key(&o.input.canonical_file_path)).or_default().push((o.input.object_ref.clone(),norm(g),r as u8));
                }
            }
        }
        for group in aliases.values() {
            let (reference,genre,rating)=&group[0];
            if group.iter().all(|(_,g,r)|g==genre && r==rating) {learned.entry(genre.clone()).or_default().push((reference.clone(),*rating));}
            else {conflicting_alias_groups+=1;}
        }
    }
    for o in &i.objects {
        let genre = o
            .input
            .library_protected
            .genre
            .value
            .as_ref()
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                o.input
                    .file_tags
                    .value
                    .as_ref()
                    .and_then(|v| v["genre"].as_str())
                    .map(str::to_owned)
            });
        let explicit = genre.as_ref().and_then(|g| {
            q.preferred_genres
                .iter()
                .find(|(k, _)| norm(k) == norm(g))
                .map(|(_, v)| *v)
        });
        let evidence = genre.as_ref().and_then(|g| learned.get(&norm(g)));
        // Exclude every identity of this physical file; duplicates are not independent evidence.
        let peer_evidence: Vec<_> = evidence
            .into_iter()
            .flatten()
            .filter(|(r, _)| paths.get(r.as_str()) != Some(&path_key(&o.input.canonical_file_path)))
            .cloned()
            .collect();
        let derived = if peer_evidence.len() >= q.min_manual_examples {
            Some(
                ((peer_evidence
                    .iter()
                    .map(|(_, v)| *v as usize)
                    .sum::<usize>()
                    + peer_evidence.len() / 2)
                    / peer_evidence.len()) as u8,
            )
        } else {
            None
        };
        let taste = explicit.or(derived);
        let notes = match (&genre, &q.use_context) {
            (Some(g), Some(c)) => Some(format!("{g} | {c}")),
            (Some(g), None) => Some(g.clone()),
            (None, Some(c)) => Some(c.clone()),
            _ => None,
        };
        objects.push(json!({"object_ref":o.input.object_ref,"protected":o.input.library_protected,"identity_state":o.identity_state,
            "suggestions":{"namespace":"read_only_taste_suggestions","taste_rating":taste,"classification":genre,"use_context":q.use_context,"notes":notes,"notes_state":"template_only_review_required","profile_source":q.profile_source,"basis":if explicit.is_some(){"existing_genre_and_explicit_user_preference"}else if derived.is_some(){"same_genre_other_manual_stars_1_to_5"}else{"insufficient_preference_evidence"},"peer_evidence":peer_evidence.iter().take(8).collect::<Vec<_>>(),"peer_evidence_count":peer_evidence.len(),"minimum_examples":q.min_manual_examples,"self_rating_excluded":true,"self_path_aliases_excluded":true,"independent_peer_paths":true,"conflicting_alias_groups_held":conflicting_alias_groups,"audio_style_inference":"not_run","quality_used_for_taste":false},"quality_observation":o.input.quality_observation}));
    }
    Ok(
        json!({"schema":"mixtape.library-assistant-result.v1","inventory_sha256":i.inventory_sha256,"objects":objects,"placements":i.placements,"can_write":false,"rb_write":false}),
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Migration {
    schema: String,
    playlist: String,
    entries: Vec<Entry>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: Option<String>,
    title: Option<String>,
    artist: Option<String>,
    version: Option<String>,
    track_id: Option<String>,
    source_namespace: Option<String>,
    database_uuid: Option<String>,
}
fn path_key(s: &str) -> String {
    s.replace('/', "\\").to_lowercase()
}
fn query_encode(s: &str) -> String {
    s.as_bytes()
        .iter()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(b) {
                (*b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Offers {
    schema: String,
    territory: String,
    target_format: String,
    budget: Option<huaidj_purchase_budget::Request>,
}
pub fn offers(i: &Inventory, q: &Value) -> Result<Value> {
    let q: Offers = serde_json::from_value(q.clone()).map_err(|e| e.to_string())?;
    require(
        q.schema == "mixtape.purchase-discovery-request.v1"
            && q.territory.len() == 2
            && !q.target_format.trim().is_empty(),
        "invalid_discovery_request",
    )?;
    let budget = match q.budget {
        Some(q) => {
            let view = health_view(i, Some(q))?;
            Some(
                json!({"report":view["budget"],"identity_bindings":view["budget_identity_bindings"]}),
            )
        }
        None => None,
    };
    let mut objects = Vec::new();
    let versions = version_resolutions(i);
    for o in &i.objects {
        let title = identity_resolution(i, o, "title");
        let artist = identity_resolution(i, o, "artist");
        let version = &versions[&o.input.object_ref];
        let mut links = Vec::new();
        if let (Some(t), Some(a)) = (title["value"].as_str(), artist["value"].as_str()) {
            let query = format!("{a} {t} {}", version["value"].as_str().unwrap_or(""));
            let query = query_encode(query.trim());
            links.push(json!({"provider":"Bandcamp","url":format!("https://bandcamp.com/search?q={query}"),"role":"search_only","price":null,"currency":null,"product_match":"not_verified"}));
            links.push(json!({"provider":"Beatport","url":format!("https://www.beatport.com/search?q={query}"),"role":"search_only","price":null,"currency":null,"product_match":"not_verified"}));
        }
        objects.push(json!({"object_ref":o.input.object_ref,"title":title,"artist":artist,"version":version,"links":links,"state":"discovery_needs_exact_release_version_review","territory":q.territory,"target_format":q.target_format,"complete_price_cny_cents":null}));
    }
    Ok(
        json!({"schema":"mixtape.purchase-discovery-result.v1","objects":objects,"budget":budget,"unknown_price_is_zero":false,"payment":false,"download":false,"network":"search_links_only_no_runtime_http","can_write":false}),
    )
}
pub fn playlist(i: &Inventory, q: &Value) -> Result<Value> {
    let q: Migration = serde_json::from_value(q.clone()).map_err(|e| e.to_string())?;
    require(
        q.schema == "mixtape.playlist-migration-request.v1"
            && !q.playlist.trim().is_empty()
            && q.entries.len() <= 100000,
        "invalid_playlist_request",
    )?;
    let mut entries = Vec::new();
    let mut placements: BTreeMap<String, Vec<Placement>> = BTreeMap::new();
    for p in &i.placements {
        for key in &p.object_refs {
            placements.entry(key.clone()).or_default().push(p.clone());
        }
    }
    let mut by_path: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut by_identity: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut by_id: BTreeMap<(String, String, String), Vec<usize>> = BTreeMap::new();
    let mut identities = Vec::new();
    for (at, o) in i.objects.iter().enumerate() {
        let view = Inventory {
            schema: i.schema.clone(),
            module_version: i.module_version.clone(),
            inventory_sha256: i.inventory_sha256.clone(),
            sources: i.sources.clone(),
            source_assertions: Value::Null,
            can_write: false,
            objects: vec![],
            placements: placements.remove(&o.input.object_ref).unwrap_or_default(),
        };
        let title = identity_resolution(&view, o, "title");
        let artist = identity_resolution(&view, o, "artist");
        let version = identity_resolution(&view, o, "version");
        by_path
            .entry(path_key(&o.input.canonical_file_path))
            .or_default()
            .push(at);
        if let (Some(t), Some(a)) = (title["normalized"].as_str(), artist["normalized"].as_str()) {
            by_identity
                .entry((t.into(), a.into()))
                .or_default()
                .push(at);
        }
        if let (Some(id), Some(uuid)) = (&o.input.historical_track_id, &o.input.historical_uuid) {
            by_id
                .entry((o.input.source_namespace.clone(), uuid.clone(), id.clone()))
                .or_default()
                .push(at);
        }
        identities.push((title, artist, version));
    }
    for (ordinal, e) in q.entries.iter().enumerate() {
        require(
            e.path.is_some()
                || (e.title.is_some() && e.artist.is_some())
                || (e.track_id.is_some()
                    && e.source_namespace.is_some()
                    && e.database_uuid.is_some()),
            "entry_identity_required",
        )?;
        let mut candidates = Vec::new();
        let mut strong = false;
        let mut unresolved = false;
        let mut indices: BTreeSet<&usize> = BTreeSet::new();
        if let Some(p) = &e.path {
            if let Some(a) = by_path.get(&path_key(p)) {
                indices.extend(a);
            }
        }
        if let (Some(t), Some(a)) = (&e.title, &e.artist) {
            if let Some(v) = by_identity.get(&(norm(t), norm(a))) {
                indices.extend(v);
            }
        }
        let mut resolved_scoped_identity = false;
        if let (Some(n), Some(u), Some(id)) = (&e.source_namespace, &e.database_uuid, &e.track_id) {
            if let Some(v) = by_id.get(&(n.clone(), u.clone(), id.clone())) {
                resolved_scoped_identity = true;
                indices.extend(v);
            }
        }
        for at in indices {
            let o = &i.objects[*at];
            let (title, artist, version) = &identities[*at];
            let exact_path = e
                .path
                .as_ref()
                .is_some_and(|p| path_key(p) == path_key(&o.input.canonical_file_path));
            let exact_id = e
                .track_id
                .as_ref()
                .is_some_and(|id| o.input.historical_track_id.as_ref() == Some(id))
                && e.source_namespace.as_ref() == Some(&o.input.source_namespace)
                && e.database_uuid.is_some()
                && e.database_uuid == o.input.historical_uuid;
            let metadata = e
                .title
                .as_ref()
                .is_some_and(|t| title["normalized"] == norm(t))
                && e.artist
                    .as_ref()
                    .is_some_and(|a| artist["normalized"] == norm(a));
            // A supplied namespace/UUID/ID constrains which record is requested.
            // Another record sharing its file path cannot replace that exact record.
            if resolved_scoped_identity && !exact_id {
                continue;
            }
            if !(exact_path || exact_id || metadata) {
                continue;
            }
            if let Some(v) = &e.version {
                if version["state"] == "supported" && version["normalized"] != norm(v) {
                    continue;
                }
            }
            let exact_version = e.version.as_ref().is_some_and(|v| {
                version["state"] == "supported" && version["normalized"] == norm(v)
            });
            let id_contradiction = e.track_id.is_some()
                && e.source_namespace.is_some()
                && e.database_uuid.is_some()
                && !exact_id;
            let path_contradiction = e.path.is_some() && !exact_path;
            let contradiction = id_contradiction
                || path_contradiction
                || e.title.as_ref().is_some_and(|t| {
                    title["state"] == "supported" && title["normalized"] != norm(t)
                })
                || e.artist.as_ref().is_some_and(|a| {
                    artist["state"] == "supported" && artist["normalized"] != norm(a)
                });
            let certain = !contradiction
                && ((exact_path || exact_id)
                    && !(e.version.is_some() && version["state"] != "supported")
                    || metadata && exact_version);
            strong |= certain;
            unresolved |= !certain;
            candidates.push(json!({"object_ref":o.input.object_ref,"basis":if exact_path{"exact_path"}else if exact_id{"namespace_database_track_id"}else{"title_artist_version"},"version":version,"certain":certain}));
        }
        let state = if candidates.is_empty() {
            "missing"
        } else if candidates.len() == 1 && strong && !unresolved {
            "matched"
        } else {
            "ambiguous"
        };
        entries.push(json!({"ordinal":ordinal,"state":state,"object_refs":if state=="matched"{vec![candidates[0]["object_ref"].clone()]}else{vec![]},"candidates":candidates,"requested":{"path":e.path,"title":e.title,"artist":e.artist,"version":e.version,"track_id":e.track_id,"source_namespace":e.source_namespace,"database_uuid":e.database_uuid}}));
    }
    let missing: Vec<_> = entries
        .iter()
        .filter(|e| e["state"] == "missing")
        .cloned()
        .collect();
    let ambiguous: Vec<_> = entries
        .iter()
        .filter(|e| e["state"] == "ambiguous")
        .cloned()
        .collect();
    Ok(
        json!({"schema":"mixtape.playlist-migration-result.v1","playlist":q.playlist,"inventory_sha256":i.inventory_sha256,"entries":entries,"missing":missing,"ambiguous":ambiguous,"order_and_duplicates_preserved":true,"can_write":false,"rb_write":false,"purchase":false}),
    )
}
pub fn m3u(raw: &str, base: &Path, name: &str) -> Result<Value> {
    require(raw.len() <= 8 * 1024 * 1024, "m3u_limit")?;
    let mut entries = Vec::new();
    for line in raw.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        require(
            !line.contains("://") && !line.starts_with("\\\\"),
            "only_local_m3u_paths",
        )?;
        let p = Path::new(line);
        let p = if p.is_absolute() {
            p.to_path_buf()
        } else {
            base.join(p)
        };
        let mut clean = std::path::PathBuf::new();
        for c in p.components() {
            match c {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    if !matches!(
                        clean.components().next_back(),
                        Some(std::path::Component::Normal(_))
                    ) || !clean.pop()
                    {
                        return Err("m3u_above_drive_root".into());
                    }
                }
                other => clean.push(other.as_os_str()),
            }
        }
        let p = clean;
        require(
            p.to_str().is_some_and(path_ok),
            "only_explicit_local_m3u_paths",
        )?;
        entries.push(json!({"path":p}));
    }
    Ok(json!({"schema":"mixtape.playlist-migration-request.v1","playlist":name,"entries":entries}))
}
/// The same local adapters serve initial import and saved-session rederivation.
pub fn import_text(i:&Inventory,kind:&str,raw:&str,source:&Path)->Result<Value> {
    let name=source.file_stem().and_then(|s|s.to_str()).ok_or("playlist_name")?;
    match kind {
        "playlist"=>playlist(i,&serde_json::from_str::<Value>(raw).map_err(|e|e.to_string())?),
        "xml"=>crate::playlist_import::xml(i,raw),
        "csv"=>{let p=crate::playlist_import::csv(raw,name)?;let mut r=playlist(i,&p["request"])?;r["protected_export"]=p["protected_export"].clone();Ok(r)},
        "m3u"=>playlist(i,&m3u(raw,source.parent().ok_or("playlist_parent")?,name)?),
        _=>Err("unknown_playlist_input_kind".into())
    }
}
pub fn cli(args: &[String]) -> (i32, Value) {
    let run = (|| -> Result<Value> {
        require(
            args.len() == 7 && args[6] == "--json",
            "usage: library assistant|playlist|m3u INVENTORY SHA REQUEST SHA --json",
        )?;
        let inv = huaidj_audio_prepare::ReadOnlyFile::open(Path::new(&args[2]))?;
        require(
            inv.fact()["sha256"] == args[3].to_lowercase(),
            "inventory_external_sha_mismatch",
        )?;
        let i = read_inventory(&inv.raw_limit(32 * 1024 * 1024)?)?;
        let input = huaidj_audio_prepare::ReadOnlyFile::open(Path::new(&args[4]))?;
        require(
            input.fact()["sha256"] == args[5].to_lowercase(),
            "request_external_sha_mismatch",
        )?;
        let mut r = match args[1].as_str() {
            "assistant" => assistant(&i, &input.json()?)?,
            "playlist" => playlist(&i, &input.json()?)?,
            "offers" => offers(&i, &input.json()?)?,
            "merchant-review" => crate::merchant_review::review(&i, &input.json()?)?,
            "xml" => {
                let raw = input.raw_limit(32 * 1024 * 1024)?;
                crate::playlist_import::xml(
                    &i,
                    std::str::from_utf8(&raw).map_err(|e| e.to_string())?,
                )?
            }
            "csv" => {
                let raw = input.raw_limit(8 * 1024 * 1024)?;
                let parsed = crate::playlist_import::csv(
                    std::str::from_utf8(&raw).map_err(|e| e.to_string())?,
                    Path::new(&args[4])
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .ok_or("CSV name")?,
                )?;
                let mut result = playlist(&i, &parsed["request"])?;
                result["protected_export"] = parsed["protected_export"].clone();
                result
            }
            "m3u" => {
                let raw = input.raw()?;
                let text = std::str::from_utf8(&raw).map_err(|e| e.to_string())?;
                let p = Path::new(&args[4]);
                playlist(
                    &i,
                    &m3u(
                        text,
                        p.parent().ok_or("playlist_parent")?,
                        p.file_stem()
                            .and_then(|s| s.to_str())
                            .ok_or("playlist_name")?,
                    )?,
                )?
            }
            _ => return Err("unsupported_library_workflow".into()),
        };
        r["request_sha256"] = json!(&args[5]);
        inv.check()?;
        input.check()?;
        Ok(r)
    })();
    match run {
        Ok(v) => (0, v),
        Err(e) => (
            2,
            json!({"schema":"mixtape.library-workflow-error.v1","status":"rejected","error":e,"can_write":false,"rb_write":false}),
        ),
    }
}
