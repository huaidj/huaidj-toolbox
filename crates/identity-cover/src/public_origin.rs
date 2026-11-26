//! Local artifact integrity, not provider-signed identity or same-user code isolation.
//! The private cache signer requires a real WinHTTP call capability. No signing CLI.
use super::{
    acquisition::{self, bounded_read, hash, write_new, Request},
    transport::{fault, Fault, Reply},
};
use crate::source_index::{local_absolute, no_links, read_lease};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seal {
    schema: String,
    domain: String,
    scope: String,
    payload_sha256: String,
    mac: String,
}

/// Only actual WinHTTP code can issue this capability; it cannot deserialize.
pub struct LiveOrigin {
    binding: String,
    route: super::transport::Route,
    issued: std::time::Instant,
    observed: u64,
}
impl LiveOrigin {
    pub(super) fn from_winhttp(url: &str, r: &Reply, route: &super::transport::Route) -> Self {
        Self {
            binding: reply_binding(url, r),
            route: route.clone(),
            issued: std::time::Instant::now(),
            observed: acquisition::now(),
        }
    }
    pub(crate) fn matches(&self, url: &str, r: &Reply, route: &super::transport::Route) -> bool {
        self.binding == reply_binding(url, r)
            && &self.route == route
            && self.issued.elapsed() < std::time::Duration::from_secs(30)
    }
    pub(crate) fn observed_at(&self) -> u64 {
        self.observed
    }
}
fn reply_binding(url: &str, r: &Reply) -> String {
    hash(&serde_json::to_vec(&json!({"url":url,"reply":r,"body_sha256":hash(&r.body)})).unwrap())
}
fn scope(root: &Path) -> Result<String, Fault> {
    local_absolute(root).map_err(|_| fault("refusal", "origin_scope"))?;
    std::fs::canonicalize(root)
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|_| fault("originUnproven", "origin_scope_missing"))
}
struct Key([u8; 32]);
impl Drop for Key {
    fn drop(&mut self) {
        for b in &mut self.0 {
            unsafe { std::ptr::write_volatile(b, 0) }
        }
    }
}
fn key(root: &Path, create: bool) -> Result<Key, Fault> {
    let scope = scope(root)?;
    let p = root.join(".public-cover-origin.v2.bin");
    no_links(&p).map_err(|_| fault("refusal", "origin_anchor_link"))?;
    if !p.exists() {
        if !create {
            return Err(fault("originUnproven", "origin_anchor_missing"));
        }
        let k = Key(crypto::random()?);
        let protected = crypto::protect(&k.0, scope.as_bytes(), true)?;
        write_new(&p, &protected)?; // No overwrite, migration, replacement or exported key.
    }
    let mut lease = read_lease(&p).map_err(|_| fault("originUnproven", "origin_anchor_read"))?;
    let len = lease
        .metadata()
        .map_err(|_| fault("originUnproven", "origin_anchor_metadata"))?
        .len();
    if !(1..=16384).contains(&len) {
        return Err(fault("cacheTamper", "origin_anchor_size"));
    }
    let mut encrypted = Vec::new();
    lease
        .read_to_end(&mut encrypted)
        .map_err(|_| fault("originUnproven", "origin_anchor_read"))?;
    let mut plain = crypto::protect(&encrypted, scope.as_bytes(), false)?;
    if plain.len() != 32 {
        for b in &mut plain {
            unsafe { std::ptr::write_volatile(b, 0) }
        }
        return Err(fault("cacheTamper", "origin_anchor_value"));
    }
    let mut k = Key([0; 32]);
    k.0.copy_from_slice(&plain);
    for b in &mut plain {
        unsafe { std::ptr::write_volatile(b, 0) }
    }
    Ok(k)
}
fn payload(domain: &str, scope: &str, value: &Value) -> Result<Vec<u8>, Fault> {
    serde_json::to_vec(
        &json!({"schema":"mixtape.local-origin.v2","domain":domain,"scope":scope,"value":value}),
    )
    .map_err(|_| fault("providerError", "origin_serialize"))
}
pub(crate) fn seal(root: &Path, domain: &str, value: &Value) -> Result<Seal, Fault> {
    let scope = scope(root)?;
    let p = payload(domain, &scope, value)?;
    let k = key(root, true)?;
    Ok(Seal {
        schema: "mixtape.local-origin-seal.v2".into(),
        domain: domain.into(),
        scope,
        payload_sha256: hash(&p),
        mac: hex(&crypto::hmac(&k.0, &p)?),
    })
}
pub(crate) fn verify(root: &Path, domain: &str, value: &Value, seal: &Seal) -> Result<(), Fault> {
    let scope = scope(root)?;
    let p = payload(domain, &scope, value)?;
    if seal.schema != "mixtape.local-origin-seal.v2"
        || seal.domain != domain
        || seal.scope != scope
        || seal.payload_sha256 != hash(&p)
    {
        return Err(fault("cacheTamper", "origin_binding"));
    }
    let k = key(root, false)?;
    let expected = hex(&crypto::hmac(&k.0, &p)?);
    let same = expected.len() == seal.mac.len()
        && expected
            .bytes()
            .zip(seal.mac.bytes())
            .fold(0u8, |a, (b, c)| a | (b ^ c))
            == 0;
    if !same {
        return Err(fault("cacheTamper", "origin_mac"));
    }
    Ok(())
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
pub(crate) fn stamp(root: &Path, session: &Path, domain: &str, v: &mut Value) -> Result<(), Fault> {
    v.as_object_mut()
        .ok_or_else(|| fault("providerError", "origin_object"))?
        .remove("local_integrity");
    let value = json!({"session":session,"document":v});
    let proof = seal(root, domain, &value)?;
    v["local_integrity"] = json!(proof);
    Ok(())
}
pub(crate) fn check(root: &Path, session: &Path, domain: &str, v: &Value) -> Result<(), Fault> {
    let mut copy = v.clone();
    let signature = copy
        .as_object_mut()
        .and_then(|v| v.remove("local_integrity"))
        .ok_or_else(|| fault("originUnproven", "saved_integrity_missing"))?;
    let signature: Seal = serde_json::from_value(signature)
        .map_err(|_| fault("cacheTamper", "saved_integrity_schema"))?;
    verify(
        root,
        domain,
        &json!({"session":session,"document":copy}),
        &signature,
    )
}

fn err(stage: &str) -> Fault {
    fault("cacheTamper", stage)
}
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str, Fault> {
    v[key].as_str().ok_or_else(|| err("saved_text_field"))
}
fn read_json(p: &Path, limit: usize) -> Result<Value, Fault> {
    serde_json::from_slice(&bounded_read(p, limit)?).map_err(|_| err("saved_json"))
}
fn owned(root: &Path, p: &Path) -> Result<(), Fault> {
    local_absolute(p).map_err(|_| err("saved_path"))?;
    if !p.starts_with(root) || p == root {
        return Err(err("saved_scope"));
    }
    Ok(())
}
pub fn load_saved(root: &Path, dir: &Path) -> Result<(Request, Value), Fault> {
    owned(root, dir)?;
    let request_bytes = bounded_read(&dir.join("source-request.json"), 4 * 1024 * 1024)?;
    let result_bytes = bounded_read(&dir.join("source-result.json"), 16 * 1024 * 1024)?;
    let receipt = read_json(&dir.join("source-receipt.json"), 32768)?;
    if receipt["schema"] != "mixtape.public-cover-receipt.v1"
        || receipt["owned_workdir"] != json!(root)
        || receipt["session"] != json!(dir)
        || receipt["request_sha256"] != hash(&request_bytes)
        || receipt["result_sha256"] != hash(&result_bytes)
    {
        return Err(err("saved_receipt_binding"));
    }
    let request: Request =
        serde_json::from_slice(&request_bytes).map_err(|_| err("saved_request_schema"))?;
    let result: Value =
        serde_json::from_slice(&result_bytes).map_err(|_| err("saved_result_schema"))?;
    acquisition::validate_saved(root, dir, &request, &result)?;
    if hash(&bounded_read(&request.target.inventory, 64 * 1024 * 1024)?)
        != request.target.inventory_sha256
    {
        return Err(err("saved_inventory_changed"));
    }
    Ok((request, result))
}
/// Discover only the read scope; the receipt's root is untrusted until load_saved
/// checks its origin, paths, request/result hashes, inventory and cache chain.
pub fn load_saved_read_only(dir: &Path) -> Result<(PathBuf, Request, Value), Fault> {
    let receipt = read_json(&dir.join("source-receipt.json"), 32768)?;
    let root = PathBuf::from(text(&receipt, "owned_workdir")?);
    let (request, result) = load_saved(&root, dir)?;
    Ok((root, request, result))
}

// History decisions share the existing scope-bound signer. This envelope only
// binds a worklist/review; all artwork/source/writer checks remain mandatory.
fn history_shape(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    owned(root, dir)?;
    if ![
        "mixtape.history-cover-ledger.v1",
        "mixtape.history-cover-review.v1",
        "mixtape.history-cover-source-log.v1",
    ]
    .iter()
    .any(|s| v["schema"] == *s)
        || v["owned_workdir"] != json!(root)
        || v["session"] != json!(dir)
    {
        return Err(err("history_scope_or_schema"));
    }
    if let Some(decisions) = v.get("decisions") {
        for d in decisions
            .as_array()
            .ok_or_else(|| err("history_decisions"))?
        {
            serde_json::from_value::<crate::history::Decision>(d["decision"].clone())
                .map_err(|_| err("history_decision"))?;
            crate::review::ArtworkReview::from_saved(&d["value"])
                .map_err(|_| err("history_review_statement"))?;
            if d["eligible"] != false || d["verified_identifier"] != false {
                return Err(err("history_presentation_not_authority"));
            }
        }
    }
    Ok(())
}
pub fn seal_history_document(root: &Path, dir: &Path, v: &mut Value) -> Result<(), Fault> {
    history_shape(root, dir, v)?;
    stamp(root, dir, "history_cover_document", v)
}
pub fn verify_history_document(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    check(root, dir, "history_cover_document", v)?;
    history_shape(root, dir, v)
}

// A copied database artwork association is read-only evidence. Its seal cannot
// be replayed as a history review, provider acquisition, or database writer.
fn database_artwork_copy_shape(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    owned(root, dir)?;
    if v["schema"] != "mixtape.database-artwork-copy.v1"
        || v["owned_workdir"] != json!(root) || v["session"] != json!(dir)
        || v["automatic_apply"] != false || v["source_write"] != false || v["rb_write"] != false
        || v["verified_identifier"] != false
        || !v["target"]["object_ref"].is_string() || !v["target"]["track_id"].is_string()
        || !v["target"]["uuid"].is_string() || !v["image"]["sha256"].is_string()
    {
        return Err(err("database_artwork_copy_scope_or_schema"));
    }
    Ok(())
}
pub fn seal_database_artwork_copy(root: &Path, dir: &Path, v: &mut Value) -> Result<(), Fault> {
    database_artwork_copy_shape(root, dir, v)?;
    stamp(root, dir, "database_artwork_copy", v)
}
pub fn verify_database_artwork_copy(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    check(root, dir, "database_artwork_copy", v)?;
    database_artwork_copy_shape(root, dir, v)
}

// Queue progress has a separate domain: it cannot become a history review or
// authenticated provider result, and it grants no artwork or database writes.
fn online_queue_shape(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    owned(root, dir)?;
    if !["mixtape.online-cover-queue.v1", "mixtape.online-cover-run.v1", "mixtape.online-cover-event.v1", "mixtape.online-cover-binding.v1", "mixtape.online-cover-request.v1", "mixtape.cover-audio-duration-cache.v1"]
        .iter().any(|s| v["schema"] == *s)
        || v["owned_workdir"] != json!(root) || v["session"] != json!(dir)
        || v["automatic_apply"] != false || v["source_write"] != false || v["rb_write"] != false
    {
        return Err(err("online_queue_scope_or_schema"));
    }
    if v["schema"] == "mixtape.online-cover-request.v1" {
        let observation=&v["duration_observation"];
        if !v["object_ref"].is_string() || !(v["track_id"].is_string()||v["track_id"].is_null()) || !(v["uuid"].is_string()||v["uuid"].is_null())
            || !v["metadata"].is_object() || observation["schema"] != "mixtape.cover-audio-duration.v1"
            || !matches!(observation["state"].as_str(),Some("available"|"unavailable"|"not_needed"))
            || (observation["state"] == "available" && (observation["duration_ms"].as_u64().is_none_or(|d|d==0||d>86_400_000)
                || observation["duration_ms"] != v["metadata"]["duration_ms"]
                || !observation["source"]["sha256"].is_string() || !observation["source"]["path"].is_string()))
        { return Err(err("online_cover_duration_request_shape")); }
    }
    if v["schema"] == "mixtape.cover-audio-duration-cache.v1" &&
        (v["row_sha256"].as_str().is_none_or(|h|h.len()!=64||!h.bytes().all(|c|c.is_ascii_hexdigit()))
            || v["observation"]["schema"] != "mixtape.cover-audio-duration.v1" || v["observation"]["state"] != "available"
            || v["observation"]["source_write"] != false || v["observation"]["rb_write"] != false)
    { return Err(err("online_cover_duration_cache_shape")); }
    Ok(())
}
pub fn seal_online_queue(root: &Path, dir: &Path, v: &mut Value) -> Result<(), Fault> {
    online_queue_shape(root, dir, v)?;
    stamp(root, dir, "online_cover_queue_document", v)
}
pub fn verify_online_queue(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    check(root, dir, "online_cover_queue_document", v)?;
    online_queue_shape(root, dir, v)
}

// UI task recovery uses its own domain; a saved task cannot become a cover
// review, provider identity, or an automatic apply instruction.
fn recent_task_shape(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    owned(root, dir)?;
    if v["schema"] != "mixtape.dj-recent-task.v1"
        || v["owned_workdir"] != json!(root) || v["session"] != json!(dir)
        || v["automatic_apply"] != false || v["source_write"] != false || v["rb_write"] != false
    { return Err(err("recent_task_scope_or_schema")); }
    Ok(())
}
pub fn seal_recent_task(root: &Path, dir: &Path, v: &mut Value) -> Result<(), Fault> {
    recent_task_shape(root, dir, v)?;
    stamp(root, dir, "dj_recent_task_document", v)
}
pub fn verify_recent_task(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    check(root, dir, "dj_recent_task_document", v)?;
    recent_task_shape(root, dir, v)
}

// Reuse the local scope-bound integrity key; this grants no original DB authority.
fn rehearsal_shape(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    owned(root, dir)?;
    if ![
        "mixtape.owned-cover-rehearsal-prepared.v1",
        "mixtape.owned-cover-rehearsal-result.v1",
    ]
    .iter()
    .any(|s| v["schema"] == *s)
        || v["root"] != json!(root)
        || v["operation"] != json!(dir)
        || v["original_library_write"] != false
    {
        return Err(err("owned_rehearsal_scope_or_schema"));
    }
    Ok(())
}
pub fn seal_owned_rehearsal(root: &Path, dir: &Path, v: &mut Value) -> Result<(), Fault> {
    rehearsal_shape(root, dir, v)?;
    stamp(root, dir, "owned_cover_rehearsal", v)
}
pub fn verify_owned_rehearsal(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    check(root, dir, "owned_cover_rehearsal", v)?;
    rehearsal_shape(root, dir, v)
}

// Separate integrity domain; signing a preview never grants target authority.
pub fn seal_library_transaction(root: &Path, dir: &Path, v: &mut Value) -> Result<(), Fault> {
    if v["original_library_write"] == false { return seal_owned_rehearsal(root,dir,v); }
    configured_transaction_shape(root,dir,v)?;
    stamp(root,dir,"configured_library_transaction",v)
}
fn configured_transaction_shape(root:&Path, dir:&Path,v:&Value)->Result<(),Fault> {
    owned(root,dir)?;
    if !matches!(v["schema"].as_str(),Some("mixtape.configured-transaction-prepared.v1"|"mixtape.configured-transaction-result.v1")) || v["root"]!=json!(root) || v["operation"]!=json!(dir) || v["original_library_write"]!=true { return Err(err("configured_transaction_scope_or_schema")); }
    Ok(())
}
pub fn verify_library_transaction(root:&Path,dir:&Path,v:&Value,original:bool)->Result<(),Fault> {
    if !original {return verify_owned_rehearsal(root,dir,v);}
    check(root,dir,"configured_library_transaction",v)?;
    configured_transaction_shape(root,dir,v)
}
fn configured_preview_shape(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    owned(root, dir)?;
    if v["schema"] != "mixtape.configured-cover-preview.v1"
        || v["root"] != json!(root) || v["operation"] != json!(dir)
        || v["original_library_write"] != false || v["formal_write_enabled"] != false {
        return Err(err("configured_preview_scope_or_schema"));
    }
    Ok(())
}
pub fn seal_configured_preview(root: &Path, dir: &Path, v: &mut Value) -> Result<(), Fault> {
    configured_preview_shape(root, dir, v)?;
    stamp(root, dir, "configured_cover_preview", v)
}
pub fn verify_configured_preview(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    check(root, dir, "configured_cover_preview", v)?;
    configured_preview_shape(root, dir, v)
}

fn history_queue_context(root: &Path, plan: &Value) -> Result<(), Fault> {
    let Some(context) = plan.get("history_context") else {
        return Ok(());
    };
    let lp = Path::new(text(context, "ledger")?);
    let rp = Path::new(text(context, "review")?);
    owned(root, lp)?;
    owned(root, rp)?;
    let ledger_bytes = bounded_read(lp, 64 * 1024 * 1024)?;
    let review_bytes = bounded_read(rp, 64 * 1024 * 1024)?;
    if hash(&ledger_bytes) != context["ledger_sha256"]
        || hash(&review_bytes) != context["review_sha256"]
    {
        return Err(err("history_queue_original_document_changed"));
    }
    let ledger: Value =
        serde_json::from_slice(&ledger_bytes).map_err(|_| err("history_ledger_json"))?;
    let review: Value =
        serde_json::from_slice(&review_bytes).map_err(|_| err("history_review_json"))?;
    verify_history_document(
        root,
        lp.parent().ok_or_else(|| err("history_parent"))?,
        &ledger,
    )?;
    verify_history_document(
        root,
        rp.parent().ok_or_else(|| err("history_parent"))?,
        &review,
    )?;
    if review["ledger"] != json!(lp) || review["ledger_sha256"] != context["ledger_sha256"] {
        return Err(err("history_queue_review_ledger_binding"));
    }
    for (field, pin) in [
        ("inventory", "inventory_sha256"),
        ("audit", "audit_sha256"),
        ("catalog", "catalog_sha256"),
    ] {
        if hash(&bounded_read(
            Path::new(text(&ledger, field)?),
            64 * 1024 * 1024,
        )?) != ledger[pin]
        {
            return Err(err("history_queue_input_changed"));
        }
    }
    let rows = ledger["objects"]
        .as_array()
        .ok_or_else(|| err("history_objects"))?;
    let decisions = review["decisions"]
        .as_array()
        .ok_or_else(|| err("history_decisions"))?;
    for track in plan["tracks"]
        .as_array()
        .ok_or_else(|| err("history_tracks"))?
    {
        let matches = decisions
            .iter()
            .filter(|d| {
                d["track_id"] == track["id"]
                    && d["uuid"] == track["uuid"]
                    && d["decision"] == "correct"
            })
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            return Err(err("history_queue_exact_correct_decision"));
        }
        let d = matches[0];
        let raw = rows
            .iter()
            .find(|r| r["object_ref"] == d["object_ref"])
            .ok_or_else(|| err("history_queue_target"))?;
        if raw["history"]["excluded"] != false || raw["protected"] != d["protected"] {
            return Err(err("history_queue_excluded_or_protected"));
        }
        if track.get("source_context").is_some() {
            let p = Path::new(text(&d["public_preview"], "path")?).join("preview-receipt.json");
            if hash(&bounded_read(&p, 8 * 1024 * 1024)?) != d["public_preview"]["sha256"] {
                return Err(err("history_queue_public_preview_changed"));
            }
            let preview = read_json(&p, 8 * 1024 * 1024)?;
            if track["source_context"] != preview["public_source_review"] {
                return Err(err("history_queue_original_public_review_required"));
            }
        } else {
            let s = &d["selection"];
            let source = &track["source_record"];
            if s["kind"] != "existing_snapshot_record_artwork"
                || source["id"] != s["source_id"]
                || source["uuid"] != s["source_uuid"]
                || track["artwork_sha256"] != s["image_sha256"]
                || track["audio_sha256"] != s["source_audio_sha256"]
            {
                return Err(err("history_queue_original_local_selection_required"));
            }
        }
    }
    Ok(())
}

