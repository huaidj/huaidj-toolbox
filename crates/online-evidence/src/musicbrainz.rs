// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! MusicBrainz: open API, no key, 1 request/second. It answers three questions
//! for this collector: which recording is this (entity + id + URL), is it the
//! same take or another version (title/disambiguation/release-group types), and
//! is the length plausible (candidate `length` in ms vs the file's duration).
//! Genre/tag coverage on MusicBrainz is sparse and community-maintained; the
//! collector keeps whatever it finds as raw MusicBrainz tags and never lets
//! them be relabelled as another site's data.
use crate::status::Status;
use crate::transport::urlencode;
use crate::version::{self, Comparison, VersionVerdict};
use crate::{Track, TrackFacts};
use serde_json::Value;

pub const PROVIDER: &str = "musicbrainz";
pub const SEARCH_LIMIT: usize = 8;

pub fn search_url(title: &str, artist: &str, limit: usize) -> String {
    // Lucene query on the recording index. Quoting protects multi-word titles;
    // backslash and quote are escaped so a title cannot restructure the query.
    let escape = |raw: &str| raw.replace('\\', "\\\\").replace('"', "\\\"");
    let query = format!("recording:\"{}\" AND artist:\"{}\"", escape(title), escape(artist));
    format!("https://musicbrainz.org/ws/2/recording/?query={}&fmt=json&limit={limit}", urlencode(&query))
}

pub fn release_group_url(id: &str) -> String {
    format!("https://musicbrainz.org/ws/2/release-group/{id}?inc=genres%2Btags%2Burl-rels&fmt=json")
}

pub fn recording_url(id: &str) -> String {
    format!("https://musicbrainz.org/recording/{id}")
}

pub fn release_url(id: &str) -> String {
    format!("https://musicbrainz.org/release/{id}")
}

pub fn release_group_page_url(id: &str) -> String {
    format!("https://musicbrainz.org/release-group/{id}")
}

