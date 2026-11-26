// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! Online evidence provider: title/artist/album/duration_ms in, evidence out.
//!
//! - **MusicBrainz** (no key, 1 req/s) resolves the entity, verifies the version
//!   (original / Live / Remix / Edit / Remaster must not be mixed) and checks
//!   the length; it is also where entity ids and URLs come from.
//! - **Discogs** (optional token sent as an `Authorization` header, never in a
//!   URL, a cache key or a log line) contributes the `style` vocabulary that the
//!   Discogs-400 taxonomy was built from. Measured 2026-10-14: the public API
//!   answers without a token from this host; a token only raises the allowance.
//! - **Bandcamp** and **Beatport** are probed once per run and reported as
//!   measured (`bot_wall` / `blocked`). No bypass, no proxy change, no spoofed
//!   identity, no retry storm: a wall is a fact, not an obstacle to defeat.
//!
//! Two documents come out of a run:
//! - `evidence.json` — `mixtape.style-evidence.v1`, the exact shape
//!   `HuaiDJStyle <request.json> <report.json> [evidence.json]` already consumes.
//!   Only genuinely fetched tags are forwarded, under the channel token the
//!   consumer's own `ONLINE_SOURCES` whitelist accepts.
//! - `evidence-full.json` — `mixtape.online-evidence.v1`, this component's own
//!   record: per-track status, matched entity ids/URLs, title/artist/duration
//!   comparison, raw tags with their true source, mapped Discogs-400 candidates,
//!   the request log and the online disclosure.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub mod bridge;
pub mod cache;
pub mod client;
pub mod discogs;
pub mod musicbrainz;
pub mod rate;
pub mod status;
pub mod transport;
pub mod version;
pub mod walls;

use crate::client::{Client, Fetch};
use crate::status::Status;

pub const REQUEST_SCHEMA: &str = "mixtape.online-evidence-request.v1";
/// The consumer contract (`huaidj-style-classifier`), byte-compatible.
pub const EVIDENCE_SCHEMA: &str = "mixtape.style-evidence.v1";
/// This component's own, richer record.
pub const PROVENANCE_SCHEMA: &str = "mixtape.online-evidence.v1";
pub const DEFAULT_USER_AGENT: &str = "MixtapeOnlineEvidence/0.1.0 (personal local library tagging; +https://github.com/badDJ/mixtape)";
pub const DEFAULT_TIMEOUT_MS: u32 = 20_000;
pub const DEFAULT_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const PROBE_MAX_BYTES: usize = 256 * 1024;
/// How many tags one track may forward. Enough for `Electronic / Techno /
/// Minimal`-style rows, small enough that the consumer's ranked list stays legible.
pub const MAX_FORWARDED_TAGS: usize = 6;
pub const MAX_MUSICBRAINZ_TAGS: usize = 4;

pub fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// One track as this collector sees it: metadata only, never audio.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub album: Option<String>,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema: String,
    #[serde(default)]
    pub note: Option<String>,
    /// Explicit approval for the online lookups (plan §09 O2: purpose, data and
    /// recipient are disclosed first; without approval the run stays local).
    #[serde(default)]
    pub approve_online: bool,
    #[serde(default)]
    pub user_agent: Option<String>,
    #[serde(default)]
    pub cache_dir: Option<PathBuf>,
    #[serde(default)]
    pub discogs_token_env: Option<String>,
    #[serde(default)]
    pub discogs_require_token: bool,
    /// Compatibility escape hatch. MusicBrainz genres can only reach the
    /// consumer's evidence file if its `ONLINE_SOURCES` whitelist names the
    /// channel; set this to relabel them **explicitly** (the relabelling is then
    /// recorded in every affected track's note and in the full record). Leave it
    /// unset and MusicBrainz tags stay in the full record only.
    #[serde(default)]
    pub forward_musicbrainz_tags_as: Option<String>,
    #[serde(default)]
    pub probe_blocked_sites: Option<bool>,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub approve_online: bool,
    pub cache_dir: PathBuf,
    pub user_agent: String,
    pub timeout_ms: u32,
    pub max_bytes: usize,
    pub max_attempts: u32,
    pub min_interval_ms: u64,
    pub probe_blocked_sites: bool,
    /// When true, Discogs is not consulted at all without a token and reports
    /// `not_configured` instead of using the public unauthenticated endpoint.
    pub discogs_require_token: bool,
    pub forward_musicbrainz_tags_as: Option<String>,
}

impl Options {
    /// Default cache root: `%LOCALAPPDATA%\Mixtape\online-evidence-cache`.
    pub fn default_cache_dir() -> PathBuf {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Mixtape").join("online-evidence-cache")
    }
    pub fn from_request(request: &Request, cache_override: Option<PathBuf>, approve_override: bool) -> Options {
        Options {
            approve_online: request.approve_online || approve_override,
            cache_dir: cache_override.or_else(|| request.cache_dir.clone()).unwrap_or_else(Options::default_cache_dir),
            user_agent: request.user_agent.clone().unwrap_or_else(|| DEFAULT_USER_AGENT.to_string()),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            max_bytes: DEFAULT_MAX_BYTES,
            max_attempts: rate::MAX_ATTEMPTS,
            min_interval_ms: rate::MUSICBRAINZ_MIN_INTERVAL_MS,
            probe_blocked_sites: request.probe_blocked_sites.unwrap_or(true),
            discogs_require_token: request.discogs_require_token,
            forward_musicbrainz_tags_as: request.forward_musicbrainz_tags_as.clone(),
        }
    }
}

