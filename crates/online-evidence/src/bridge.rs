// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! Cross-document id bridge (Q24/M9).
//!
//! The evidence request (`mixtape.online-evidence-request.v1`) is metadata-keyed
//! (`id/title/artist/album/duration_ms`); the style request (`mixtape.style-request.v1`)
//! is path-keyed (`id/uuid/path`). `HuaiDJStyle` joins the evidence document to its own
//! inputs by `id` string equality, so the operator must keep the two documents on the
//! same id space. This module is the read-only checker for that alignment. It never
//! rewrites ids: renaming one would silently re-attribute metadata to another track.
use crate::Request;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// Compare the two id spaces, report every id only one side knows, and fail closed on
/// duplicates inside the evidence request (the collector already refuses them).
pub fn check_id_alignment(evidence: &Request, style: &huaidj_style_classifier::Request) -> Value {
    let mut duplicates = Vec::new();
    let mut seen = BTreeSet::new();
    for track in &evidence.tracks {
        if !seen.insert(track.id.as_str()) {
            duplicates.push(track.id.clone());
        }
    }
    let evidence_ids: Vec<&str> = evidence.tracks.iter().map(|t| t.id.as_str()).collect();
    let style_ids: Vec<&str> = style.inputs.iter().map(|i| i.id.as_str()).collect();
    let evidence_set: BTreeSet<&str> = evidence_ids.iter().copied().collect();
    let style_set: BTreeSet<&str> = style_ids.iter().copied().collect();
    let only_evidence: Vec<&str> = evidence_set.difference(&style_set).copied().collect();
    let only_style: Vec<&str> = style_set.difference(&evidence_set).copied().collect();
    let matched = evidence_set.intersection(&style_set).count();
    json!({
        "schema": "mixtape.id-alignment.v1",
        "basis": "read_only_check",
        "note": "只读对齐检查：HuaiDJStyle 按 id 字符串把 evidence 文件并到自己的 inputs；两份文档必须用同一个 id 空间。本检查不改写任何 id（改写会把元数据静默配到错误的曲目）。",
        "mapping": "evidence-request.tracks[].id == style-request.inputs[].id（字符串相等；title/artist/duration_ms 只存在于 evidence 侧，uuid/path 只存在于 style 侧）",
        "evidence_request_schema": crate::REQUEST_SCHEMA,
        "style_request_schema": style.schema,
        "evidence_count": evidence_ids.len(),
        "style_count": style_ids.len(),
        "matched": matched,
        "only_in_evidence_request": only_evidence,
        "only_in_style_request": only_style,
        "duplicate_evidence_ids": duplicates,
        "aligned": only_evidence.is_empty() && only_style.is_empty() && duplicates.is_empty(),
        "source_write": false,
        "rb_write": false,
        "library_write": false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Track;
    use huaidj_style_classifier::Request as StyleRequest;
    use huaidj_style_classifier::{Assets, Fact, Input};
    use std::path::PathBuf;

    fn evidence(ids: &[&str]) -> Request {
        Request {
            schema: crate::REQUEST_SCHEMA.into(),
            note: None,
            approve_online: false,
            user_agent: None,
            cache_dir: None,
            discogs_token_env: None,
            discogs_require_token: false,
            forward_musicbrainz_tags_as: None,
            probe_blocked_sites: None,
            tracks: ids
                .iter()
                .map(|id| Track {
                    id: (*id).to_string(),
                    title: "t".into(),
                    artist: "a".into(),
                    album: None,
                    duration_ms: 1_000,
                })
                .collect(),
        }
    }

    fn style(ids: &[&str]) -> StyleRequest {
        let fact = |name: &str| Fact {
            path: PathBuf::from(name),
            sha256: "0".repeat(64),
            bytes: 0,
        };
        StyleRequest {
            schema: "mixtape.style-request.v1".into(),
            assets: Assets {
                model: fact("m"),
                vectors: fact("v"),
                runtime: fact("r"),
                ffmpeg: fact("f"),
            },
            inputs: ids
                .iter()
                .map(|id| Input {
                    id: (*id).to_string(),
                    uuid: (*id).to_string(),
                    path: PathBuf::from(id),
                })
                .collect(),
            cache: PathBuf::from("cache"),
        }
    }

    #[test]
    fn aligned_documents_pass_and_stay_read_only() {
        let v = check_id_alignment(&evidence(&["t1", "t2"]), &style(&["t1", "t2"]));
        assert_eq!(v["aligned"], true);
        assert_eq!(v["matched"], 2);
        assert_eq!(v["basis"], "read_only_check");
        assert_eq!(v["source_write"], false);
        assert_eq!(v["library_write"], false);
    }

    #[test]
    fn mismatched_ids_are_reported_per_side() {
        let v = check_id_alignment(&evidence(&["t1", "t2"]), &style(&["t1", "t3"]));
        assert_eq!(v["aligned"], false);
        assert_eq!(v["only_in_evidence_request"], json!(["t2"]));
        assert_eq!(v["only_in_style_request"], json!(["t3"]));
        assert_eq!(v["matched"], 1);
    }

    #[test]
    fn duplicate_evidence_ids_fail_closed() {
        let v = check_id_alignment(&evidence(&["t1", "t1"]), &style(&["t1"]));
        assert_eq!(v["aligned"], false);
        assert_eq!(v["duplicate_evidence_ids"], json!(["t1"]));
    }
}