#[derive(Debug, Clone, Default)]
pub struct Release {
    pub id: String,
    pub title: String,
    pub date: Option<String>,
    pub status: Option<String>,
    pub country: Option<String>,
    pub primary_type: Option<String>,
    pub secondary_types: Vec<String>,
    pub release_group_id: Option<String>,
    pub track_title: Option<String>,
    pub track_length_ms: Option<i64>,
    pub track_number: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Candidate {
    pub id: String,
    pub title: String,
    pub length_ms: Option<i64>,
    pub first_release_date: Option<String>,
    pub disambiguation: Option<String>,
    pub artist: String,
    pub score: Option<f64>,
    pub releases: Vec<Release>,
}

#[derive(Debug, Clone, Default)]
pub struct TagWithCount {
    pub name: String,
    pub count: u32,
}

#[derive(Debug, Clone, Default)]
pub struct ReleaseGroup {
    pub id: String,
    pub title: String,
    pub first_release_date: Option<String>,
    pub primary_type: Option<String>,
    pub secondary_types: Vec<String>,
    pub genres: Vec<TagWithCount>,
    pub tags: Vec<TagWithCount>,
    /// Relation type -> URL, e.g. `("discogs", "https://www.discogs.com/release/…")`.
    pub urls: Vec<(String, String)>,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}
fn list(value: &Value, key: &str) -> Vec<Value> {
    value.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}
fn artist_credit(value: &Value) -> String {
    let mut out = String::new();
    for credit in list(value, "artist-credit") {
        if let Some(name) = text(&credit, "name") {
            out.push_str(&name);
        }
        if let Some(join) = text(&credit, "joinphrase") {
            out.push_str(&join);
        }
    }
    out.trim().to_string()
}
fn tags_with_count(value: &Value, key: &str) -> Vec<TagWithCount> {
    list(value, key)
        .into_iter()
        .filter_map(|t| {
            let name = text(&t, "name")?;
            Some(TagWithCount { name, count: t.get("count").and_then(Value::as_u64).unwrap_or(0).min(u32::MAX as u64) as u32 })
        })
        .collect()
}

/// Same query against the bare (version-suffix stripped) title. Files carry
/// `Grip (Instrumental)` or `Track (ft. X)` wording that MusicBrainz often does
/// not repeat in the recording title, so the literal phrase is tried first and
/// this is the second attempt, never a replacement.
pub fn base_title_query(title: &str, artist: &str) -> Option<(String, String)> {
    let base = crate::version::base_title(title);
    let folded = crate::version::fold(title);
    if base.is_empty() || base == folded {
        return None;
    }
    Some((base.clone(), search_url(&base, artist, SEARCH_LIMIT)))
}

/// Parse a `recording` search reply. Never panics on a malformed body: an
/// unparsable body yields no candidates and the caller reports `not_found`.
pub fn parse_search(body: &str) -> Vec<Candidate> {
    let Ok(root) = serde_json::from_str::<Value>(body) else { return Vec::new() };
    let mut out = Vec::new();
    for rec in list(&root, "recordings") {
        let Some(id) = text(&rec, "id") else { continue };
        let Some(title) = text(&rec, "title") else { continue };
        let mut releases = Vec::new();
        for release in list(&rec, "releases") {
            let group = release.get("release-group").cloned().unwrap_or(Value::Null);
            let mut track_title: Option<String> = None;
            let mut track_length_ms = None;
            let mut track_number = None;
            for medium in list(&release, "media") {
                for track in list(&medium, "track") {
                    let candidate_title = text(&track, "title").unwrap_or_default();
                    let better = match (&track_title, &candidate_title) {
                        (Some(existing), new) => version::titles_match(&title, new) != version::TitleMatch::None && version::titles_match(&title, existing) == version::TitleMatch::None,
                        (None, _) => true,
                    };
                    if better {
                        track_number = text(&track, "number");
                        track_length_ms = track.get("length").and_then(Value::as_i64);
                        track_title = Some(candidate_title);
                    }
                }
            }
            releases.push(Release {
                id: text(&release, "id").unwrap_or_default(),
                title: text(&release, "title").unwrap_or_default(),
                date: text(&release, "date"),
                status: text(&release, "status"),
                country: text(&release, "country"),
                primary_type: text(&group, "primary-type"),
                secondary_types: list(&group, "secondary-types").into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
                release_group_id: text(&group, "id"),
                track_title,
                track_length_ms,
                track_number,
            });
        }
        out.push(Candidate {
            id,
            title,
            length_ms: rec.get("length").and_then(Value::as_i64),
            first_release_date: text(&rec, "first-release-date"),
            disambiguation: text(&rec, "disambiguation"),
            artist: artist_credit(&rec),
            score: rec.get("score").and_then(Value::as_f64),
            releases,
        });
    }
    out
}

pub fn parse_release_group(body: &str, id: &str) -> ReleaseGroup {
    let root = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    let urls = list(&root, "relations")
        .into_iter()
        .filter_map(|rel| {
            let kind = text(&rel, "type")?;
            let url = text(&rel.get("url").cloned().unwrap_or(Value::Null), "resource")?;
            Some((kind, url))
        })
        .collect();
    ReleaseGroup {
        id: text(&root, "id").unwrap_or_else(|| id.to_string()),
        title: text(&root, "title").unwrap_or_default(),
        first_release_date: text(&root, "first-release-date"),
        primary_type: text(&root, "primary-type"),
        secondary_types: list(&root, "secondary-types").into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        genres: tags_with_count(&root, "genres"),
        tags: tags_with_count(&root, "tags"),
        urls,
    }
}

/// Marker strings that describe the candidate entity's version, in the order
/// they are most decisive: the recording's own disambiguation, the release
/// group's secondary types (Live / DJ-mix / Remix), and the release title.
fn candidate_extra<'a>(candidate: &'a Candidate, release: Option<&'a Release>, group: Option<&'a ReleaseGroup>) -> Vec<&'a str> {
    let mut extra = Vec::new();
    if let Some(disambiguation) = candidate.disambiguation.as_deref() {
        extra.push(disambiguation);
    }
    if let Some(release) = release {
        // Container title AND the title this release gives the track itself:
        // `RMXS-2 (instrumentals)` is container wording, `Grip (Instrumental)`
        // would be per-track wording.
        extra.push(release.title.as_str());
        if let Some(track_title) = release.track_title.as_deref() {
            extra.push(track_title);
        }
        for kind in &release.secondary_types {
            if let Some(marker) = version::secondary_type_marker(kind) {
                extra.push(marker);
            }
        }
    }
    if let Some(group) = group {
        extra.push(group.title.as_str());
        for kind in &group.secondary_types {
            if let Some(marker) = version::secondary_type_marker(kind) {
                extra.push(marker);
            }
        }
    }
    extra
}

