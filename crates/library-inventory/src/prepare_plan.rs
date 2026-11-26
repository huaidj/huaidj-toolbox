//! Metadata-only prepare-plan. Never calls media CAS, stat, copy or execution.
use crate::{hash, read_inventory, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::PathBuf};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    schema: String,
    object_refs: Vec<String>,
    mode: String,
    preset: String,
    analyze_quality: bool,
    owned_workdir: PathBuf,
    planned_output: PathBuf,
}
pub fn plan(raw: &[u8], expected: &str, options: &[u8], options_sha: &str) -> Result<Value> {
    if raw.len() > 32 * 1024 * 1024
        || options.len() > 4 * 1024 * 1024
        || hash(raw) != expected.to_ascii_lowercase()
        || hash(options) != options_sha.to_ascii_lowercase()
    {
        return Err("document_hash_drift_or_limit".into());
    }
    let inventory = read_inventory(raw)?;
    plan_from_inventory_unverified(&inventory, &hash(raw), options, options_sha)
}
/// Metadata-only reuse for callers that have already read a sealed inventory.
/// This never grants execution authority; apply still requires source CAS and its own request.
pub fn plan_from_inventory_unverified(inventory: &crate::Inventory, document_sha: &str, options: &[u8], options_sha: &str) -> Result<Value> {
    if options.len()>4*1024*1024 || hash(options)!=options_sha.to_ascii_lowercase() || document_sha.len()!=64 || !document_sha.bytes().all(|c|c.is_ascii_hexdigit()) { return Err("document_hash_drift_or_limit".into()); }
    let o: Options = serde_json::from_slice(options).map_err(|e| e.to_string())?;
    if o.schema != "mixtape.inventory-prepare-plan-options.v1"
        || !matches!(o.mode.as_str(), "convert_and_scan" | "cover_only")
        || !matches!(
            o.preset.as_str(),
            "Original" | "Wav16" | "Wav24" | "Flac" | "Mp3" | "M4a" | "Aac"
                | "Aiff16" | "Ogg" | "Opus" | "Wma" | "Wavpack" | "Caf"
        )
    {
        return Err("invalid_prepare_options".into());
    }
    let unique: BTreeSet<_> = o.object_refs.iter().collect();
    if o.object_refs.is_empty() || o.object_refs.len() > 3 || unique.len() != o.object_refs.len() {
        return Err("selection_count_or_duplicate".into());
    }
    huaidj_audio_prepare::validate_owned_output(&o.owned_workdir, &o.planned_output)?;
    let mut items = Vec::new();
    for reference in &o.object_refs {
        let object = inventory
            .objects
            .iter()
            .find(|x| &x.input.object_ref == reference)
            .ok_or("unknown_object_ref")?;
        let mut request = json!({"schema":"mixtape.audio-prepare-request.v1",
            "sources":[object.input.canonical_file_path], "preset":o.preset,
            "analyze_quality":o.analyze_quality});
        let native = !matches!(o.preset.as_str(), "Original" | "Wav16" | "Flac");
        if native {
            request = json!({"schema":"mixtape.audio-prepare-request.v2","sources":[object.input.canonical_file_path],
                "conversion":{"backend":"native_shared","preset":o.preset,"sample_rate":null,"cover_policy":"preserve","analyze_quality":o.analyze_quality,"device":null}});
        }
        let validate = if native {
            huaidj_audio_prepare::validate_native_plan_scope
        } else {
            huaidj_audio_prepare::validate_plan_scope
        };
        let scope = validate(
            &serde_json::to_vec(&request).map_err(|e| e.to_string())?,
            &o.owned_workdir,
            &o.planned_output,
        );
        let mut blockers = Vec::new();
        if let Err(error) = scope {
            if error == "source_outside_owned_workdir" {
                blockers.push("needs_owned_source");
            } else {
                return Err(error);
            }
        }
        let anchor = &object.input.expected_before;
        if anchor.size.is_none()
            || anchor.mtime_ns.is_none()
            || anchor.full_sha256.is_none()
            || anchor.file_identity.as_ref().is_none_or(|s| s.is_empty())
        {
            blockers.push("missing_source_anchors");
        }
        let (readiness, candidate, intent) = if o.mode == "cover_only" {
            ("cover_route_only", Value::Null, "not_applicable")
        } else if blockers.contains(&"needs_owned_source") {
            ("needs_owned_source", Value::Null, "defer")
        } else if !blockers.is_empty() {
            ("defer", Value::Null, "defer")
        } else {
            blockers.push("source_cas_not_run");
            blockers.push("separate_execution_card_required");
            (
                "structurally_valid_unverified",
                request,
                "planned_unverified",
            )
        };
        items.push(json!({"object_ref":reference,"original_object":object,
            "source_bindings":inventory.sources,"readiness":readiness,"blockers":blockers,
            "conversion_intent":intent,"request_candidate":candidate,"candidate_verified":false,
            "cover_route_reference":if o.mode=="cover_only" {Some("covers recover scan|plan|preview")} else {None},
            "media_read":false,"source_cas":"not_run","can_write":false,"execution_authorized":false}));
    }
    Ok(
        json!({"schema":"mixtape.inventory-prepare-plan.v1","adapter_version":crate::cli::ADAPTER_VERSION,
        "module_version":crate::VERSION,"inventory_sha256":inventory.inventory_sha256,
        "inventory_document_sha256":document_sha,"options_document_sha256":hash(options),
        "source_bindings":inventory.sources,"mode":o.mode,"owned_workdir":o.owned_workdir,
        "planned_output":o.planned_output,"items":items,"media_read":false,"source_cas":"not_run",
        "can_write":false,"execution_authorized":false,"conversion_jobs":[],"jobs":[],
        "status":"metadata_only_unverified","implicit_enumeration":false}),
    )
}
