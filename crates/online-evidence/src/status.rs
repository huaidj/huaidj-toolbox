// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! The status vocabulary of one track's online evidence. These are the only
//! values a track may carry; every one of them is reached by a measured reply or
//! a measured failure, never by a guess. `blocked` exists next to `bot_wall`
//! because Beatport answers a plain 403 while Bandcamp answers 200 with a
//! Cloudflare challenge page — different machines, different evidence.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Base value for struct-update construction; every real outcome is set
    /// explicitly by the collector.
    #[default]
    NotFound,
    Ok,
    VersionMismatch,
    RateLimited,
    NetworkUnavailable,
    BotWall,
    Blocked,
    NotConfigured,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::NotFound => "not_found",
            Status::VersionMismatch => "version_mismatch",
            Status::RateLimited => "rate_limited",
            Status::NetworkUnavailable => "network_unavailable",
            Status::BotWall => "bot_wall",
            Status::Blocked => "blocked",
            Status::NotConfigured => "not_configured",
        }
    }
    /// True when the status says "the answer is usable as online evidence".
    pub fn is_usable(&self) -> bool {
        matches!(self, Status::Ok)
    }
    /// True when the failure is environmental and worth retrying later.
    pub fn is_transient(&self) -> bool {
        matches!(self, Status::RateLimited | Status::NetworkUnavailable)
    }
}

/// Map an HTTP status to the collector's vocabulary. `provider` only decides
/// the 403 wording: Bandcamp answers its challenge with 200 (detected from the
/// body, see `walls`), Beatport refuses outright, and the two APIs use 403 for
/// policy refusals.
pub fn from_http(provider: &str, http: u32) -> Status {
    match http {
        200..=299 => Status::Ok,
        404 | 410 => Status::NotFound,
        429 | 503 => Status::RateLimited,
        401 | 407 => Status::NotConfigured,
        403 => match provider {
            "beatport" => Status::Blocked,
            _ => Status::BotWall,
        },
        _ => Status::NetworkUnavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_status_has_a_stable_snake_case_name() {
        let all = [Status::Ok, Status::NotFound, Status::VersionMismatch, Status::RateLimited, Status::NetworkUnavailable, Status::BotWall, Status::Blocked, Status::NotConfigured];
        for status in all {
            let name = status.as_str();
            assert!(!name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
            assert_eq!(serde_json::to_string(&status).unwrap(), format!("\"{name}\""));
        }
        assert!(Status::Ok.is_usable() && !Status::NotFound.is_usable());
        assert!(Status::RateLimited.is_transient() && !Status::BotWall.is_transient());
    }
    #[test]
    fn http_mapping_is_status_driven_and_provider_aware_for_403() {
        assert_eq!(from_http("musicbrainz", 200), Status::Ok);
        assert_eq!(from_http("musicbrainz", 404), Status::NotFound);
        assert_eq!(from_http("musicbrainz", 429), Status::RateLimited);
        assert_eq!(from_http("musicbrainz", 503), Status::RateLimited);
        assert_eq!(from_http("musicbrainz", 403), Status::BotWall);
        assert_eq!(from_http("beatport", 403), Status::Blocked);
        assert_eq!(from_http("bandcamp", 403), Status::BotWall);
        assert_eq!(from_http("discogs", 401), Status::NotConfigured);
        assert_eq!(from_http("discogs", 500), Status::NetworkUnavailable);
        assert_eq!(from_http("discogs", 302), Status::NetworkUnavailable);
    }
}