/// Best representative release: official, not a live/DJ-mix container, dated,
/// and (when the search found it) a release whose track title matches.
fn representative<'a>(candidate: &'a Candidate) -> Option<&'a Release> {
    let mut scored: Vec<(i32, &Release)> = candidate
        .releases
        .iter()
        .filter(|r| !r.id.is_empty())
        .map(|r| {
            let mut score = 0;
            if r.status.as_deref() == Some("Official") {
                score += 2;
            }
            if r.date.is_some() {
                score += 1;
            }
            if matches!(r.primary_type.as_deref(), Some("Album") | Some("Single") | Some("EP")) {
                score += 1;
            }
            if r.track_title.as_deref().is_some_and(|t| version::titles_match(&candidate.title, t) != version::TitleMatch::None) {
                score += 1;
            }
            for kind in &r.secondary_types {
                match kind.as_str() {
                    "Live" | "DJ-mix" | "Mixtape/Street" | "Demo" => score -= 3,
                    "Compilation" | "Remix" => score -= 1,
                    _ => {}
                }
            }
            (score, r)
        })
        .collect();
    // Deterministic: highest score, then earliest date, then lowest id.
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.date.cmp(&b.1.date)).then(a.1.id.cmp(&b.1.id)));
    scored.first().map(|(_, r)| *r)
}

/// Candidate ranking. Same title+artist is the entry condition; version and
/// duration decide the rest. Deterministic tie-break on the recording id.
fn rank(candidate: &Candidate, track: &Track, release: Option<&Release>) -> (i32, Comparison) {
    let comparison = version::compare(
        &track.title,
        &track.artist,
        track.album.as_deref(),
        track.duration_ms,
        &candidate.title,
        &candidate.artist,
        candidate.length_ms,
        &candidate_extra(candidate, release, None),
    );
    let mut score = 0;
    score += match comparison.title_match {
        version::TitleMatch::Exact => 4,
        version::TitleMatch::Base => 3,
        version::TitleMatch::None => -8,
    };
    if comparison.artist_match {
        score += 3;
    } else {
        score -= 6;
    }
    score += match comparison.duration_verdict {
        version::DurationVerdict::WithinTolerance => 3,
        version::DurationVerdict::UnknownLength => 1,
        version::DurationVerdict::OutsideTolerance => 0,
    };
    if comparison.version_verdict == VersionVerdict::SameVersion {
        score += 3;
    } else {
        score -= 2;
    }
    if let Some(mb_score) = candidate.score {
        score += (mb_score / 50.0).floor().min(2.0) as i32;
    }
    if candidate.releases.iter().any(|r| matches!(r.primary_type.as_deref(), Some("Album") | Some("Single") | Some("EP"))) {
        score += 1;
    }
    (score, comparison)
}

#[derive(Debug, Clone)]
pub struct Resolution {
    pub status: Status,
    pub status_reason: String,
    pub facts: TrackFacts,
    pub candidate_score: i32,
}