/// Record the original review without issuing public provenance to unproven art.
fn review_binding(root: &Path, dir: &Path, review: &Value) -> Result<(), Fault> {
    owned(root, dir)?;
    let source = Path::new(text(review, "source_session")?);
    let (request, result) = load_saved(root, source)?;
    let image = result["images"]
        .as_array()
        .and_then(|a| a.iter().find(|v| v["image_id"] == review["image_id"]))
        ;
    if review["image_id"].is_null() {
        if review["decision"] == "correct" || !review["image_sha256"].is_null() || review["provider_front_asserted"] != false {
            return Err(err("review_candidate"));
        }
    } else if image.is_none() || review["image_sha256"] != image.unwrap()["sha256"] {
        return Err(err("review_candidate"));
    }
    if review["recording_id"] != json!(request.recording)
        || review["release_id"] != json!(request.release)
        || review["source_result_sha256"]
            != hash(&bounded_read(
                &source.join("source-result.json"),
                16 * 1024 * 1024,
            )?)
        || review["protected"] != request.target.protected
        || review["verified_identifier"] != false
        || review["identity_verification"] != "manual_review_only"
    {
        return Err(err("review_source_binding"));
    }
    crate::review::ArtworkReview::from_saved(&review["value"])
        .map_err(|_| err("review_statement"))?;
    if !["correct", "wrong", "unknown", "held"]
        .iter()
        .any(|d| review["decision"] == *d)
    {
        return Err(err("review_decision"));
    }
    Ok(())
}
pub fn record_review(root: &Path, dir: &Path, review: &mut Value) -> Result<(), Fault> {
    review_binding(root,dir,review)?;
    stamp(root,dir,"public_source_review",review)
}
pub fn verify_saved_review(root: &Path, dir: &Path, review: &Value) -> Result<(), Fault> {
    check(root,dir,"public_source_review",review)?;
    review_binding(root,dir,review)
}
fn public_context(root: &Path, context: &Value, plan: &Value) -> Result<(), Fault> {
    if plan["tracks"].as_array().is_none_or(|t| t.len() != 1) {
        return Err(err("single_public_context_exactly_one_track"));
    }
    let rp = Path::new(text(context, "path")?);
    owned(root, rp)?;
    let dir = rp.parent().ok_or_else(|| err("review_parent"))?;
    let bytes = bounded_read(rp, 4 * 1024 * 1024)?;
    if context["sha256"] != hash(&bytes) {
        return Err(err("review_file_binding"));
    }
    let review: Value = serde_json::from_slice(&bytes).map_err(|_| err("review_json"))?;
    check(root, dir, "public_source_review", &review)?;
    if review["decision"] != "correct"
        || review["verified_identifier"] != false
        || review["identity_verification"] != "manual_review_only"
    {
        return Err(fault("originUnproven", "review_not_public_correct"));
    }
    let (request, result) = load_saved(root, Path::new(text(&review, "source_session")?))?;
    if result["acquisition_evidence"] != "public_https_or_no_candidate" {
        return Err(fault("originUnproven", "public_origin_not_proven"));
    }
    let image = result["images"]
        .as_array()
        .and_then(|a| a.iter().find(|v| v["image_id"] == review["image_id"]))
        .ok_or_else(|| err("review_image"))?;
    let tracks = plan["tracks"]
        .as_array()
        .filter(|a| a.len() == 1)
        .ok_or_else(|| err("public_one_exact_track"))?;
    let t = &tracks[0];
    if t["id"] != request.target.track_id
        || t["uuid"] != request.target.uuid
        || t["audio"] != request.target.raw_path
        || t["artwork_sha256"] != image["sha256"]
        || review["image_sha256"] != image["sha256"]
        || review["protected"] != request.target.protected
    {
        return Err(err("public_pilot_target"));
    }
    let image_path = Path::new(text(t, "artwork")?);
    owned(root, image_path)?;
    if hash(&bounded_read(image_path, 8 * 1024 * 1024)?) != text(image, "sha256")? {
        return Err(err("public_pilot_image"));
    }
    let typed = crate::review::ArtworkReview::from_saved(&review["value"])
        .map_err(|_| err("review_statement"))?;
    if t["reviewed_identity"] != "preview_only_not_authorized"
        && t["reviewed_identity"] != typed.identity()
    {
        return Err(err("public_pilot_review_statement"));
    }
    if text(plan, "catalog")?
        != request
            .target
            .inventory
            .parent()
            .ok_or_else(|| err("inventory_parent"))?
            .join("catalog.json")
            .to_string_lossy()
    {
        return Err(err("public_pilot_catalog"));
    }
    Ok(())
}

