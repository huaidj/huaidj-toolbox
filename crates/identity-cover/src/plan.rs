use crate::*;
pub fn is_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn seal_plan(p: &mut RecoveryPlan) {
    p.plan_sha256.clear();
    p.plan_sha256 = crate::ncm::sha256(&serde_json::to_vec(p).unwrap());
}
pub fn verify_plan(p: &RecoveryPlan) -> Result<(), String> {
    let mut check = p.clone();
    seal_plan(&mut check);
    if p.schema != "mixtape.recover-plan.v1"
        || p.adapter_version != "0.2.0"
        || !is_hash(&p.input_sha256)
        || check.plan_sha256 != p.plan_sha256
        || p.changed_count != 0
        || p.network != "not_run"
        || p.file_embedded_artwork
        || p.rb_cache_and_reference
        || p.rb_ui_visible
    {
        return Err("plan_hash_or_contract_conflict".into());
    }
    if p.processed_count != p.decisions.len()
        || p.review_count + p.unresolved_count != p.processed_count
        || p.processed_count + p.unprocessed_count != p.scope_count
        || p.complete != (p.unprocessed_count == 0)
    {
        return Err("scope_count_conflict".into());
    }
    for (hash, bytes) in &p.artworks {
        if crate::ncm::sha256(bytes) != *hash {
            return Err("artwork_hash_conflict".into());
        }
    }
    for d in &p.decisions {
        if d.write_eligible {
            return Err("unsupported_writer".into());
        }
        for c in &d.candidates {
            if !p.artworks.contains_key(&c.cover_sha256) {
                return Err("candidate_hash_conflict".into());
            }
            if let Some(e) = &c.full_lineage {
                if e.hash_scope != "full_source_and_target_file"
                    || e.source_prefix_sha256 != c.source_prefix_sha256
                    || Some(&e.source_identity) != c.source_identity.as_ref()
                    || Some(&e.source_path) != c.source_path.as_ref()
                    || e.target_path != d.protected_track.path
                    || !is_hash(&e.source_sha256)
                    || !is_hash(&e.target_sha256)
                    || !is_hash(&e.receipt_sha256)
                    || e.source_len != e.source_bytes_hashed
                    || e.target_len != e.target_bytes_hashed
                {
                    return Err("full_lineage_contract_conflict".into());
                }
            }
            if c.match_class == "verified_lineage" && c.full_lineage.is_none() {
                return Err("full_lineage_evidence_missing".into());
            }
        }
    }
    Ok(())
}

/// Replay persisted matching inputs against freshly parsed local bytes. JSON digests
/// detect accidental edits; they are never evidence that source identity is authentic.
pub fn verify_live_plan(p: &RecoveryPlan) -> Result<(), String> {
    verify_plan(p)?;
    if p.matching_sources.len() > 10000
        || p.matching_tracks.len() > 100000
        || p.full_lineage_inputs.len() > 256
        || p.scope_count != p.matching_tracks.len()
    {
        return Err("matching_input_limits".into());
    }
    crate::source_index::verify_sources(&p.matching_sources)?;
    if let Some(q) = &p.target_probe_request {
        let facts = crate::target_audio::probe_targets(&p.matching_tracks, q)?;
        if facts != p.target_observations {
            return Err("live_target_facts_conflict".into());
        }
    } else if !p.target_observations.is_empty() {
        return Err("target_request_missing".into());
    }
    let mut full = vec![];
    for e in &p.full_lineage_inputs {
        let parent = |path: &str| -> Result<String, String> {
            Ok(std::path::Path::new(path)
                .parent()
                .ok_or("lineage_path")?
                .to_string_lossy()
                .into_owned())
        };
        let request = crate::lineage::LineageRequest {
            schema: "mixtape.lineage-verification-request.v1".into(),
            source_roots: vec![parent(&e.source_path)?],
            target_roots: vec![parent(&e.target_path)?],
            entries: vec![crate::lineage::LineageEntry {
                source_path: e.source_path.clone(),
                target_path: e.target_path.clone(),
                receipt_path: e.receipt_path.clone(),
                expected_receipt_sha256: e.receipt_sha256.clone(),
            }],
            max_file_bytes: 8 * 1024 * 1024 * 1024,
            cancel_file: None,
        };
        let proofs =
            crate::lineage::verify_full_lineage(&p.matching_sources, &p.matching_tracks, &request)?;
        if serde_json::to_vec(proofs[0].evidence()).unwrap() != serde_json::to_vec(e).unwrap() {
            return Err("lineage_input_binding_conflict".into());
        }
        full.extend(proofs);
    }
    let mut processed = 0;
    let rebuilt = crate::plan_recovery_with_target_evidence(
        &p.matching_sources,
        &p.matching_tracks,
        &p.prefix_lineage,
        &full,
        p.target_probe_request.as_ref(),
        &p.target_observations,
        || {
            let cancelled = processed >= p.processed_count;
            processed += 1;
            cancelled
        },
    );
    if serde_json::to_vec(&rebuilt).unwrap() != serde_json::to_vec(p).unwrap() {
        return Err("live_matching_replay_conflict".into());
    }
    Ok(())
}
