// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! Bandcamp and Beatport reachability, reported as measured. This module never
//! tries to get through: no proxy change, no user-agent spoofing, no cookie
//! replay, no retry storm. One request per site per run at most (cached for six
//! hours), and the reply is described in the evidence: HTTP status, byte count,
//! page title and body hash. Measured on this host 2026-10-14: Bandcamp answers
//! `200` with a Cloudflare `Client Challenge` interstitial, Beatport answers
//! `403`. Both therefore contribute **no** tags, by design.
use crate::status::Status;

pub struct WallProbe {
    pub site: &'static str,
    pub url: String,
    pub status: Status,
    pub http_status: Option<u32>,
    pub bytes: usize,
    pub body_sha256: Option<String>,
    pub page_title: Option<String>,
    /// WinHTTP failure text when the probe produced no reply at all.
    pub transport_failure: Option<String>,
    pub evidence: String,
}

/// The HTML `<title>`, used to tell an interstitial apart from a real page.
pub fn html_title(body: &str) -> Option<String> {
    let lowered = body.to_ascii_lowercase();
    let start = lowered.find("<title")?;
    let open_end = lowered[start..].find('>')? + start + 1;
    let end = lowered[open_end..].find("</title>")? + open_end;
    let title = body[open_end..end].split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        None
    } else {
        Some(title)
    }
}

/// Classify a Bandcamp search reply. A `Client Challenge` interstitial arrives
/// as HTTP 200, so the status code alone is not enough evidence.
pub fn bandcamp_status(http: Option<u32>, body: &str) -> (Status, String) {
    let title = html_title(body).unwrap_or_default();
    let lowered_title = title.to_ascii_lowercase();
    match http {
        None => (Status::NetworkUnavailable, "transport_failure".into()),
        Some(code) if (200..300).contains(&code) => {
            let challenge = lowered_title.contains("client challenge") || lowered_title.contains("just a moment") || body.contains("challenge-platform") || body.contains("cf-challenge");
            if challenge {
                (Status::BotWall, format!("cloudflare_bot_wall_page_title={title:?}"))
            } else if body.len() < 2048 {
                (Status::BotWall, format!("implausibly_small_page_bytes={} title={title:?}", body.len()))
            } else {
                (Status::Ok, format!("search_page_received_bytes={} title={title:?}", body.len()))
            }
        }
        Some(code) => (crate::status::from_http("bandcamp", code), format!("http_status={code} title={title:?}")),
    }
}

/// Classify a Beatport search reply: a plain 403 from the edge, no HTML wall.
pub fn beatport_status(http: Option<u32>, body: &str) -> (Status, String) {
    let title = html_title(body).unwrap_or_default();
    match http {
        None => (Status::NetworkUnavailable, "transport_failure".into()),
        Some(code) => (crate::status::from_http("beatport", code), format!("http_status={code} bytes={} title={title:?}", body.len())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CHALLENGE: &str = "<!DOCTYPE html><html lang=\"en\"><head><title>Client Challenge</title></head><body><div id=\"challenge-platform\"></div></body></html>";
    #[test]
    fn title_extraction_is_bounded_and_case_insensitive() {
        assert_eq!(html_title(CHALLENGE).as_deref(), Some("Client Challenge"));
        assert_eq!(html_title("<HTML><TITLE>  Hi   there </TITLE></HTML>").as_deref(), Some("Hi there"));
        assert_eq!(html_title("no title here"), None);
        assert_eq!(html_title("<title></title>"), None);
    }
    #[test]
    fn bandcamp_200_with_a_challenge_is_a_bot_wall_not_a_success() {
        let (status, evidence) = bandcamp_status(Some(200), CHALLENGE);
        assert_eq!(status, Status::BotWall);
        assert!(evidence.contains("Client Challenge"), "{evidence}");
        let (status, _) = bandcamp_status(Some(403), "denied");
        assert_eq!(status, Status::BotWall);
        let (status, evidence) = bandcamp_status(Some(200), &format!("<html><title>q — Bandcamp</title>{}</html>", "x".repeat(4096)));
        assert_eq!(status, Status::Ok);
        assert!(evidence.contains("bytes="));
        let (status, evidence) = bandcamp_status(Some(200), "<html><body>tiny</body></html>");
        assert_eq!(status, Status::BotWall);
        assert!(evidence.contains("implausibly_small_page"));
        assert_eq!(bandcamp_status(None, "").0, Status::NetworkUnavailable);
    }
    #[test]
    fn beatport_403_is_reported_as_blocked_with_the_code() {
        let (status, evidence) = beatport_status(Some(403), "Access Denied");
        assert_eq!(status, Status::Blocked);
        assert!(evidence.contains("http_status=403"));
        assert_eq!(beatport_status(Some(429), "").0, Status::RateLimited);
        assert_eq!(beatport_status(Some(200), "<html><title>Beatport</title></html>").0, Status::Ok);
        assert_eq!(beatport_status(None, "").0, Status::NetworkUnavailable);
    }
    #[test]
    fn probe_result_never_carries_a_bypass_claim() {
        let (_, evidence) = bandcamp_status(Some(200), CHALLENGE);
        for forbidden in ["proxy", "spoof", "bypass", "impersonat", "cookie"] {
            assert!(!evidence.to_ascii_lowercase().contains(forbidden));
        }
    }
}