/// A batch keeps each original public review and its original catalog binding.
/// Current isolated checkpoint catalogs may differ only through the existing CAS
/// writer; the original source catalog and source-result/review chain stay fixed.
fn public_queue_contexts(root: &Path, plan: &Value) -> Result<usize, Fault> {
    let tracks = plan["tracks"]
        .as_array()
        .ok_or_else(|| err("public_batch_tracks"))?;
    let mut count = 0;
    for t in tracks {
        if let Some(context) = t.get("source_context") {
            if t.get("source_record").is_some() {
                return Err(err("public_and_local_source_ambiguous"));
            }
            let cat = Path::new(text(&plan["source_catalog"], "path")?);
            if hash(&bounded_read(cat, 64 * 1024 * 1024)?)
                != text(&plan["source_catalog"], "sha256")?
            {
                return Err(err("public_batch_original_catalog_changed"));
            }
            public_context(root, context, &json!({"catalog":cat,"tracks":[t]}))?;
            count += 1;
        }
    }
    Ok(count)
}
pub fn public_track_review_identity(root: &Path, context: &Value) -> Result<String, Fault> {
    let path = Path::new(text(context, "path")?);
    owned(root, path)?;
    let bytes = bounded_read(path, 4 * 1024 * 1024)?;
    if hash(&bytes) != text(context, "sha256")? {
        return Err(err("public_track_review_changed"));
    }
    let review: Value =
        serde_json::from_slice(&bytes).map_err(|_| err("public_track_review_json"))?;
    check(
        root,
        path.parent().ok_or_else(|| err("review_parent"))?,
        "public_source_review",
        &review,
    )?;
    if review["decision"] != "correct" {
        return Err(err("public_track_review_not_correct"));
    }
    Ok(crate::review::ArtworkReview::from_saved(&review["value"])
        .map_err(|_| err("review_statement"))?
        .identity())
}