/// What a run sends, to whom, and why — printed before the first request and
/// stored in the full record (plan §09 O2: 说明目的、数据和接收方).
pub fn disclosure(request: &Request, options: &Options) -> Value {
    json!({
        "purpose": "核对本地曲库里曲目的标题/艺人/专辑/时长，取得权威站的风格标签，供 HuaiDJStyle 三源裁决使用（只写建议，不写数据库）。",
        "data_sent": "仅曲目文本元数据：标题、艺人、专辑名、时长毫秒。不上传音频、不发送文件路径、不发送用户备注或数据库内容。",
        "recipients": ["musicbrainz.org（实体与版本/时长核对，开放 API，无需密钥）", "api.discogs.com（风格标签；可选 token，用 Authorization 头，不落日志）", "bandcamp.com / www.beatport.com（仅各一次可达性探测，如实记录）"],
        "audio_uploaded": false,
        "paths_sent": false,
        "user_notes_sent": false,
        "user_agent": options.user_agent,
        "rate_limit": {"per_host_min_interval_ms": options.min_interval_ms, "max_attempts_per_request": options.max_attempts},
        "cache": {"dir": options.cache_dir.to_string_lossy(), "positive_ttl_seconds": cache::TTL_POSITIVE, "not_found_ttl_seconds": cache::TTL_NOT_FOUND, "throttled_ttl_seconds": cache::TTL_THROTTLED, "refused_ttl_seconds": cache::TTL_REFUSED},
        "approval": if options.approve_online {"approved"} else {"missing_local_only"},
        "request_note": request.note,
    })
}

