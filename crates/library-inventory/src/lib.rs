//! Pilot read-only inventory interfaces. No enumeration, decoder, RB or writer.
pub mod health_evidence;
pub mod prepare_plan;
pub mod workflow;
pub mod organization_review;
pub mod local;
pub mod playlist_import;
pub mod merchant_review;
pub mod declared_health;
pub mod quality_coverage;
pub mod worklist_scope;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, path::Path};

pub const VERSION: &str = "0.1.1-library.1";
pub const MAX_OBJECTS: usize = 10000;
const MAX_BYTES: usize = 32 * 1024 * 1024;
pub type Result<T> = std::result::Result<T, String>;
pub fn hash(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}
fn require(ok: bool, msg: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(msg.into())
    }
}
fn sha_ok(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|x| x.is_ascii_hexdigit())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub observed: bool,
    pub value: Option<Value>,
}
impl Observation {
    pub fn unknown() -> Self {
        Self {
            observed: false,
            value: None,
        }
    }
    pub fn known(value: Value) -> Self {
        Self {
            observed: true,
            value: Some(value),
        }
    }
    fn valid(&self) -> bool {
        self.observed == self.value.as_ref().is_some_and(|v| !v.is_null())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Protected {
    pub title: Observation,
    pub artist: Observation,
    pub album: Observation,
    pub version: Observation,
    pub cues: Observation,
    pub grid: Observation,
    pub manual_rating: Observation,
    pub notes: Observation,
    pub genre: Observation,
}
impl Protected {
    pub fn unknown() -> Self {
        Self {
            title: Observation::unknown(),
            artist: Observation::unknown(),
            album: Observation::unknown(),
            version: Observation::unknown(),
            cues: Observation::unknown(),
            grid: Observation::unknown(),
            manual_rating: Observation::unknown(),
            notes: Observation::unknown(),
            genre: Observation::unknown(),
        }
    }
    fn valid(&self) -> bool {
        [
            &self.title,
            &self.artist,
            &self.album,
            &self.version,
            &self.cues,
            &self.grid,
            &self.manual_rating,
            &self.notes,
            &self.genre,
        ]
        .iter()
        .all(|v| v.valid())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    SyntheticSnapshot,
    HistoricalExport,
    M2ReadOnlyReceipt,
    LocalFileRead,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceBinding {
    pub source_kind: SourceKind,
    pub snapshot_sha256: String,
    pub observed_at: Option<String>,
    pub version: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedBefore {
    pub size: Option<u64>,
    pub mtime_ns: Option<u64>,
    pub full_sha256: Option<String>,
    pub file_identity: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectInput {
    pub object_ref: String,
    pub source_namespace: String,
    pub canonical_file_path: String,
    pub expected_before: ExpectedBefore,
    pub historical_track_id: Option<String>,
    pub historical_uuid: Option<String>,
    pub file_tags: Observation,
    pub library_protected: Protected,
    pub source_assertions: Value,
    pub quality_observation: Observation,
    pub scanner_report_sha256: Option<String>,
    pub uncertainty: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlacementState {
    Present,
    Missing,
    Ambiguous,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub playlist_ref: String,
    pub ordinal: u64,
    pub object_refs: Vec<String>,
    pub exact_version: Observation,
    pub state: PlacementState,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotInput {
    pub schema: String,
    pub source_kind: SourceKind,
    pub observed_at: Option<String>,
    pub version: Option<String>,
    pub objects: Vec<ObjectInput>,
    pub placements: Vec<Placement>,
    pub source_assertions: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Object {
    pub input: ObjectInput,
    pub identity_state: String,
    pub current_track_id: Option<String>,
    pub current_uuid: Option<String>,
    pub can_write: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub schema: String,
    pub module_version: String,
    pub inventory_sha256: String,
    pub sources: Vec<SourceBinding>,
    pub objects: Vec<Object>,
    pub placements: Vec<Placement>,
    pub source_assertions: Value,
    pub can_write: bool,
}
fn seal(mut i: Inventory) -> Result<Inventory> {
    i.inventory_sha256.clear();
    i.inventory_sha256 = hash(&serde_json::to_vec(&i).map_err(|e| e.to_string())?);
    Ok(i)
}
fn verify_bytes(raw: &[u8], expected: &str) -> Result<()> {
    require(raw.len() <= MAX_BYTES, "snapshot_limit")?;
    require(
        sha_ok(expected) && hash(raw) == expected.to_ascii_lowercase(),
        "snapshot_hash_drift",
    )
}
fn path_ok(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && matches!(b[2], b'/' | b'\\')
        && !s.contains('\0')
        && !s.contains("://")
        && !s[2..].contains(':')
        && s[3..]
            .split(['\\', '/'])
            .all(|p| !p.is_empty() && p != "." && p != "..")
}
fn validate_input(q: &SnapshotInput) -> Result<()> {
    require(q.schema == "mixtape.inventory-input.v1", "snapshot_schema")?;
    require(
        !q.objects.is_empty() && q.objects.len() <= MAX_OBJECTS,
        "pilot_object_limit",
    )?;
    require(q.placements.len() <= 100000, "playlist_limit")?;
    let mut ids = BTreeSet::new();
    for o in &q.objects {
        require(
            !o.object_ref.is_empty()
                && o.object_ref.len() <= 256
                && ids.insert(o.object_ref.clone()),
            "object_ref_conflict",
        )?;
        require(
            !o.source_namespace.is_empty() && path_ok(&o.canonical_file_path),
            "explicit_local_path_namespace",
        )?;
        require(
            o.library_protected.valid() && o.file_tags.valid() && o.quality_observation.valid(),
            "observation_unknown_contract",
        )?;
        require(
            o.expected_before
                .full_sha256
                .as_ref()
                .is_none_or(|s| sha_ok(s)),
            "file_hash",
        )?;
        require(
            o.scanner_report_sha256.as_ref().is_none_or(|s| sha_ok(s)),
            "scanner_hash",
        )?;
        require(
            !o.quality_observation.observed || o.scanner_report_sha256.is_some(),
            "quality_requires_report_binding",
        )?;
    }
    for p in &q.placements {
        require(
            !p.playlist_ref.is_empty() && p.exact_version.valid(),
            "placement_contract",
        )?;
        require(
            p.object_refs.iter().all(|r| ids.contains(r)),
            "placement_unknown_object",
        )?;
        require(p.object_refs.iter().collect::<BTreeSet<_>>().len() == p.object_refs.len(),
            "placement_duplicate_candidate")?;
        require(
            match p.state {
                PlacementState::Present => p.object_refs.len() == 1,
                PlacementState::Missing => p.object_refs.is_empty(),
                PlacementState::Ambiguous => p.object_refs.len() > 1,
            },
            "placement_state",
        )?;
    }
    Ok(())
}
pub fn parse_snapshot(raw: &[u8], expected: &str, kind: SourceKind) -> Result<Inventory> {
    verify_bytes(raw, expected)?;
    let q: SnapshotInput = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    require(
        q.source_kind == kind && kind != SourceKind::M2ReadOnlyReceipt,
        "source_kind_mismatch",
    )?;
    validate_input(&q)?;
    let binding = SourceBinding {
        source_kind: kind,
        snapshot_sha256: hash(raw),
        observed_at: q.observed_at,
        version: q.version,
    };
    let objects = q
        .objects
        .into_iter()
        .map(|input| Object {
            identity_state: if input.expected_before.full_sha256.is_some() {
                "observed_file"
            } else {
                "defer"
            }
            .into(),
            input,
            current_track_id: None,
            current_uuid: None,
            can_write: false,
        })
        .collect();
    seal(Inventory {
        schema: "mixtape.library-inventory.v1".into(),
        module_version: VERSION.into(),
        inventory_sha256: String::new(),
        sources: vec![binding],
        objects,
        placements: q.placements,
        source_assertions: q.source_assertions,
        can_write: false,
    })
}
pub fn validate_inventory(i: &Inventory) -> Result<()> {
    require(
        i.schema == "mixtape.library-inventory.v1" && matches!(i.module_version.as_str(),"0.1.0-m3.2"|"0.1.0-workflows.1"|VERSION),
        "inventory_schema",
    )?;
    require(
        !i.can_write
            && i.objects.iter().all(|o| {
                !o.can_write
                    && o.current_track_id.is_none()
                    && o.current_uuid.is_none()
                    && matches!(
                        o.identity_state.as_str(),
                        "observed_file" | "metadata_candidate" | "defer"
                    )
            }),
        "permission_or_identity_promotion",
    )?;
    require(
        !i.sources.is_empty() && i.sources.iter().all(|s| sha_ok(&s.snapshot_sha256)),
        "source_binding",
    )?;
    validate_input(&SnapshotInput {
        schema: "mixtape.inventory-input.v1".into(),
        source_kind: SourceKind::SyntheticSnapshot,
        observed_at: None,
        version: None,
        objects: i.objects.iter().map(|o| o.input.clone()).collect(),
        placements: i.placements.clone(),
        source_assertions: i.source_assertions.clone(),
    })?;
    require(
        seal(i.clone())?.inventory_sha256 == i.inventory_sha256,
        "inventory_hash_drift",
    )
}
pub fn read_inventory(raw: &[u8]) -> Result<Inventory> {
    require(raw.len() <= MAX_BYTES, "inventory_limit")?;
    let i = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    validate_inventory(&i)?;
    Ok(i)
}

/// A new read-only inventory of stored playlist membership, with its own
/// digest. Caller verifies the playlist exists in the pinned catalog first.
/// Original objects, source bindings, order and duplicate positions survive.
pub fn playlist_subset(i: &Inventory, playlist: &str) -> Result<Inventory> {
    validate_inventory(i)?;
    let mut selected=i.clone();
    selected.placements.retain(|p|p.playlist_ref==playlist);
    let refs=selected.placements.iter().flat_map(|p|p.object_refs.iter()).collect::<std::collections::BTreeSet<_>>();
    selected.objects.retain(|o|refs.contains(&o.input.object_ref));
    let selected=seal(selected)?;
    validate_inventory(&selected)?;
    Ok(selected)
}

/// Import the hash-bound M2 observation and its distinct historical export.
/// Metadata/old track IDs are evidence only; no current RB identity is inferred.
pub fn from_m2(
    raw: &[u8],
    expected: &str,
    snapshot: &[u8],
    snapshot_sha: &str,
) -> Result<Inventory> {
    verify_bytes(raw, expected)?;
    verify_bytes(snapshot, snapshot_sha)?;
    let r: Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    let s: Value = serde_json::from_slice(snapshot).map_err(|e| e.to_string())?;
    require(
        r["schema"] == "mixtape.cover-readonly-receipt.v1"
            && s["schema"] == "mixtape.library-snapshot.v1",
        "m2_schema",
    )?;
    require(
        s["tracks"].as_array().is_some_and(|v| v.len() == 1),
        "m2_single_historical_object",
    )?;
    let t = &s["tracks"][0];
    let f = &r["target_facts"];
    let b = &r["before"]["wav"];
    require(
        t["track_id"] == "186518501",
        "m2_historical_object_identity",
    )?;
    require(r["before"] == r["after"], "m2_original_drift")?;
    require(
        t["file_sha256"].as_str().is_some_and(sha_ok)
            && t["file_sha256"] == f["full_sha256"]
            && f["full_sha256"] == b["sha256"],
        "m2_file_anchor_conflict",
    )?;
    let path = b["path"].as_str().ok_or("m2_path")?.to_owned();
    require(
        t["path"]
            .as_str()
            .is_some_and(|p| p.replace('\\', "/") == path.replace('\\', "/")),
        "m2_path_conflict",
    )?;
    let observed = |v: &Value| {
        if v.is_null() {
            Observation::unknown()
        } else {
            Observation::known(v.clone())
        }
    };
    let mut p = Protected::unknown();
    p.title = observed(&t["metadata"]["title"]);
    p.album = observed(&t["metadata"]["album"]);
    p.version = observed(&t["metadata"]["version"]);
    // Empty historical arrays/fingerprints are not current library observations.
    if t["metadata"]["artists"]
        .as_array()
        .is_some_and(|a| !a.is_empty())
    {
        p.artist = observed(&t["metadata"]["artists"]);
    }
    p.manual_rating = observed(&t["rating"]);
    p.notes = observed(&t["notes"]);
    p.genre = observed(&t["genre"]);
    p.cues = observed(&t["cues"]);
    p.grid = observed(&t["grid"]);
    let input = ObjectInput {
        object_ref: "m2:historical:186518501".into(),
        source_namespace: "historical_export".into(),
        canonical_file_path: path,
        expected_before: ExpectedBefore {
            size: b["bytes"].as_u64(),
            mtime_ns: b["mtime_ns"].as_u64(),
            full_sha256: b["sha256"].as_str().map(str::to_owned),
            file_identity: f["file_identity"].as_str().map(str::to_owned),
        },
        historical_track_id: t["track_id"].as_str().map(str::to_owned),
        historical_uuid: t["uuid"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        file_tags: observed(&f["metadata"]),
        library_protected: p,
        source_assertions: json!({"historical_track":t,"source_metadata":r["source_metadata"],"candidate":r["candidate"],"current_db_verified_claim":f["current_db_verified"],"audio_decoded_claim":f["audio_decoded"]}),
        quality_observation: Observation::unknown(),
        scanner_report_sha256: None,
        uncertainty: vec![
            "historical_ID_is_not_current_RB_identity".into(),
            "NCM_music_ID_is_observation_only".into(),
            "current_library_protected_fields_unknown".into(),
            "version_and_full_conversion_lineage_unknown".into(),
        ],
    };
    let q = SnapshotInput {
        schema: "mixtape.inventory-input.v1".into(),
        source_kind: SourceKind::HistoricalExport,
        observed_at: None,
        version: Some("M2.1".into()),
        objects: vec![input.clone()],
        placements: vec![],
        source_assertions: json!({"m2_input_claims_not_authority":true}),
    };
    validate_input(&q)?;
    let i = seal(Inventory {
        schema: "mixtape.library-inventory.v1".into(),
        module_version: VERSION.into(),
        inventory_sha256: String::new(),
        sources: vec![
            SourceBinding {
                source_kind: SourceKind::M2ReadOnlyReceipt,
                snapshot_sha256: hash(raw),
                observed_at: None,
                version: Some("M2.1".into()),
            },
            SourceBinding {
                source_kind: SourceKind::HistoricalExport,
                snapshot_sha256: hash(snapshot),
                observed_at: None,
                version: s["schema"].as_str().map(str::to_owned),
            },
        ],
        objects: vec![Object {
            input,
            identity_state: "metadata_candidate".into(),
            current_track_id: None,
            current_uuid: None,
            can_write: false,
        }],
        placements: vec![],
        source_assertions: q.source_assertions,
        can_write: false,
    })?;
    validate_inventory(&i)?;
    Ok(i)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrepareMode {
    ConvertAndScan,
    CoverOnly,
}
fn refs(i: &Inventory) -> Vec<String> {
    i.objects
        .iter()
        .map(|o| o.input.object_ref.clone())
        .collect()
}
/// A view is a proposal interface, never a runnable conversion job or permission.
pub fn prepare_view(i: &Inventory, mode: PrepareMode) -> Result<Value> {
    validate_inventory(i)?;
    Ok(
        json!({"schema":"mixtape.inventory-prepare-view.v1","inventory_sha256":i.inventory_sha256,"object_refs":refs(i),"mode":mode,"can_write":false,"conversion_jobs":[],"conversion_intent":if mode==PrepareMode::ConvertAndScan{"request_not_created"}else{"not_applicable"},"cover_state":"review_required","current_db_verified":false}),
    )
}
pub fn organize_view(i: &Inventory) -> Result<Value> {
    validate_inventory(i)?;
    Ok(
        json!({"schema":"mixtape.inventory-organize-view.v1","inventory_sha256":i.inventory_sha256,"can_write":false,"objects":i.objects.iter().map(|o|json!({"object_ref":o.input.object_ref,"manual_protected":o.input.library_protected,"suggestions":{"namespace":"inventory_suggestions","preference_rating":null,"classification":null,"notes":null,"state":"defer","reason":"preference_evidence_not_supplied"},"quality_observation":o.input.quality_observation})).collect::<Vec<_>>(),"placements":i.placements,"migration_state":"proposal_only","set_safe_copy":"existing_module_unchanged","fission":"optional_not_run"}),
    )
}
// Deliberately no fuzzy aliases, punctuation stripping or remix-name inference.
fn identity_key(value: &Value) -> Option<String> {
    if let Some(s) = value.as_str() {
        let s = s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        return (!s.is_empty()).then_some(s);
    }
    if let Some(a) = value.as_array() {
        return if a.len() == 1 { identity_key(&a[0]) } else { None };
    }
    value.as_u64().filter(|n| *n > 0).map(|n| n.to_string())
}
fn identity_resolution(i: &Inventory, o: &Object, field: &str) -> Value {
    let mut sources = Vec::new();
    let mut add = |source: String, value: &Value| {
        if !value.is_null() {
            let typed = if field == "duration_seconds" { value.is_u64() }
                else { value.is_string() || (field == "artist" && value.as_array().is_some_and(|a| a.len()==1 && a[0].is_string())) };
            sources.push(json!({"source":source,"value":value,"normalized":if typed {identity_key(value)} else {None}}));
        }
    };
    let protected = match field {
        "title" => Some(&o.input.library_protected.title),
        "artist" => Some(&o.input.library_protected.artist),
        "version" => Some(&o.input.library_protected.version),
        _ => None,
    };
    if let Some(p) = protected { if p.observed { if let Some(v) = &p.value { add(format!("library_protected.{field}"), v); } } }
    if o.input.file_tags.observed {
        if let Some(tags) = &o.input.file_tags.value {
            if let Some(v) = tags.get(field) { add(format!("file_tags.{field}"), v); }
            if field == "artist" { if let Some(v) = tags.get("artists") { add("file_tags.artists".into(), v); } }
        }
    }
    if field == "version" {
        for (index, p) in i.placements.iter().enumerate() {
            if p.object_refs.contains(&o.input.object_ref) && p.exact_version.observed {
                if let Some(v) = &p.exact_version.value { add(format!("placements[{index}].exact_version:{}:{}", p.playlist_ref, p.ordinal), v); }
            }
        }
    }
    let keys: BTreeSet<_> = sources.iter().filter_map(|s| s["normalized"].as_str()).collect();
    let unsupported = sources.iter().any(|s| s["normalized"].is_null());
    let (state, reason) = if keys.len() > 1 { ("conflict", "known_sources_disagree") }
        else if unsupported { ("unknown", "unsupported_or_empty_identity_value") }
        else if keys.is_empty() { ("unknown", "identity_not_observed") }
        else { ("supported", "all_observed_sources_agree") };
    json!({"state":state,"reason":reason,"value":if state=="supported" {sources[0]["value"].clone()} else {Value::Null},
        "normalized":if state=="supported" {sources[0]["normalized"].clone()} else {Value::Null},"sources":sources,
        "inventory_sha256":i.inventory_sha256,"source_bindings":i.sources,"object_ref":o.input.object_ref})
}
fn version_resolutions(i:&Inventory)->std::collections::BTreeMap<String,Value>{
    let mut placements:std::collections::BTreeMap<String,Vec<Placement>>=std::collections::BTreeMap::new();
    for p in &i.placements{for id in &p.object_refs{placements.entry(id.clone()).or_default().push(p.clone());}}
    i.objects.iter().map(|o|{let view=Inventory{schema:i.schema.clone(),module_version:i.module_version.clone(),inventory_sha256:i.inventory_sha256.clone(),sources:i.sources.clone(),objects:vec![],placements:placements.remove(&o.input.object_ref).unwrap_or_default(),source_assertions:Value::Null,can_write:false};(o.input.object_ref.clone(),identity_resolution(&view,o,"version"))}).collect()
}
pub fn health_view(
    i: &Inventory,
    budget: Option<huaidj_purchase_budget::Request>,
) -> Result<Value> {
    validate_inventory(i)?;
    let versions=version_resolutions(i);
    let mut bindings = Vec::new();
    let mut deferred = false;
    let mut deferred_requirements = Vec::new();
    if let Some(q) = &budget {
        let rs = refs(i);
        require(
            q.requirements.iter().all(|r| rs.contains(&r.id)),
            "budget_requirement_object_binding",
        )?;
        for r in &q.requirements {
            deferred_requirements.push(json!({"id":r.id,"status":"defer","reason":"inventory_recording_identity_not_fully_bound"}));
            let o = i.objects.iter().find(|o| o.input.object_ref == r.id).unwrap();
            let fields = [("title",json!(r.title)),("artist",json!(r.artist)),("version",json!(r.version)),
                ("remixer",json!(r.remixer)),("isrc",json!(r.isrc)),("duration_seconds",json!(r.duration_seconds))];
            for (field, requested) in fields {
                let resolution = if field=="version"{versions[&o.input.object_ref].clone()}else{identity_resolution(i,o,field)};
                require(resolution["state"] != "conflict", &format!("budget_recording_conflict:{field}"))?;
                let requested_key = identity_key(&requested);
                if resolution["state"] == "supported" {
                    if let Some(key) = &requested_key {
                        require(resolution["normalized"].as_str() == Some(key), &format!("budget_recording_conflict:{field}"))?;
                    } else { deferred = true; }
                } else if matches!(field,"title"|"artist"|"version") || !requested.is_null() || !resolution["sources"].as_array().unwrap().is_empty() {
                    deferred = true;
                }
                bindings.push(json!({"requirement_id":r.id,"field":field,"requested":requested,"resolution":resolution}));
            }
        }
    }
    // Validate the unchanged C2 request even when identity is unresolved, then
    // withhold all allocation/completed claims until inventory identity binds.
    let budget = budget.map(huaidj_purchase_budget::evaluate).transpose()?.map(|report| {
        if deferred { json!({"status":"review_required","reason":"inventory_recording_identity_unknown",
            "totals":{"complete_total_cny_cents":null},"requirements":deferred_requirements,"identity_bindings":bindings}) }
        else { report }
    });
    Ok(
        json!({"schema":"mixtape.inventory-health-view.v1","inventory_sha256":i.inventory_sha256,"can_write":false,"payment":false,"download":false,"network":"not_run","objects":i.objects.iter().map(|o|{let v=&versions[&o.input.object_ref];json!({"object_ref":o.input.object_ref,"quality_observation":o.input.quality_observation,"scanner_report_sha256":o.input.scanner_report_sha256,"uncertainty":o.input.uncertainty,"purchase_requirement":{"correct_version":v["value"],"version_resolution":v,"territory":null,"format":null,"quote_time":null,"original_amount":null,"currency":null,"state":"defer"}})}).collect::<Vec<_>>(),"budget_identity_bindings":bindings,"budget":budget.unwrap_or(json!({"status":"not_supplied","complete_total_cny_cents":null,"price_state":"unknown"})),"budget_contract":"existing_C2_purchase_budget_0.5.2-purchase.2","F_budget_port":"not_proven"}),
    )
}

/// Controlled CAS: reads exactly one caller-selected media path; no directory walking.
pub fn verify_file_cas(o: &Object) -> Result<()> {
    use std::{io::Read, time::UNIX_EPOCH};
    require(path_ok(&o.input.canonical_file_path), "explicit_local_path")?;
    let path = Path::new(&o.input.canonical_file_path);
    for p in path.ancestors() {
        let m = std::fs::symlink_metadata(p).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            require(m.file_attributes() & 0x400 == 0, "file_cas_reparse_point")?;
        }
        require(!m.file_type().is_symlink(), "file_cas_link")?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let mut f = options.open(path).map_err(|e| e.to_string())?;
    let before = f.metadata().map_err(|e| e.to_string())?;
    let e = &o.input.expected_before;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct Info {
            fields: [u32; 13],
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetFileInformationByHandle(handle: *mut std::ffi::c_void, info: *mut Info) -> i32;
        }
        let mut info = Info { fields: [0; 13] };
        require(
            unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } != 0,
            "file_cas_identity_read",
        )?;
        let identity = format!(
            "{:08x}:{:08x}{:08x}",
            info.fields[7], info.fields[11], info.fields[12]
        );
        require(
            e.file_identity.as_ref() == Some(&identity),
            "file_cas_identity",
        )?;
    }
    #[cfg(not(windows))]
    return Err("file_cas_windows_only".into());
    require(
        e.size == Some(before.len()) && e.full_sha256.is_some(),
        "file_cas_anchor_required",
    )?;
    let mtime = |m: &std::fs::Metadata| {
        m.modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_nanos()).ok())
    };
    require(
        e.mtime_ns.is_some() && e.mtime_ns == mtime(&before),
        "file_cas_mtime",
    )?;
    let mut h = Sha256::new();
    let mut b = [0u8; 65536];
    loop {
        let n = f.read(&mut b).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&b[..n]);
    }
    let after = f.metadata().map_err(|e| e.to_string())?;
    require(
        before.len() == after.len()
            && mtime(&before) == mtime(&after)
            && e.full_sha256.as_ref() == Some(&format!("{:x}", h.finalize())),
        "file_cas_drift",
    )
}

pub mod cli;
pub use cli::{capabilities, cli};