/// All guided covers use this envelope, so removing their public marker fails.
pub fn requires_cover_envelope(preview: &Value, plan: &Value) -> bool {
    matches!(preview["kind"].as_str(), Some("cover" | "cover_queue"))
        || preview.get("local_integrity").is_some()
        || preview.get("public_source_review").is_some()
        || matches!(
            plan["schema"].as_str(),
            Some(
                "mixtape.isolated-cover-pilot-request.v1"
                    | "mixtape.isolated-cover-pilot-request.v2"
                    | "mixtape.isolated-cover-pilot-request.v3"
                    | "mixtape.cover-queue-request.v1"
            )
        )
        || plan.get("public_source_context").is_some()
        || plan.get("public_origin_authorization").is_some()
        || plan["tracks"]
            .as_array()
            .is_some_and(|t| t.iter().any(|t| t.get("source_context").is_some()))
}
pub fn seal_cover_preview(root: &Path, dir: &Path, preview: &mut Value) -> Result<(), Fault> {
    preview_shape(root, dir, preview)?;
    let plan = read_json(Path::new(text(preview, "plan")?), 8 * 1024 * 1024)?;
    if let Some(context) = preview.get("public_source_review") {
        public_context(root, context, &plan)?;
    }
    public_queue_contexts(root, &plan)?;
    history_queue_context(root, &plan)?;
    stamp(root, dir, "guided_cover_preview", preview)
}
fn preview_shape(root: &Path, dir: &Path, v: &Value) -> Result<(), Fault> {
    owned(root, dir)?;
    if v["schema"] != "mixtape.guided-preview.v1"
        || v["owned_workdir"] != json!(root)
        || v["session"] != json!(dir)
        || !["cover", "cover_queue"].iter().any(|k| v["kind"] == *k)
    {
        return Err(err("cover_preview_scope"));
    }
    let p = Path::new(text(v, "plan")?);
    owned(dir, p)?;
    if hash(&bounded_read(p, 8 * 1024 * 1024)?) != v["plan_sha256"] {
        return Err(err("cover_preview_plan"));
    }
    owned(dir, Path::new(text(v, "output")?))?;
    owned(dir, Path::new(text(v, "cancel_marker")?))?;
    Ok(())
}
pub fn verify_cover_preview(
    root: &Path,
    dir: &Path,
    v: &Value,
    fresh_public: bool,
) -> Result<(), Fault> {
    check(root, dir, "guided_cover_preview", v)?;
    preview_shape(root, dir, v)?;
    if fresh_public {
        history_queue_context(
            root,
            &read_json(Path::new(text(v, "plan")?), 32 * 1024 * 1024)?,
        )?;
        public_queue_contexts(
            root,
            &read_json(Path::new(text(v, "plan")?), 32 * 1024 * 1024)?,
        )?;
        if let Some(context) = v.get("public_source_review") {
            public_context(
                root,
                context,
                &read_json(Path::new(text(v, "plan")?), 8 * 1024 * 1024)?,
            )?;
        }
    }
    Ok(())
}
pub fn seal_public_pilot(root: &Path, request: &mut Value) -> Result<(), Fault> {
    if ![
        "mixtape.isolated-cover-pilot-request.v2",
        "mixtape.isolated-cover-pilot-request.v3",
    ]
    .iter()
    .any(|s| request["schema"] == *s)
        || request["owned_workdir"] != json!(root)
    {
        return Err(err("public_pilot_schema"));
    }
    if request["schema"] == "mixtape.isolated-cover-pilot-request.v3" {
        if request.get("public_source_context").is_some()
            || public_queue_contexts(root, request)? == 0
        {
            return Err(err("public_batch_context_required"));
        }
    } else {
        public_context(root, &request["public_source_context"], request)?;
    }
    request
        .as_object_mut()
        .ok_or_else(|| err("public_pilot_object"))?
        .remove("public_origin_authorization");
    let proof = seal(root, "public_cover_pilot", request)?;
    request["public_origin_authorization"] = json!(proof);
    Ok(())
}
pub fn verify_public_pilot(root: &Path, request: &Value) -> Result<(), Fault> {
    if ![
        "mixtape.isolated-cover-pilot-request.v2",
        "mixtape.isolated-cover-pilot-request.v3",
    ]
    .iter()
    .any(|s| request["schema"] == *s)
        || request["owned_workdir"] != json!(root)
    {
        return Err(err("public_pilot_schema"));
    }
    let mut payload = request.clone();
    let proof: Seal = serde_json::from_value(
        payload
            .as_object_mut()
            .and_then(|o| o.remove("public_origin_authorization"))
            .ok_or_else(|| fault("originUnproven", "public_pilot_unsigned"))?,
    )
    .map_err(|_| err("public_pilot_proof"))?;
    verify(root, "public_cover_pilot", &payload, &proof)?;
    if request["schema"] == "mixtape.isolated-cover-pilot-request.v3" {
        if request.get("public_source_context").is_some()
            || public_queue_contexts(root, request)? == 0
        {
            return Err(err("public_batch_context_required"));
        }
        Ok(())
    } else {
        public_context(root, &request["public_source_context"], request)
    }
}
pub fn seal_cover_execution(root: &Path, dir: &Path, receipt: &mut Value) -> Result<(), Fault> {
    let preview = read_json(&dir.join("preview-receipt.json"), 65536)?;
    verify_cover_preview(root, dir, &preview, false)?;
    if receipt["kind"] != preview["kind"]
        || receipt["preview_sha256"]
            != hash(&bounded_read(&dir.join("preview-receipt.json"), 65536)?)
    {
        return Err(err("execution_preview_binding"));
    }
    stamp(root, dir, "guided_cover_execution", receipt)
}
pub fn verify_cover_execution(root: &Path, dir: &Path, receipt: &Value) -> Result<(), Fault> {
    check(root, dir, "guided_cover_execution", receipt)?;
    if receipt["preview_sha256"] != hash(&bounded_read(&dir.join("preview-receipt.json"), 65536)?) {
        return Err(err("execution_preview_binding"));
    }
    let p = Path::new(text(receipt, "result")?);
    owned(dir, p)?;
    if receipt["result_sha256"] != hash(&bounded_read(p, 32 * 1024 * 1024)?) {
        return Err(err("execution_result_binding"));
    }
    Ok(())
}