/// Decide what the MusicBrainz search says about one file's own metadata.
pub fn resolve(candidates: &[Candidate], track: &Track, group: Option<&ReleaseGroup>) -> Resolution {
    let mut ranked: Vec<(i32, &Candidate, Option<&Release>, Comparison)> = candidates
        .iter()
        .map(|candidate| {
            let release = representative(candidate);
            let (score, comparison) = rank(candidate, track, release);
            (score, candidate, release, comparison)
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
    let Some((score, candidate, release, comparison)) = ranked.first().cloned() else {
        return Resolution {
            status: Status::NotFound,
            status_reason: "musicbrainz_recording_search_returned_no_candidate".into(),
            facts: TrackFacts { query: track.clone(), comparison: None, ..TrackFacts::default() },
            candidate_score: 0,
        };
    };
    let mut comparison = comparison;
    if let Some(group) = group {
        // Release-group markers were not known during ranking; fold them in now
        // so the recorded verdict and the final status cannot disagree.
        let extra = candidate_extra(candidate, release, Some(group));
        let refined = version::compare(&track.title, &track.artist, track.album.as_deref(), track.duration_ms, &candidate.title, &candidate.artist, candidate.length_ms, &extra);
        comparison.only_in_candidate = refined.only_in_candidate.clone();
        comparison.only_in_file = refined.only_in_file.clone();
        comparison.version_verdict = refined.version_verdict;
    }
    let matched = comparison.title_match != version::TitleMatch::None && comparison.artist_match;
    let (status, reason) = if !matched {
        (Status::NotFound, "no_candidate_with_matching_title_and_artist".to_string())
    } else if comparison.version_verdict == VersionVerdict::DifferentVersion {
        let detail = if !comparison.only_in_candidate.is_empty() { comparison.only_in_candidate.join(",") } else { comparison.only_in_file.join(",") };
        (Status::VersionMismatch, format!("version_marker_mismatch:{detail}"))
    } else if comparison.duration_verdict == version::DurationVerdict::OutsideTolerance {
        (Status::VersionMismatch, format!("duration_outside_tolerance:delta_ms={}", comparison.delta_ms.unwrap_or_default()))
    } else {
        (Status::Ok, "version_and_duration_agree".to_string())
    };
    Resolution {
        status,
        status_reason: reason,
        facts: TrackFacts {
            query: track.clone(),
            // Filled by the collector, which owns the request log.
            queries: Vec::new(),
            entity: "recording".into(),
            entity_id: Some(candidate.id.clone()),
            entity_url: Some(recording_url(&candidate.id)),
            matched_title: Some(candidate.title.clone()),
            matched_artist: Some(candidate.artist.clone()),
            length_ms: candidate.length_ms,
            first_release_date: candidate.first_release_date.clone(),
            disambiguation: candidate.disambiguation.clone(),
            mb_score: candidate.score,
            release: release.map(|r| ReleaseFacts {
                id: r.id.clone(),
                url: release_url(&r.id),
                title: r.title.clone(),
                date: r.date.clone(),
                status: r.status.clone(),
                country: r.country.clone(),
                primary_type: r.primary_type.clone(),
                secondary_types: r.secondary_types.clone(),
                release_group_id: r.release_group_id.clone(),
                release_group_url: r.release_group_id.as_deref().map(release_group_page_url),
                track_title: r.track_title.clone(),
                track_number: r.track_number.clone(),
                track_length_ms: r.track_length_ms,
            }),
            candidate_count: candidates.len(),
            comparison: Some(comparison),
        },
        candidate_score: score,
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ReleaseFacts {
    pub id: String,
    pub url: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_type: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub secondary_types: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_group_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_length_ms: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn track(title: &str, artist: &str, ms: i64) -> Track {
        Track { id: "t".into(), title: title.into(), artist: artist.into(), album: None, duration_ms: ms }
    }
    const SEARCH: &str = r#"{"count":2,"recordings":[
      {"id":"rec-original","score":96,"title":"Clump","length":285800,"first-release-date":"2025-04-25",
       "artist-credit":[{"name":"Batu","artist":{"id":"a1","name":"Batu"}}],
       "releases":[{"id":"rel-1","title":"Question Mark","status":"Official","date":"2025-04-25","country":"XW",
         "release-group":{"id":"rg-1","primary-type":"EP","secondary-types":[]},
         "media":[{"format":"Digital Media","track":[{"id":"tr-1","number":"3","title":"Clump","length":285800}]}]}]},
      {"id":"rec-live","score":88,"title":"Clump (Live Session)","length":412000,"disambiguation":"live, 2025-08-01: Fabric",
       "artist-credit":[{"name":"Batu","artist":{"id":"a1","name":"Batu"}}],
       "releases":[{"id":"rel-2","title":"Live at Fabric","status":"Official","date":"2025-09-01",
         "release-group":{"id":"rg-2","primary-type":"Album","secondary-types":["Live"]},
         "media":[{"track":[{"id":"tr-2","number":"4","title":"Clump (Live Session)","length":412000}]}]}]}]}"#;
    #[test]
    fn urls_are_public_api_and_query_is_encoded() {
        assert_eq!(search_url("Clump", "Batu", 8), "https://musicbrainz.org/ws/2/recording/?query=recording%3A%22Clump%22%20AND%20artist%3A%22Batu%22&fmt=json&limit=8");
        assert!(search_url("Say \"Hi\"", "A\\B", 8).contains("%5C%5C"), "backslash must be escaped inside the lucene phrase");
        assert_eq!(recording_url("x"), "https://musicbrainz.org/recording/x");
        assert!(release_group_url("x").contains("inc=genres%2Btags%2Burl-rels"));
    }
    #[test]
    fn search_reply_parses_entities_tracks_and_types() {
        let candidates = parse_search(SEARCH);
        assert_eq!(candidates.len(), 2);
        let original = &candidates[0];
        assert_eq!(original.id, "rec-original");
        assert_eq!(original.artist, "Batu");
        assert_eq!(original.length_ms, Some(285_800));
        assert_eq!(original.releases[0].release_group_id.as_deref(), Some("rg-1"));
        assert_eq!(original.releases[0].track_length_ms, Some(285_800));
        assert_eq!(original.releases[0].track_number.as_deref(), Some("3"));
        assert_eq!(candidates[1].releases[0].secondary_types, vec!["Live".to_string()]);
        assert!(parse_search("not json").is_empty());
        assert!(parse_search("{}").is_empty());
    }
    #[test]
    fn malformed_bodies_never_panic() {
        assert!(parse_search(r#"{"recordings":[{"title":5},{"id":"x"}]}"#).is_empty());
        let group = parse_release_group(r#"{"genres":[{"name":"techno","count":2},{}],"relations":[{"type":"discogs","url":{"resource":"https://www.discogs.com/release/1"}},{"type":"x"}]}"#, "rg");
        assert_eq!(group.genres.len(), 1);
        assert_eq!(group.urls.len(), 1);
        assert_eq!(group.urls[0].0, "discogs");
    }
    #[test]
    fn the_original_is_chosen_over_a_live_take_of_the_same_song() {
        let candidates = parse_search(SEARCH);
        let resolution = resolve(&candidates, &track("Clump", "Batu", 285_800), None);
        assert_eq!(resolution.status, Status::Ok);
        assert_eq!(resolution.facts.entity_id.as_deref(), Some("rec-original"));
        assert_eq!(resolution.facts.release.as_ref().unwrap().id, "rel-1");
        assert_eq!(resolution.facts.release.as_ref().unwrap().release_group_id.as_deref(), Some("rg-1"));
    }
    #[test]
    fn a_live_only_search_result_is_a_version_mismatch_not_a_match() {
        let only_live = parse_search(SEARCH).into_iter().filter(|c| c.id == "rec-live").collect::<Vec<_>>();
        let resolution = resolve(&only_live, &track("Clump", "Batu", 285_800), None);
        assert_eq!(resolution.status, Status::VersionMismatch);
        assert!(resolution.status_reason.contains("version_marker_mismatch"));
        let comparison = resolution.facts.comparison.unwrap();
        assert!(comparison.only_in_candidate.contains(&"live".to_string()));
        assert_eq!(comparison.duration_verdict, version::DurationVerdict::OutsideTolerance);
    }
    #[test]
    fn a_matching_version_with_a_wrong_length_is_still_a_mismatch() {
        let mut candidates = parse_search(SEARCH);
        candidates.truncate(1);
        candidates[0].length_ms = Some(90_000);
        candidates[0].releases[0].track_length_ms = Some(90_000);
        let resolution = resolve(&candidates, &track("Clump", "Batu", 285_800), None);
        assert_eq!(resolution.status, Status::VersionMismatch);
        assert!(resolution.status_reason.starts_with("duration_outside_tolerance"));
    }
    #[test]
    fn unknown_world_is_not_found_and_short_titles_do_not_match_by_accident() {
        assert_eq!(resolve(&[], &track("Clump", "Batu", 285_800), None).status, Status::NotFound);
        let wrong_artist = parse_search(SEARCH).into_iter().filter(|c| c.id == "rec-original").collect::<Vec<_>>();
        assert_eq!(resolve(&wrong_artist, &track("Clump", "Nobody At All", 285_800), None).status, Status::NotFound);
        assert_eq!(resolve(&wrong_artist, &track("Fully Different Song", "Batu", 285_800), None).status, Status::NotFound);
    }
    #[test]
    fn release_group_markers_refine_the_verdict_and_keep_it_consistent() {
        let candidates = parse_search(SEARCH).into_iter().filter(|c| c.id == "rec-live").collect::<Vec<_>>();
        // The file itself is the live take: markers agree, so the *only* fault
        // left is the length, which is still a mismatch.
        let resolution = resolve(&candidates, &track("Clump (Live Session)", "Batu", 285_800), None);
        assert_eq!(resolution.status, Status::VersionMismatch);
        assert!(resolution.status_reason.starts_with("duration_outside_tolerance"));
        let group = parse_release_group(r#"{"id":"rg-2","title":"Live at Fabric","secondary-types":["Live"],"genres":[],"tags":[]}"#, "rg-2");
        let resolution = resolve(&candidates, &track("Clump", "Batu", 412_000), Some(&group));
        assert_eq!(resolution.status, Status::VersionMismatch);
        assert!(resolution.status_reason.contains("live"));
        assert_eq!(resolution.facts.comparison.unwrap().duration_verdict, version::DurationVerdict::WithinTolerance);
    }
}