/// One MusicBrainz recording-search attempt, kept so the entity's provenance is
/// auditable (which phrase produced it, literal or base title, and how many
/// candidates came back).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryAttempt {
    pub phrase: String,
    pub url: String,
    pub result_count: usize,
    pub cached: bool,
    pub used: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrackFacts {
    pub query: Track,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queries: Vec<QueryAttempt>,
    /// `recording` when a MusicBrainz entity was resolved.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_release_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disambiguation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mb_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<musicbrainz::ReleaseFacts>,
    #[serde(default)]
    pub candidate_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<version::Comparison>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReleaseGroupFacts {
    pub id: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_release_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_type: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secondary_types: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub urls: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiscogsFacts {
    pub release_id: u64,
    pub api_url: String,
    pub page_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<String>,
    pub found_by: String,
    pub year_agreement: bool,
    pub tracklist_title_match: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracklist_position: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracklist_duration_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracklist_duration_verdict: Option<version::DurationVerdict>,
    pub tag_score: f64,
}

/// One raw tag with everything needed to audit it: where it came from, what it
/// maps to in the official Discogs-400 vocabulary, and whether it was forwarded.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TagRecord {
    pub tag: String,
    /// True source of the tag: `discogs`, `musicbrainz` (never a relabelled one).
    pub source: String,
    pub origin: String,
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coarse_display: Option<String>,
    /// `generic` (no style information), `unmatched` (no official class),
    /// `mapped` (an official class was found).
    pub mapping: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ForwardedTag {
    pub tag: String,
    pub source: String,
    pub score: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrackOutcome {
    pub id: String,
    pub status: Status,
    pub status_reason: String,
    pub musicbrainz_status: String,
    pub discogs_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub musicbrainz_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discogs_reason: Option<String>,
    pub facts: TrackFacts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_group: Option<ReleaseGroupFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discogs: Option<DiscogsFacts>,
    #[serde(default)]
    pub tags: Vec<TagRecord>,
    #[serde(default)]
    pub forwarded: Vec<ForwardedTag>,
    #[serde(default)]
    pub unmatched_tags: Vec<String>,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bundle {
    pub consumer: Value,
    pub provenance: Value,
}

/// Result of one provider interaction, classified into the status vocabulary.
fn body_of(fetch: &Fetch, provider: &str) -> std::result::Result<String, (Status, String)> {
    match fetch.http_status {
        Some(http) => {
            let status = status::from_http(provider, http);
            if status == Status::Ok {
                Ok(fetch.body.clone().unwrap_or_default())
            } else {
                Err((status, format!("http_status={http}")))
            }
        }
        None => match &fetch.disabled {
            Some(reason) => Err((Status::NetworkUnavailable, reason.clone())),
            None => Err((Status::NetworkUnavailable, format!("transport_failure={}", fetch.failure.map(|f| f.as_str()).unwrap_or("unknown")))),
        },
    }
}

/// The consumer's evidence channel whitelist, read from the consumer itself so
/// this crate cannot drift from it.
pub fn consumer_channels() -> &'static [&'static str] {
    huaidj_style_classifier::decision::ONLINE_SOURCES
}

/// The channel this collector may forward MusicBrainz tags *under their own
/// name*, if the consumer's whitelist ever learns that name.
pub fn musicbrainz_channel() -> Option<&'static str> {
    consumer_channels().iter().copied().find(|name| *name == musicbrainz::PROVIDER)
}

fn dedup_ordered(items: &[String], limit: usize) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        let key = version::fold(item);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        out.push(item.trim().to_string());
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn describe_tag(tax: &huaidj_style_classifier::taxonomy::Taxonomy, tag: &str, source: &str, origin: &str, score: f64) -> TagRecord {
    let (class_name, family, coarse, mapping) = if tax.is_uninformative(tag) {
        (None, None, None, "generic")
    } else {
        match tax.match_any(tag) {
            Some(entry) => (
                Some(entry.name.clone()),
                Some(entry.family.clone()),
                Some(huaidj_style_classifier::taxonomy::coarse_display(&entry.name).to_string()),
                "mapped",
            ),
            None => (None, None, None, "unmatched"),
        }
    };
    TagRecord { tag: tag.to_string(), source: source.to_string(), origin: origin.to_string(), score, class_name, family, coarse_display: coarse, mapping: mapping.to_string() }
}

struct Ctx<'a> {
    tax: &'a huaidj_style_classifier::taxonomy::Taxonomy,
    client: &'a mut Client,
    options: &'a Options,
    discogs: &'a discogs::Config,
    now: u64,
}

fn probe_sites(client: &mut Client, options: &Options, now: u64, probes: &mut Vec<walls::WallProbe>) {
    if !options.probe_blocked_sites {
        return;
    }
    let headers = [("Accept".to_string(), "text/html".to_string())];
    let bc_url = "https://bandcamp.com/search?q=techno".to_string();
    let bc = client.fetch_once("bandcamp", "reachability_probe", &bc_url, &headers, now, PROBE_MAX_BYTES);
    let (status, evidence) = walls::bandcamp_status(bc.http_status, bc.body.as_deref().unwrap_or(""));
    probes.push(walls::WallProbe {
        transport_failure: bc.failure_detail.clone(),
        site: "bandcamp",
        url: bc_url,
        status,
        http_status: bc.http_status,
        bytes: bc.body.as_ref().map(String::len).unwrap_or(0),
        body_sha256: bc.body.as_deref().map(|b| cache::sha256_hex(b.as_bytes())),
        page_title: bc.body.as_deref().and_then(walls::html_title),
        evidence,
    });
    let bp_url = "https://www.beatport.com/search?q=techno".to_string();
    let bp = client.fetch_once("beatport", "reachability_probe", &bp_url, &headers, now, PROBE_MAX_BYTES);
    let (status, evidence) = walls::beatport_status(bp.http_status, bp.body.as_deref().unwrap_or(""));
    probes.push(walls::WallProbe {
        transport_failure: bp.failure_detail.clone(),
        site: "beatport",
        url: bp_url,
        status,
        http_status: bp.http_status,
        bytes: bp.body.as_ref().map(String::len).unwrap_or(0),
        body_sha256: bp.body.as_deref().map(|b| cache::sha256_hex(b.as_bytes())),
        page_title: bp.body.as_deref().and_then(walls::html_title),
        evidence,
    });
}

fn collect_track(track: &Track, ctx: &mut Ctx) -> TrackOutcome {
    let mut outcome = TrackOutcome { id: track.id.clone(), musicbrainz_status: "not_checked".into(), discogs_status: "not_checked".into(), facts: TrackFacts { query: track.clone(), ..TrackFacts::default() }, ..TrackOutcome::default() };
    if track.title.trim().is_empty() || track.artist.trim().is_empty() || track.duration_ms <= 0 {
        outcome.status = Status::NotFound;
        outcome.status_reason = "incomplete_query_metadata_title_artist_duration_required".into();
        outcome.musicbrainz_status = "not_checked".into();
        outcome.note = format!("status=not_found; reason={}", outcome.status_reason);
        return outcome;
    }
    let client = &mut *ctx.client;
    client.set_track(Some(track.id.clone()));
    // Attempt 1: the literal file title. Attempt 2 (only when attempt 1 leaves
    // nothing to stand on): the bare title, because a file may carry
    // `(Instrumental)` / `(ft. X)` wording MusicBrainz does not repeat.
    let mut attempts: Vec<(String, String, Vec<musicbrainz::Candidate>, bool)> = Vec::new();
    let mut first_error = None;
    for (index, phrase) in [track.title.clone(), musicbrainz::base_title_query(&track.title, &track.artist).map(|(base, _)| base).unwrap_or_default()].into_iter().enumerate() {
        if index > 0 && (phrase.is_empty() || phrase == track.title) {
            continue;
        }
        let url = musicbrainz::search_url(&phrase, &track.artist, musicbrainz::SEARCH_LIMIT);
        let fetch = client.fetch(musicbrainz::PROVIDER, "recording_search", &url, &[], ctx.now);
        match body_of(&fetch, musicbrainz::PROVIDER) {
            Ok(body) => {
                let candidates = musicbrainz::parse_search(&body);
                let empty = candidates.is_empty();
                attempts.push((phrase, url, candidates, fetch.cached));
                if !empty {
                    break;
                }
            }
            Err((_status, reason)) => {
                first_error = Some(reason);
                break;
            }
        }
    }
    if attempts.is_empty() {
        let reason = first_error.unwrap_or_else(|| "musicbrainz_search_failed".into());
        outcome.status = Status::NetworkUnavailable;
        outcome.status_reason = format!("musicbrainz_search:{reason}");
        outcome.musicbrainz_status = Status::NetworkUnavailable.as_str().into();
        outcome.musicbrainz_reason = Some(reason);
        outcome.note = format!("status={}; reason={}", outcome.status.as_str(), outcome.status_reason);
        return outcome;
    }
    outcome.facts.queries = attempts.iter().map(|(phrase, url, candidates, cached)| QueryAttempt { phrase: phrase.clone(), url: url.clone(), result_count: candidates.len(), cached: *cached, used: false }).collect();
    let candidates = attempts.last().map(|(_, _, candidates, _)| candidates.clone()).unwrap_or_default();
    let mut resolution = musicbrainz::resolve(&candidates, track, None);
    if let Some(last) = outcome.facts.queries.last_mut() {
        last.used = true;
    }
    outcome.musicbrainz_status = resolution.status.as_str().into();
    outcome.musicbrainz_reason = Some(resolution.status_reason.clone());
    // Enrich with the release group (genres/tags/url-rels) when the entity has one.
    if let Some(group_id) = resolution.facts.release.as_ref().and_then(|r| r.release_group_id.clone()) {
        let url = musicbrainz::release_group_url(&group_id);
        let fetch = ctx.client.fetch(musicbrainz::PROVIDER, "release_group", &url, &[], ctx.now);
        if let Ok(group_body) = body_of(&fetch, musicbrainz::PROVIDER) {
            let group = musicbrainz::parse_release_group(&group_body, &group_id);
            if resolution.status == Status::Ok || resolution.status == Status::NotFound {
                resolution = musicbrainz::resolve(&candidates, track, Some(&group));
                outcome.musicbrainz_status = resolution.status.as_str().into();
                outcome.musicbrainz_reason = Some(resolution.status_reason.clone());
            }
            let mut facts = resolution.facts.clone();
            facts.queries = outcome.facts.queries.clone();
            outcome.facts = facts;
            outcome.release_group = Some(ReleaseGroupFacts {
                id: group.id.clone(),
                url: musicbrainz::release_group_page_url(&group.id),
                title: Some(group.title.clone()).filter(|t| !t.is_empty()),
                first_release_date: group.first_release_date.clone(),
                primary_type: group.primary_type.clone(),
                secondary_types: group.secondary_types.clone(),
                genres: group.genres.iter().map(|g| g.name.clone()).collect(),
                tags: group.tags.iter().map(|t| t.name.clone()).collect(),
                urls: group.urls.iter().map(|(kind, url)| format!("{kind}: {url}")).collect(),
            });
        }
    }
    // The query trail belongs to the collector, not to the resolver: keep it.
    let mut facts = resolution.facts.clone();
    facts.queries = outcome.facts.queries.clone();
    outcome.facts = facts;
    let mut tags: Vec<TagRecord> = Vec::new();
    if let Some(group) = &outcome.release_group {
        for name in dedup_ordered(&group.genres, MAX_MUSICBRAINZ_TAGS) {
            tags.push(describe_tag(ctx.tax, &name, musicbrainz::PROVIDER, "release_group.genres", 0.5));
        }
        for name in dedup_ordered(&group.tags, MAX_MUSICBRAINZ_TAGS) {
            // `inc=genres+tags` returns a name twice (the genre view and the tag
            // view of one community tag list): more than one record per name is
            // noise, so skip names already recorded from the genre view.
            if tags.iter().any(|existing| existing.source == musicbrainz::PROVIDER && version::fold(&existing.tag) == version::fold(&name)) {
                continue;
            }
            tags.push(describe_tag(ctx.tax, &name, musicbrainz::PROVIDER, "release_group.tags", 0.4));
        }
    }
    let mut forwarded: Vec<ForwardedTag> = Vec::new();
    let mut discogs_facts = None;
    let mut discogs_status = "not_checked".to_string();
    let mut discogs_reason = None;
    // A version that could not be verified stays un-forwarded: that is the whole
    // point of the version check, and the honest `version_mismatch`/`not_found`
    // status is more useful downstream than a tag from the wrong take.
    if resolution.status == Status::Ok {
        match ctx.discogs.unavailable_status() {
            Some((status, reason)) => {
                discogs_status = status.as_str().into();
                discogs_reason = Some(reason.into());
            }
            None => {
                let headers = ctx.discogs.headers();
                let year_hint = resolution.facts.first_release_date.as_deref().and_then(|d| d.get(..4)).and_then(|y| y.parse::<i32>().ok());
                let linked = outcome.release_group.as_ref().map(|g| g.urls.clone()).unwrap_or_default().iter().find_map(|u| u.strip_prefix("discogs: ").and_then(discogs::release_id_from_url));
                let mut release_id = linked;
                let mut found_by = if linked.is_some() { "musicbrainz_url_relation".to_string() } else { String::new() };
                let mut year_agreement = false;
                if release_id.is_none() {
                    let url = discogs::search_url(&track.artist, &track.title, discogs::SEARCH_PER_PAGE);
                    let fetch = ctx.client.fetch(discogs::PROVIDER, "database_search", &url, &headers, ctx.now);
                    match body_of(&fetch, discogs::PROVIDER) {
                        Ok(body) => {
                            let hits = discogs::parse_search(&body);
                            match discogs::select(&hits, &track.artist, year_hint) {
                                Some(selection) => {
                                    release_id = Some(selection.hit.id);
                                    found_by = "database_search".into();
                                    year_agreement = selection.year_agreement;
                                }
                                None => {
                                    discogs_status = Status::NotFound.as_str().into();
                                    discogs_reason = Some(format!("discogs_search_returned_{}_results_without_a_usable_release", hits.len()));
                                }
                            }
                        }
                        Err((status, reason)) => {
                            discogs_status = status.as_str().into();
                            discogs_reason = Some(reason);
                        }
                    }
                }
                if let Some(id) = release_id {
                    let url = discogs::release_url(id);
                    let fetch = ctx.client.fetch(discogs::PROVIDER, "release", &url, &headers, ctx.now);
                    match body_of(&fetch, discogs::PROVIDER) {
                        Ok(body) => match discogs::parse_release(&body) {
                            Some(release) => {
                                let check = discogs::check_tracklist(&release, &track.title, track.duration_ms);
                                let styles = dedup_ordered(&release.styles, MAX_FORWARDED_TAGS);
                                let score = discogs::tag_score(found_by == "musicbrainz_url_relation", year_agreement, &check);
                                // A release found by fuzzy search is evidence about
                                // THIS track only when something corroborates it: the
                                // MusicBrainz entity link, a year agreeing with the
                                // MusicBrainz first release date, or the track itself
                                // in the Discogs tracklist. Measured 2026-10-14: a
                                // 1916 record "matched" a 2021 album track, so without
                                // corroboration styles are recorded but never forwarded.
                                let corroborated = found_by == "musicbrainz_url_relation" || year_agreement || check.title_match;
                                for style in &styles {
                                    let origin = if corroborated { "release.styles" } else { "release.styles.uncorroborated" };
                                    tags.push(describe_tag(ctx.tax, style, discogs::PROVIDER, origin, score));
                                    if corroborated {
                                        forwarded.push(ForwardedTag { tag: style.clone(), source: discogs::PROVIDER.into(), score });
                                    }
                                }
                                discogs_status = if corroborated { Status::Ok } else { Status::NotFound }.as_str().into();
                                discogs_reason = Some(format!("styles={} tracklist_title_match={} duration_verdict={:?} corroborated={corroborated}", release.styles.len(), check.title_match, check.duration_verdict));
                                discogs_facts = Some(DiscogsFacts {
                                    release_id: release.id,
                                    api_url: discogs::release_url(release.id),
                                    page_url: discogs::release_page_url(release.id),
                                    title: Some(release.title.clone()).filter(|t| !t.is_empty()),
                                    year: release.year,
                                    genres: release.genres.clone(),
                                    labels: release.labels.clone(),
                                    formats: release.formats.clone(),
                                    found_by: found_by.clone(),
                                    year_agreement,
                                    tracklist_title_match: check.title_match,
                                    tracklist_position: check.position.clone(),
                                    tracklist_duration_ms: check.duration_ms,
                                    tracklist_duration_verdict: check.duration_verdict,
                                    tag_score: score,
                                });
                            }
                            None => {
                                discogs_status = Status::NotFound.as_str().into();
                                discogs_reason = Some("discogs_release_body_unparsable".into());
                            }
                        },
                        Err((status, reason)) => {
                            discogs_status = status.as_str().into();
                            discogs_reason = Some(reason);
                        }
                    }
                }
            }
        }
    } else {
        discogs_status = "not_checked".into();
        discogs_reason = Some("musicbrainz_version_or_entity_not_verified".into());
    }
    // MusicBrainz tags reach the consumer only when the consumer's whitelist
    // names the channel, or when the operator asked for an explicit relabelling.
    if forwarded.is_empty() {
        let mb_tags: Vec<(String, f64)> = tags.iter().filter(|t| t.source == musicbrainz::PROVIDER && t.mapping == "mapped").map(|t| (t.tag.clone(), t.score)).collect();
        if !mb_tags.is_empty() {
            let (channel, relabelled) = match musicbrainz_channel() {
                Some(channel) => (Some(channel.to_string()), false),
                None => (ctx.options.forward_musicbrainz_tags_as.clone().filter(|c| consumer_channels().contains(&c.as_str())), true),
            };
            if let Some(channel) = channel {
                for (tag, score) in mb_tags.into_iter().take(MAX_MUSICBRAINZ_TAGS) {
                    forwarded.push(ForwardedTag { tag, source: channel.clone(), score });
                }
                if relabelled {
                    discogs_reason = Some(format!("{}; musicbrainz_tags_relabelled_to={channel} by request", discogs_reason.unwrap_or_default()));
                }
            }
        }
    }
    outcome.tags = tags;
    outcome.unmatched_tags = outcome.tags.iter().filter(|t| t.mapping == "unmatched").map(|t| t.tag.clone()).collect();
    outcome.forwarded = forwarded;
    outcome.discogs = discogs_facts;
    outcome.discogs_status = discogs_status;
    outcome.discogs_reason = discogs_reason;
    let (status, reason) = if resolution.status != Status::Ok {
        (resolution.status, resolution.status_reason.clone())
    } else if !outcome.forwarded.is_empty() {
        (Status::Ok, "verified_version_with_forwarded_online_tags".to_string())
    } else if outcome.discogs_status == Status::Ok.as_str() {
        (Status::NotFound, "verified_version_but_no_usable_style_tags_on_any_source".to_string())
    } else if outcome.discogs_reason.as_deref().is_some_and(|reason| reason.contains("corroborated=false")) {
        (Status::NotFound, "discogs_release_found_but_not_corroborated_for_this_track".to_string())
    } else {
        let status = serde_json::from_value::<Status>(Value::String(outcome.discogs_status.clone())).unwrap_or(Status::NetworkUnavailable);
        (status, outcome.discogs_reason.clone().unwrap_or_else(|| "online_tags_unavailable".into()))
    };
    outcome.status = status;
    outcome.status_reason = reason;
    outcome.note = format!(
        "status={}; reason={}; musicbrainz={}({}); discogs={}",
        outcome.status.as_str(),
        outcome.status_reason,
        outcome.musicbrainz_status,
        outcome.musicbrainz_reason.as_deref().unwrap_or(""),
        outcome.discogs_status
    );
    outcome
}

/// Collect online evidence for every track and build both documents.
pub fn collect(request: &Request, options: &Options, emit: &dyn Fn(Value)) -> Result<Bundle> {
    ensure!(request.schema == REQUEST_SCHEMA, "request_schema");
    ensure!(!request.tracks.is_empty() && request.tracks.len() <= 10000, "request_track_count");
    let mut ids = std::collections::BTreeSet::new();
    for track in &request.tracks {
        ensure!(!track.id.trim().is_empty() && ids.insert(&track.id), "request_track_identity_or_duplicate");
    }
    let cache = cache::Cache::new(&options.cache_dir).map_err(anyhow::Error::msg)?;
    let mut client = Client::new(cache, options.user_agent.clone(), options.timeout_ms, options.max_bytes, options.max_attempts, options.min_interval_ms);
    if !options.approve_online {
        client.network_disabled = Some("online_approval_missing".into());
    }
    let tax = huaidj_style_classifier::taxonomy::Taxonomy::official()?;
    let discogs_config = discogs::Config::from_env(request.discogs_token_env.as_deref(), options.discogs_require_token);
    let now = now_unix();
    let mut probes: Vec<walls::WallProbe> = Vec::new();
    probe_sites(&mut client, options, now, &mut probes);
    let mut outcomes = Vec::new();
    for (index, track) in request.tracks.iter().enumerate() {
        emit(json!({"phase":"online_evidence","message":format!("正在核对在线证据：{} / {} 首",index+1,request.tracks.len()),"processed":index,"total":request.tracks.len(),"network_requests":client.network_requests,"cache_hits":client.cache_hits}));
        let mut ctx = Ctx { tax: &tax, client: &mut client, options, discogs: &discogs_config, now };
        outcomes.push(collect_track(track, &mut ctx));
    }
    client.set_track(None);
    let consumer = consumer_document(&outcomes, request, options)?;
    let provenance = provenance_document(&outcomes, request, options, &discogs_config, &probes, &client, now);
    Ok(Bundle { consumer, provenance })
}

fn consumer_document(outcomes: &[TrackOutcome], request: &Request, options: &Options) -> Result<Value> {
    let mut tracks = Vec::new();
    for outcome in outcomes {
        let usable = outcome.status.is_usable();
        tracks.push(json!({
            "id": outcome.id,
            "online_available": usable,
            "online": if usable { outcome.forwarded.iter().map(|t| json!({"tag":t.tag,"source":t.source,"score":t.score})).collect::<Vec<_>>() } else { Vec::new() },
            "note": outcome.note,
        }));
    }
    let note = format!(
        "由 HuaiDJEvidence 采集（{}）：MusicBrainz 负责实体、版本与时长的核对，Discogs 提供 style 标签；Bandcamp/Beatport 本次实测结果见同目录 evidence-full.json 的 sites/providers 字段。转发的每个标签都来自它自己的站点（source 即真实来源，绝无挂名）。musicbrainz 标签进入本文件的条件：消费者 ONLINE_SOURCES 白名单包含 musicbrainz（当前：{:?}）；本次{}使用显式转写通道。不上传音频、路径或备注；本组件不写任何数据库。request_note={}",
        PROVENANCE_SCHEMA,
        consumer_channels(),
        if options.forward_musicbrainz_tags_as.is_some() { "" } else { "未" },
        request.note.clone().unwrap_or_default()
    );
    Ok(json!({"schema": EVIDENCE_SCHEMA, "note": note, "tracks": tracks}))
}

fn provenance_document(outcomes: &[TrackOutcome], request: &Request, options: &Options, discogs_config: &discogs::Config, probes: &[walls::WallProbe], client: &Client, now: u64) -> Value {
    let sites: Vec<Value> = probes
        .iter()
        .map(|probe| {
            json!({
                "site": probe.site,
                "url": probe.url,
                "status": probe.status.as_str(),
                "http_status": probe.http_status,
                "bytes": probe.bytes,
                "page_title": probe.page_title,
                "body_sha256": probe.body_sha256,
                "transport_failure": probe.transport_failure,
                "client": "winhttp (system TLS, no cookie store, no proxy override, no identity spoofing)",
                "evidence": probe.evidence,
                "bypass_attempted": false,
                "note": "如实记录：不换代理、不伪装身份、不重试。未取得任何标签。"
            })
        })
        .collect();
    let providers = json!([
        {"name": musicbrainz::PROVIDER, "kind": "primary", "auth": "none", "roles": ["entity_resolution", "version_check", "duration_check", "genres_tags"], "min_interval_ms": options.min_interval_ms},
        {"name": discogs::PROVIDER, "kind": "tag_vocabulary", "auth": "optional_token", "token_state": discogs_config.token_state(), "token_env": discogs_config.token_env, "token_recorded": false, "roles": ["release_styles"], "min_interval_ms": options.min_interval_ms},
        {"name": "bandcamp", "kind": "preferred_by_policy_not_reachable", "auth": "none", "roles": [], "status": probes.iter().find(|p| p.site == "bandcamp").map(|p| p.status.as_str()).unwrap_or("not_probed")},
        {"name": "beatport", "kind": "not_reachable", "auth": "none", "roles": [], "status": probes.iter().find(|p| p.site == "beatport").map(|p| p.status.as_str()).unwrap_or("not_probed")}
    ]);
    let tracks: Vec<Value> = outcomes
        .iter()
        .map(|outcome| {
            let requests: Vec<Value> = client
                .log
                .iter()
                .filter(|entry| entry.track.as_deref() == Some(outcome.id.as_str()))
                .map(|entry| {
                    json!({"track":entry.track,"provider":entry.provider,"kind":entry.kind,"url":entry.url,"http_status":entry.http_status,"bytes":entry.bytes,"cached":entry.cached,"attempts":entry.attempts,"waited_ms":entry.waited_ms,"age_seconds":entry.age_seconds,"retry_after_seconds":entry.retry_after_seconds,"error":entry.error})
                })
                .collect();
            json!({
                "id": outcome.id,
                "status": outcome.status.as_str(),
                "status_reason": outcome.status_reason,
                "musicbrainz_status": outcome.musicbrainz_status,
                "musicbrainz_reason": outcome.musicbrainz_reason,
                "discogs_status": outcome.discogs_status,
                "discogs_reason": outcome.discogs_reason,
                "query": {"id":outcome.facts.query.id,"title":outcome.facts.query.title,"artist":outcome.facts.query.artist,"album":outcome.facts.query.album,"duration_ms":outcome.facts.query.duration_ms},
                "match": outcome.facts,
                "release_group": outcome.release_group,
                "discogs": outcome.discogs,
                "raw_tags": outcome.tags,
                "forwarded_to_consumer": outcome.forwarded,
                "unmatched_tags": outcome.unmatched_tags,
                "requests": requests,
                "note": outcome.note,
            })
        })
        .collect();
    json!({
        "schema": PROVENANCE_SCHEMA,
        "generated_unix": now,
        "collector": "HuaiDJEvidence (huaidj-online-evidence)",
        "request_note": request.note,
        "online_disclosure": disclosure(request, options),
        "policy": {
            "audio_uploaded": false,
            "paths_sent": false,
            "user_notes_sent": false,
            "blocked_sites_bypassed": false,
            "identity_spoofed": false,
            "retry_policy": {"max_attempts": options.max_attempts, "max_backoff_ms": rate::MAX_BACKOFF_MS, "max_retry_after_ms": rate::MAX_RETRY_AFTER_MS, "unbounded_retry": false},
            "cache": {"schema": cache::CACHE_SCHEMA, "dir": options.cache_dir.to_string_lossy(), "hash_checked_on_read": true, "token_in_key": false},
            "consumer_contract": {"schema": EVIDENCE_SCHEMA, "source_whitelist": consumer_channels(), "musicbrainz_forwarded_by_default": musicbrainz_channel().is_some()}
        },
        "providers": providers,
        "sites": sites,
        "totals": {
            "tracks": outcomes.len(),
            "ok": outcomes.iter().filter(|o| o.status == Status::Ok).count(),
            "version_mismatch": outcomes.iter().filter(|o| o.status == Status::VersionMismatch).count(),
            "not_found": outcomes.iter().filter(|o| o.status == Status::NotFound).count(),
            "other": outcomes.iter().filter(|o| !matches!(o.status, Status::Ok | Status::VersionMismatch | Status::NotFound)).count(),
            "network_requests": client.network_requests,
            "cache_hits": client.cache_hits,
            "forwarded_tags": outcomes.iter().map(|o| o.forwarded.len()).sum::<usize>(),
        },
        "requests": client.log.iter().map(|entry| json!({"provider":entry.provider,"kind":entry.kind,"url":entry.url,"http_status":entry.http_status,"bytes":entry.bytes,"cached":entry.cached,"attempts":entry.attempts,"waited_ms":entry.waited_ms,"age_seconds":entry.age_seconds,"retry_after_seconds":entry.retry_after_seconds,"error":entry.error})).collect::<Vec<_>>(),
        "tracks": tracks,
    })
}

/// Write one document as a new file (create_new, absolute local path, no links).
pub fn save_new(path: &Path, value: &Value) -> Result<()> {
    huaidj_identity_cover::source_index::local_absolute(path).map_err(anyhow::Error::msg)?;
    let parent = path.parent().context("output_parent")?;
    // The parent may not exist yet: create it, then re-check the whole chain.
    std::fs::create_dir_all(parent)?;
    huaidj_identity_cover::source_index::no_links(parent).map_err(anyhow::Error::msg)?;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    use std::io::Write;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(tracks: Vec<Track>) -> Request {
        Request { schema: REQUEST_SCHEMA.into(), note: Some("unit".into()), approve_online: false, user_agent: None, cache_dir: None, discogs_token_env: None, discogs_require_token: false, forward_musicbrainz_tags_as: None, probe_blocked_sites: Some(false), tracks }
    }
    fn track(id: &str, title: &str, artist: &str, ms: i64) -> Track {
        Track { id: id.into(), title: title.into(), artist: artist.into(), album: None, duration_ms: ms }
    }
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("huaidj-online-evidence-tests").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn options(dir: &Path) -> Options {
        Options { approve_online: false, cache_dir: dir.to_path_buf(), user_agent: "test/1".into(), timeout_ms: 500, max_bytes: 4096, max_attempts: 1, min_interval_ms: 0, probe_blocked_sites: false, discogs_require_token: false, forward_musicbrainz_tags_as: None }
    }
    #[test]
    fn an_unapproved_run_stays_local_and_still_produces_both_documents() {
        let dir = scratch("collect-offline");
        let req = request(vec![track("t1", "Clump", "Batu", 285_800), track("t2", "Nothing Here", "Nobody", 1_000)]);
        let bundle = collect(&req, &options(&dir), &|_| {}).unwrap();
        assert_eq!(bundle.consumer["schema"], EVIDENCE_SCHEMA);
        assert_eq!(bundle.provenance["schema"], PROVENANCE_SCHEMA);
        let tracks = bundle.consumer["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 2);
        for entry in tracks {
            assert_eq!(entry["online_available"], false);
            assert_eq!(entry["online"].as_array().unwrap().len(), 0);
            assert!(entry["note"].as_str().unwrap().contains("status="));
        }
        assert_eq!(bundle.provenance["totals"]["network_requests"], 0);
        assert_eq!(bundle.provenance["online_disclosure"]["audio_uploaded"], false);
        assert_eq!(bundle.provenance["online_disclosure"]["approval"], "missing_local_only");
        assert_eq!(bundle.provenance["tracks"][0]["status"], "network_unavailable");
        assert!(bundle.provenance["tracks"][0]["musicbrainz_reason"].as_str().unwrap().contains("online_approval_missing"));
        // write it and read it back with the consumer's own loader
        let path = dir.join("evidence.json");
        save_new(&path, &bundle.consumer).unwrap();
        let (_pin, evidence) = huaidj_style_classifier::load_evidence(&path).unwrap();
        assert_eq!(evidence.tracks.len(), 2);
        assert!(evidence.tracks.iter().all(|t| !t.online_available && t.online.is_empty()));
        // the same file may not be written twice
        assert!(save_new(&path, &bundle.consumer).is_err());
    }
    #[test]
    fn incomplete_metadata_is_not_queried_and_is_reported() {
        let dir = scratch("collect-incomplete");
        let req = request(vec![track("t1", "   ", "Batu", 285_800), track("t2", "Clump", "Batu", 0)]);
        let bundle = collect(&req, &options(&dir), &|_| {}).unwrap();
        for entry in bundle.provenance["tracks"].as_array().unwrap() {
            assert_eq!(entry["status"], "not_found");
            assert_eq!(entry["musicbrainz_status"], "not_checked");
            assert!(entry["status_reason"].as_str().unwrap().contains("incomplete_query_metadata"));
        }
        assert_eq!(bundle.provenance["totals"]["network_requests"], 0);
    }
    #[test]
    fn duplicate_and_bad_requests_are_refused() {
        let dir = scratch("collect-refuse");
        let mut req = request(vec![track("t1", "A", "B", 1)]);
        req.schema = "wrong".into();
        assert!(collect(&req, &options(&dir), &|_| {}).is_err());
        let req = request(vec![track("t1", "A", "B", 1), track("t1", "C", "D", 2)]);
        assert!(collect(&req, &options(&dir), &|_| {}).is_err());
        let req = request(vec![track("", "A", "B", 1)]);
        assert!(collect(&req, &options(&dir), &|_| {}).is_err());
        let req = request(vec![]);
        assert!(collect(&req, &options(&dir), &|_| {}).is_err());
    }
    #[test]
    fn the_consumer_whitelist_is_read_from_the_consumer_not_assumed() {
        let channels = consumer_channels();
        assert!(channels.contains(&"bandcamp") && channels.contains(&"discogs") && channels.contains(&"beatport"));
        // MusicBrainz is a channel since the provider landed upstream, so the
        // collector forwards MusicBrainz tags under their own name.
        assert_eq!(musicbrainz_channel(), channels.iter().copied().find(|c| *c == "musicbrainz"));
        assert_eq!(musicbrainz_channel(), Some("musicbrainz"));
    }
    #[test]
    fn a_forwarded_tag_is_always_a_channel_the_consumer_accepts() {
        let channels = consumer_channels();
        for channel in ["discogs", "bandcamp", "beatport", "musicbrainz"] {
            assert!(channels.contains(&channel));
        }
        // The optional relabelling escape hatch stays available for explicit
        // operator requests, but every forwarded tag still carries its true source.
        assert!(musicbrainz_channel().is_some());
    }
    #[test]
    fn tag_descriptions_map_or_stay_unmatched_without_inventing_a_class() {
        let tax = huaidj_style_classifier::taxonomy::Taxonomy::official().unwrap();
        let mapped = describe_tag(&tax, "Techno", "discogs", "release.styles", 0.8);
        assert_eq!(mapped.class_name.as_deref(), Some("Electronic---Techno"));
        assert_eq!(mapped.family.as_deref(), Some("Electronic"));
        assert_eq!(mapped.coarse_display.as_deref(), Some("Techno"));
        assert_eq!(mapped.mapping, "mapped");
        let generic = describe_tag(&tax, "vinyl", "discogs", "release.styles", 0.5);
        assert_eq!(generic.mapping, "generic");
        assert!(generic.class_name.is_none());
        let unmatched = describe_tag(&tax, "amapiano", "discogs", "release.styles", 0.5);
        assert_eq!(unmatched.mapping, "unmatched");
        assert!(unmatched.class_name.is_none(), "no class may be invented for an unmapped tag");
    }
    #[test]
    fn dedup_keeps_order_and_respects_the_cap() {
        let tags: Vec<String> = ["Techno", "techno", "House", "Trance", "", "Breaks"].iter().map(|s| s.to_string()).collect();
        assert_eq!(dedup_ordered(&tags, 6), vec!["Techno".to_string(), "House".to_string(), "Trance".to_string(), "Breaks".to_string()]);
        assert_eq!(dedup_ordered(&tags, 2).len(), 2);
        assert!(dedup_ordered(&[], 6).is_empty());
    }
    #[test]
    fn disclosure_states_purpose_data_and_recipients_without_paths() {
        let dir = scratch("disclosure");
        let req = request(vec![track("t1", "Clump", "Batu", 285_800)]);
        let value = disclosure(&req, &options(&dir));
        assert_eq!(value["audio_uploaded"], false);
        assert_eq!(value["paths_sent"], false);
        assert!(value["data_sent"].as_str().unwrap().contains("不上传音频"));
        assert!(value["recipients"].as_array().unwrap().len() >= 2);
        let text = value.to_string();
        assert!(!text.contains("t1"), "track ids are not part of the disclosure");
    }
}