#[cfg(windows)]
mod crypto {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
    pub fn random() -> Result<[u8; 32], Fault> {
        let mut key = [0; 32];
        let code = unsafe {
            BCryptGenRandom(
                null_mut(),
                key.as_mut_ptr(),
                32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if code < 0 {
            Err(fault("originUnproven", "origin_random"))
        } else {
            Ok(key)
        }
    }
    pub fn protect(input: &[u8], scope: &[u8], encrypt: bool) -> Result<Vec<u8>, Fault> {
        unsafe {
            let entropy = [b"MixtapeWorkspaceIntegrity.v2\0".as_slice(), scope].concat();
            let data = CRYPT_INTEGER_BLOB {
                cbData: input.len() as u32,
                pbData: input.as_ptr() as *mut u8,
            };
            let extra = CRYPT_INTEGER_BLOB {
                cbData: entropy.len() as u32,
                pbData: entropy.as_ptr() as *mut u8,
            };
            let mut out = CRYPT_INTEGER_BLOB {
                cbData: 0,
                pbData: null_mut(),
            };
            let ok = if encrypt {
                CryptProtectData(
                    &data,
                    null(),
                    &extra,
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            } else {
                CryptUnprotectData(
                    &data,
                    null_mut(),
                    &extra,
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            };
            if ok == 0 {
                return Err(fault("originUnproven", "origin_DPAPI"));
            }
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            if !encrypt {
                for i in 0..out.cbData as usize {
                    std::ptr::write_volatile(out.pbData.add(i), 0);
                }
            }
            LocalFree(out.pbData as *mut _);
            Ok(bytes)
        }
    }
    pub fn hmac(key: &[u8], data: &[u8]) -> Result<[u8; 32], Fault> {
        unsafe {
            let mut alg = null_mut();
            let name: Vec<u16> = "SHA256\0".encode_utf16().collect();
            if BCryptOpenAlgorithmProvider(
                &mut alg,
                name.as_ptr(),
                null(),
                BCRYPT_ALG_HANDLE_HMAC_FLAG,
            ) < 0
            {
                return Err(fault("originUnproven", "origin_HMAC_algorithm"));
            }
            let mut h = null_mut();
            let created = BCryptCreateHash(
                alg,
                &mut h,
                null_mut(),
                0,
                key.as_ptr() as *mut u8,
                key.len() as u32,
                0,
            );
            if created < 0 {
                BCryptCloseAlgorithmProvider(alg, 0);
                return Err(fault("originUnproven", "origin_HMAC_create"));
            }
            let mut output = [0; 32];
            let added = BCryptHashData(h, data.as_ptr() as *mut u8, data.len() as u32, 0);
            let finished = if added >= 0 {
                BCryptFinishHash(h, output.as_mut_ptr(), 32, 0)
            } else {
                added
            };
            BCryptDestroyHash(h);
            BCryptCloseAlgorithmProvider(alg, 0);
            if finished < 0 {
                Err(fault("originUnproven", "origin_HMAC_finish"))
            } else {
                Ok(output)
            }
        }
    }
}
#[cfg(not(windows))]
mod crypto {
    use super::*;
    pub fn random() -> Result<[u8; 32], Fault> {
        Err(fault("originUnproven", "windows_origin_required"))
    }
    pub fn protect(_: &[u8], _: &[u8], _: bool) -> Result<Vec<u8>, Fault> {
        Err(fault("originUnproven", "windows_origin_required"))
    }
    pub fn hmac(_: &[u8], _: &[u8]) -> Result<[u8; 32], Fault> {
        Err(fault("originUnproven", "windows_origin_required"))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn duration_request_proof_binds_observation_and_cannot_become_a_write() {
        let root=std::env::temp_dir().join(format!("cover-duration-origin-{}-{}",std::process::id(),super::super::acquisition::now()));
        std::fs::create_dir(&root).unwrap();let dir=root.join("request");std::fs::create_dir(&dir).unwrap();
        let mut request=json!({"schema":"mixtape.online-cover-request.v1","owned_workdir":root,"session":dir,
            "automatic_apply":false,"source_write":false,"rb_write":false,"object_ref":"one","track_id":"1","uuid":"u",
            "metadata":{"duration_ms":200000},"duration_observation":{"schema":"mixtape.cover-audio-duration.v1","state":"available",
            "duration_ms":200000,"source":{"path":"F:/fixture/one.mp3","sha256":"a".repeat(64)}}});
        seal_online_queue(&root,&dir,&mut request).unwrap();verify_online_queue(&root,&dir,&request).unwrap();
        for changed in ["duration_ms","source"] {
            let mut bad=request.clone();bad["duration_observation"][changed]=json!("altered");
            assert!(verify_online_queue(&root,&dir,&bad).is_err());
        }
        let mut stripped=request.clone();stripped.as_object_mut().unwrap().remove("duration_observation");
        assert!(verify_online_queue(&root,&dir,&stripped).is_err());
        let mut writable=request.clone();writable["rb_write"]=json!(true);
        assert!(seal_online_queue(&root,&dir,&mut writable).is_err());
        assert!(verify_history_document(&root,&dir,&request).is_err());
        let mut disagreement=request.clone();disagreement["metadata"]["duration_ms"]=json!(220000);
        assert!(seal_online_queue(&root,&dir,&mut disagreement).is_err());
    }
    #[cfg(windows)]
    #[test]
    fn history_envelope_binds_scope_decisions_and_raw_worklist() {
        let root = std::env::temp_dir().join(format!(
            "history-proof-{}-{}",
            std::process::id(),
            super::super::acquisition::now()
        ));
        std::fs::create_dir(&root).unwrap();
        let dir = root.join("worklist");
        std::fs::create_dir(&dir).unwrap();
        let mut v = json!({"schema":"mixtape.history-cover-ledger.v1","owned_workdir":root,"session":dir,"objects":[{"notes":"é Ａ 😀","rating":4}]});
        seal_history_document(&root, &dir, &mut v).unwrap();
        verify_history_document(&root, &dir, &v).unwrap();
        let mut bad = v.clone();
        bad["objects"][0]["rating"] = json!(1);
        assert!(verify_history_document(&root, &dir, &bad).is_err());
        let mut bad = v.clone();
        bad["owned_workdir"] = json!(root.join("foreign"));
        assert!(verify_history_document(&root, &dir, &bad).is_err());
        assert!(verify_history_document(&root, &root.join("foreign"), &v).is_err());
        let mut bad = json!({"schema":"mixtape.history-cover-review.v1","owned_workdir":root,"session":dir,"decisions":[{"decision":"correct; role=front_reviewed"}]});
        assert!(seal_history_document(&root, &dir, &mut bad).is_err());
        assert!(verify_history_document(
            &root,
            &dir,
            &json!({"schema":"mixtape.history-cover-ledger.v1"})
        )
        .is_err());
    }
    #[cfg(windows)]
    #[test]
    fn public_batch_cannot_use_unsigned_missing_or_shared_first_track_context() {
        let root = std::env::temp_dir().join(format!(
            "public-batch-guard-{}-{}",
            std::process::id(),
            super::super::acquisition::now()
        ));
        std::fs::create_dir(&root).unwrap();
        let mut q = json!({"schema":"mixtape.isolated-cover-pilot-request.v3","owned_workdir":root,"tracks":[{"source_context":{"path":"not-created","sha256":"0"}}]});
        assert!(verify_public_pilot(&root, &q).is_err());
        assert!(seal_public_pilot(&root, &mut q).is_err());
        let mut empty = json!({"schema":"mixtape.isolated-cover-pilot-request.v3","owned_workdir":root,"tracks":[{"id":"unbound"}]});
        assert!(seal_public_pilot(&root, &mut empty).is_err());
        assert!(public_context(&root, &json!({}), &json!({"tracks":[{},{}]})).is_err());
        assert!(requires_cover_envelope(
            &json!({}),
            &json!({"schema":"mixtape.isolated-cover-pilot-request.v3"})
        ));
        assert!(requires_cover_envelope(
            &json!({}),
            &json!({"tracks":[{"source_context":{}}]})
        ));
        assert!(!root.join(".public-cover-origin.v2.bin").exists());
    }
    #[test]
    fn stripped_cover_kind_still_requires_envelope_from_plan() {
        let aliased = json!({"kind":"batch"});
        for schema in [
            "mixtape.isolated-cover-pilot-request.v1",
            "mixtape.isolated-cover-pilot-request.v2",
            "mixtape.cover-queue-request.v1",
        ] {
            assert!(requires_cover_envelope(&aliased, &json!({"schema":schema})));
        }
        assert!(requires_cover_envelope(
            &aliased,
            &json!({"public_source_context":{}})
        ));
        assert!(!requires_cover_envelope(
            &aliased,
            &json!({"schema":"mixtape.batch-plan.v1"})
        ));
    }
    #[test]
    fn live_capability_binds_body_headers_chain_route_and_current_call() {
        use super::super::transport::Route;
        let url = "https://musicbrainz.org/ws/2/recording?query=test&fmt=json";
        let r = Reply {
            status: 200,
            content_type: "application/json".into(),
            redirects: vec![],
            final_url: url.into(), redirect_evidence:vec![],
            body: b"{}".to_vec(),
        };
        let mut cap = LiveOrigin::from_winhttp(url, &r, &Route::Direct);
        assert!(cap.matches(url, &r, &Route::Direct));
        assert!(!cap.matches(url, &r, &Route::Proxy));
        let mut changed = r.clone();
        changed.body.push(b' ');
        assert!(!cap.matches(url, &changed, &Route::Direct));
        changed = r.clone();
        changed.status = 404;
        assert!(!cap.matches(url, &changed, &Route::Direct));
        changed = r.clone();
        changed.final_url.push('x');
        assert!(!cap.matches(url, &changed, &Route::Direct));
        cap.issued = std::time::Instant::now() - std::time::Duration::from_secs(31);
        assert!(!cap.matches(url, &r, &Route::Direct));
    }
    #[test]
    fn cng_hmac_known_vector() {
        assert_eq!(
            hex(&crypto::hmac(&[0x0b; 20], b"Hi There").unwrap()),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }
    #[test]
    fn protected_anchor_rejects_rebound_payload_scope_and_replacement() {
        let root = std::env::temp_dir().join(format!(
            "origin-anchor-{}-{}",
            std::process::id(),
            super::super::acquisition::now()
        ));
        std::fs::create_dir(&root).unwrap();
        let v = json!({"body":"local contract fixture","origin":"not live cover correctness"});
        let receipt = seal(&root, "cache", &v).unwrap();
        verify(&root, "cache", &v, &receipt).unwrap();
        assert!(verify(&root, "result", &v, &receipt).is_err());
        assert!(verify(&root, "cache", &json!({"body":"edited"}), &receipt).is_err());
        let foreign = root.join("foreign 中文 😀");
        std::fs::create_dir(&foreign).unwrap();
        std::fs::copy(
            root.join(".public-cover-origin.v2.bin"),
            foreign.join(".public-cover-origin.v2.bin"),
        )
        .unwrap();
        assert!(verify(&foreign, "cache", &v, &receipt).is_err());
        std::fs::write(
            root.join(".public-cover-origin.v2.bin"),
            b"edited protected key",
        )
        .unwrap();
        assert!(verify(&root, "cache", &v, &receipt).is_err());
    }
}
