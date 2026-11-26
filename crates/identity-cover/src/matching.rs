use crate::*;
use std::collections::{HashMap, HashSet};
pub fn normalize(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.nfc()
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn same(a: &Option<String>, b: &Option<String>) -> bool {
    matches!((a,b),(Some(a),Some(b)) if !a.trim().is_empty() && normalize(a)==normalize(b))
}
fn conflict(a: &Option<String>, b: &Option<String>) -> bool {
    matches!((a,b),(Some(a),Some(b)) if normalize(a)!=normalize(b))
}
fn artists(m: &Metadata) -> Vec<String> {
    let mut a = m.artists.iter().map(|s| normalize(s)).collect::<Vec<_>>();
    a.sort();
    a.dedup();
    a
}
fn version(m: &Metadata) -> String {
    let title = normalize(m.title.as_deref().unwrap_or(""));
    let mut markers = vec![];
    for marker in [
        "remix", "edit", "live", "remaster", "extended", "radio", "feat",
    ] {
        if title
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| word == marker)
        {
            markers.push(marker)
        }
    }
    format!(
        "{}|{}",
        normalize(m.version.as_deref().unwrap_or("")),
        markers.join("|")
    )
}
pub fn plan_recovery(
    sources: &[SourceFacts],
    tracks: &[ExistingTrack],
    lineage: &[VerifiedLineage],
) -> RecoveryPlan {
    plan_recovery_with_cancel(sources, tracks, lineage, || false)
}
pub fn plan_recovery_with_cancel(
    sources: &[SourceFacts],
    tracks: &[ExistingTrack],
    lineage: &[VerifiedLineage],
    cancelled: impl FnMut() -> bool,
) -> RecoveryPlan {
    plan_recovery_with_full_lineage(sources, tracks, lineage, &[], cancelled)
}
pub fn plan_recovery_with_full_lineage(
    sources: &[SourceFacts],
    tracks: &[ExistingTrack],
    lineage: &[VerifiedLineage],
    full: &[crate::lineage::VerifiedFullLineage],
    cancelled: impl FnMut() -> bool,
) -> RecoveryPlan {
    plan_recovery_with_target_evidence(sources, tracks, lineage, full, None, &[], cancelled)
}
pub fn plan_recovery_with_target_evidence(
    sources: &[SourceFacts],
    tracks: &[ExistingTrack],
    lineage: &[VerifiedLineage],
    full: &[crate::lineage::VerifiedFullLineage],
    request: Option<&crate::target_audio::TargetProbeRequest>,
    facts: &[crate::target_audio::TargetFileFacts],
    mut cancelled: impl FnMut() -> bool,
) -> RecoveryPlan {
    let input_sha256 = crate::ncm::sha256(
        &serde_json::to_vec(&(
            sources,
            tracks,
            lineage,
            full.iter().map(|p| p.evidence()).collect::<Vec<_>>(),
            request,
            facts,
        ))
        .unwrap(),
    );
    let mut ids = HashMap::new();
    let mut paths = HashMap::new();
    for t in tracks {
        *ids.entry(&t.track_id).or_insert(0usize) += 1;
        *paths.entry(normalize(&t.path)).or_insert(0usize) += 1;
    }
    let mut decisions = Vec::with_capacity(tracks.len());
    for t in tracks {
        if cancelled() {
            break;
        }
        let target = facts
            .iter()
            .find(|f| f.track_id == t.track_id && f.snapshot_path == t.path);
        let mut effective = t.metadata.clone();
        let mut target_conflicts = vec![];
        if let Some(f) = target {
            for (name, db, tag) in [
                ("title", &t.metadata.title, &f.metadata.title),
                ("album", &t.metadata.album, &f.metadata.album),
            ] {
                if conflict(db, tag) {
                    target_conflicts.push(format!("target_snapshot_{name}_conflict"));
                }
            }
            if !artists(&t.metadata).is_empty()
                && !artists(&f.metadata).is_empty()
                && artists(&t.metadata) != artists(&f.metadata)
            {
                target_conflicts.push("target_snapshot_artist_conflict".into());
            }
            if let (Some(a), Some(b)) = (t.metadata.duration_ms, f.metadata.duration_ms) {
                if a.abs_diff(b) > 2000 {
                    target_conflicts.push("target_snapshot_duration_conflict".into());
                }
            }
            if effective.title.is_none() {
                effective.title = f.metadata.title.clone();
            }
            if effective.artists.is_empty() {
                effective.artists = f.metadata.artists.clone();
            }
            if effective.album.is_none() {
                effective.album = f.metadata.album.clone();
            }
            if effective.duration_ms.is_none() {
                effective.duration_ms = f.metadata.duration_ms;
            }
            target_conflicts.extend(f.conflicts.clone());
        }
        let mut candidates = vec![];
        let mut reasons = vec![];
        let mut seen = HashSet::new();
        if ids[&t.track_id] > 1 {
            reasons.push("duplicate_track_id_conflict".into());
        }
        if paths[&normalize(&t.path)] > 1 {
            reasons.push("duplicate_path_requires_per_track_review".into());
        }
        if t.service_id != 0 {
            reasons.push("non_local_service_readonly".into());
        }
        for s in sources {
            if s.status != "cover_found" || s.cover_bytes.is_empty() || s.cover_sha256.is_none() {
                continue;
            }
            let a = &s.metadata;
            let b = &effective;
            let meta_match =
                same(&a.title, &b.title) && !artists(a).is_empty() && artists(a) == artists(b);
            let id_match = same(&a.id_namespace, &b.id_namespace)
                && same(&a.music_id, &b.music_id)
                && same(&a.album_id, &b.album_id);
            let file_meta_match = target.is_some_and(|f| {
                same(&a.title, &f.metadata.title)
                    && !artists(a).is_empty()
                    && artists(a) == artists(&f.metadata)
            });
            let l = lineage.iter().find(|l| {
                l.hash_scope == "ncm_prefix_and_target_file"
                    && l.source_prefix_sha256 == s.prefix_sha256
                    && Some(&l.target_sha256) == t.file_sha256.as_ref()
                    && Some(&l.target_file_identity) == t.file_identity.as_ref()
                    && l.target_path == t.path
                    && crate::plan::is_hash(&l.receipt_sha256)
            });
            let verified = full.iter().find(|p| {
                p.evidence().source_prefix_sha256 == s.prefix_sha256
                    && Some(&p.evidence().source_identity) == s.source_identity.as_ref()
                    && p.evidence().target_path == t.path
            });
            // A lone common-platform song ID still needs album/release identity.
            if !meta_match && !file_meta_match && !id_match && l.is_none() && verified.is_none() {
                continue;
            }
            let mut cr = target_conflicts.clone();
            if let Some(f) = target {
                cr.extend(f.reasons.clone());
                cr.push("target_file_identity_live_verified_snapshot_assertion_only".into());
                // Even populated snapshot IDs cannot promote a file metadata candidate.
                cr.push("target_metadata_support_only_not_verified_identifier".into());
                for (name, x, y) in [
                    ("title", &a.title, &f.metadata.title),
                    ("album", &a.album, &f.metadata.album),
                ] {
                    if conflict(x, y) {
                        cr.push(format!("source_target_{name}_conflict"));
                    }
                }
                if !artists(a).is_empty()
                    && !artists(&f.metadata).is_empty()
                    && artists(a) != artists(&f.metadata)
                {
                    cr.push("source_target_artist_conflict".into());
                }
                if version(a) != version(&f.metadata) {
                    cr.push("source_target_version_conflict".into());
                }
                if let (Some(x), Some(y)) = (a.duration_ms, f.metadata.duration_ms) {
                    if x.abs_diff(y) > 2000 {
                        cr.push("source_target_duration_conflict".into());
                    }
                }
            }
            for (name, x, y) in [
                ("id_namespace", &a.id_namespace, &b.id_namespace),
                ("song_id", &a.music_id, &b.music_id),
                ("album_id", &a.album_id, &b.album_id),
                ("album", &a.album, &b.album),
            ] {
                if conflict(x, y) {
                    cr.push(format!("{name}_conflict"))
                }
            }
            if conflict(&a.title, &b.title) {
                cr.push("title_conflict".into());
            }
            if !artists(a).is_empty() && !artists(b).is_empty() && artists(a) != artists(b) {
                cr.push("artist_conflict".into());
            }
            if version(a) != version(b) {
                cr.push("version_conflict".into());
            }
            if let (Some(x), Some(y)) = (a.duration_ms, b.duration_ms) {
                if x.abs_diff(y) > 2000 {
                    cr.push("duration_conflict".into());
                } else {
                    cr.push("duration_support_only".into());
                }
            }
            let has_conflict = cr.iter().any(|r| r.ends_with("conflict"));
            if has_conflict {
                reasons.extend(cr.iter().filter(|r| r.ends_with("conflict")).cloned());
            }
            let class = if has_conflict {
                "conflicting_candidate"
            } else if verified.is_some() {
                "verified_lineage"
            } else if l.is_some() && target.is_none() {
                "prefix_lineage_candidate"
            } else if id_match && target.is_none() {
                "verified_identifier"
            } else {
                "metadata_candidate"
            };
            if class == "prefix_lineage_candidate" {
                cr.push("full_source_digest_and_target_snapshot_not_live_verified".into());
            }
            if verified.is_some() {
                cr.push("full_source_and_target_sha_live_verified".into());
                cr.push(
                    "receipt_assertion_not_converter_attestation_or_current_db_verification".into(),
                );
            }
            cr.push("exact_per_track_review_required".into());
            if s.metadata_status != "decoded" {
                cr.push("metadata_corrupt_identity_unbound".into());
            }
            cr.extend(s.reasons.clone());
            let key = (s.prefix_sha256.clone(), s.cover_sha256.clone().unwrap());
            if seen.insert(key) {
                candidates.push(Candidate {
                    full_lineage: verified.map(|p| p.evidence().clone()),
                    provider: s.provider.clone(),
                    source_metadata: s.metadata.clone(),
                    cover_width: s.cover_width,
                    cover_height: s.cover_height,
                    source_prefix_sha256: s.prefix_sha256.clone(),
                    source_path: s.source_path.clone(),
                    source_identity: s.source_identity.clone(),
                    cover_sha256: s.cover_sha256.clone().unwrap(),
                    cover_mime: s.cover_mime.clone().unwrap_or_default(),
                    cover_validation: s.cover_validation.clone(),
                    match_class: class.into(),
                    confidence: if verified.is_some() && !has_conflict {
                        "file_lineage_supported"
                    } else if id_match && !has_conflict && target.is_none() {
                        "identifier_supported"
                    } else {
                        "needs_review"
                    }
                    .into(),
                    reasons: cr,
                    provenance: "local_original_ncm_header; snapshot assertions; no network".into(),
                    artwork_rights: "user_local_asset; redistribution_permission_unknown".into(),
                });
            }
        }
        candidates.sort_by(|a, b| {
            (&a.source_prefix_sha256, &a.cover_sha256)
                .cmp(&(&b.source_prefix_sha256, &b.cover_sha256))
        });
        if candidates.len() > 1 {
            reasons.push("multiple_source_candidates_require_review".into());
        }
        if t.old_image_path.as_ref().is_some_and(|p| !p.is_empty()) {
            reasons.push("existing_artwork_preserved_requires_explicit_replace".into());
        }
        if candidates.is_empty() {
            reasons.push("no_original_or_no_usable_cover_or_insufficient_identity".into());
        }
        let status = if candidates.is_empty() {
            "unresolved"
        } else {
            "review_required"
        }
        .into();
        decisions.push(TrackDecision {
            target_observation: target.cloned(),
            protected_track: t.clone(),
            candidates,
            status,
            write_eligible: false,
            reasons,
        });
    }
    let unresolved_count = decisions
        .iter()
        .filter(|d| d.status == "unresolved")
        .count();
    let mut p = RecoveryPlan {
        target_probe_request: request.cloned(),
        target_observations: facts.to_vec(),
        matching_sources: sources.to_vec(),
        matching_tracks: tracks.to_vec(),
        prefix_lineage: lineage.to_vec(),
        full_lineage_inputs: full.iter().map(|p| p.evidence().clone()).collect(),
        schema: "mixtape.recover-plan.v1".into(),
        adapter_version: "0.2.0".into(),
        input_sha256,
        plan_sha256: String::new(),
        scope_count: tracks.len(),
        processed_count: decisions.len(),
        unresolved_count,
        unprocessed_count: tracks.len() - decisions.len(),
        review_count: decisions.len() - unresolved_count,
        complete: decisions.len() == tracks.len(),
        decisions,
        artworks: Default::default(),
        network: "not_run".into(),
        changed_count: 0,
        file_embedded_artwork: false,
        rb_cache_and_reference: false,
        rb_ui_visible: false,
    };
    for s in sources {
        if let Some(hash) = &s.cover_sha256 {
            if s.status == "cover_found" {
                p.artworks
                    .entry(hash.clone())
                    .or_insert_with(|| s.cover_bytes.clone());
            }
        }
    }
    crate::plan::seal_plan(&mut p);
    p
}
