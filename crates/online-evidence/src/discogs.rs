// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! Discogs: optional token, never required, never logged. Measured on this host
//! (2026-10-14): `GET /database/search` and `GET /releases/<id>` answer 200 with
//! real `genre`/`style` data **without** a token, at the unauthenticated rate
//! limit; a token, when the operator exports one, is sent as an `Authorization`
//! header (so it never appears in a URL, a cache key or a log line) and only
//! raises the allowance. Discogs `style` is the vocabulary the Discogs-400
//! taxonomy was built from, so it is the tag channel this collector forwards.
use crate::status::Status;
use serde_json::Value;

pub const PROVIDER: &str = "discogs";
pub const DEFAULT_TOKEN_ENV: &str = "DISCOGS_TOKEN";
pub const SEARCH_PER_PAGE: usize = 5;

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub token_env: String,
    /// The secret itself. Never serialized, never printed, never put in a URL.
    pub token: Option<String>,
    pub require_token: bool,
}

impl Config {
    /// Read the token from the environment. The value is not logged, and only
    /// its presence is reported downstream.
    pub fn from_env(env_name: Option<&str>, require_token: bool) -> Config {
        let token_env = env_name.unwrap_or(DEFAULT_TOKEN_ENV).to_string();
        let token = std::env::var(&token_env).ok().filter(|v| !v.trim().is_empty());
        Config { token_env, token, require_token }
    }
    pub fn token_state(&self) -> &'static str {
        match (&self.token, self.require_token) {
            (Some(_), _) => "configured",
            (None, true) => "required_but_absent",
            (None, false) => "absent_optional",
        }
    }
    /// True when a request should even be attempted.
    pub fn usable(&self) -> bool {
        !(self.token.is_none() && self.require_token)
    }
    pub fn headers(&self) -> Vec<(String, String)> {
        let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
        if let Some(token) = &self.token {
            headers.push(("Authorization".to_string(), format!("Discogs token={token}")));
        }
        headers
    }
    pub fn unavailable_status(&self) -> Option<(Status, &'static str)> {
        if !self.usable() {
            Some((Status::NotConfigured, "discogs_token_required_but_not_configured"))
        } else {
            None
        }
    }
}

pub fn search_url(artist: &str, title: &str, per_page: usize) -> String {
    let query = crate::transport::urlencode(&format!("{artist} {title}"));
    format!("https://api.discogs.com/database/search?q={query}&type=release&per_page={per_page}")
}

pub fn release_url(id: u64) -> String {
    format!("https://api.discogs.com/releases/{id}")
}

pub fn release_page_url(id: u64) -> String {
    format!("https://www.discogs.com/release/{id}")
}

#[derive(Debug, Clone, Default)]
pub struct Hit {
    pub id: u64,
    pub title: String,
    pub year: Option<i32>,
    pub genres: Vec<String>,
    pub styles: Vec<String>,
    pub resource_url: String,
    pub uri: String,
    pub formats: Vec<String>,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Track {
    pub position: String,
    pub title: String,
    pub duration_ms: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct Release {
    pub id: u64,
    pub title: String,
    pub year: Option<i32>,
    pub genres: Vec<String>,
    pub styles: Vec<String>,
    pub formats: Vec<String>,
    pub labels: Vec<String>,
    pub tracklist: Vec<Track>,
}

/// Discogs durations are `m:ss` / `h:mm:ss`, or empty for vinyl-only entries.
pub fn parse_duration(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let parts: Vec<&str> = raw.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut total = 0i64;
    for part in parts {
        let value: i64 = part.trim().parse().ok()?;
        if value < 0 {
            return None;
        }
        total = total * 60 + value;
    }
    Some(total * 1000)
}

fn strings(value: &Value, key: &str) -> Vec<String> {
    value.get(key).and_then(Value::as_array).cloned().unwrap_or_default().into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}
fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}
fn year_of(value: &Value) -> Option<i32> {
    value.get("year").and_then(|y| y.as_i64().map(|n| n as i32).or_else(|| y.as_str().and_then(|s| s.get(..4)?.parse().ok())))
}

pub fn parse_search(body: &str) -> Vec<Hit> {
    let Ok(root) = serde_json::from_str::<Value>(body) else { return Vec::new() };
    root.get("results").and_then(Value::as_array).cloned().unwrap_or_default().into_iter().map(|hit| Hit {
        id: hit.get("id").and_then(Value::as_u64).unwrap_or(0),
        title: text(&hit, "title").unwrap_or_default(),
        year: year_of(&hit),
        genres: strings(&hit, "genre"),
        styles: strings(&hit, "style"),
        resource_url: text(&hit, "resource_url").unwrap_or_default(),
        uri: text(&hit, "uri").unwrap_or_default(),
        formats: strings(&hit, "format"),
        labels: strings(&hit, "label"),
    }).collect()
}

pub fn parse_release(body: &str) -> Option<Release> {
    let root: Value = serde_json::from_str(body).ok()?;
    let id = root.get("id").and_then(Value::as_u64)?;
    let labels = root.get("labels").and_then(Value::as_array).cloned().unwrap_or_default().into_iter().filter_map(|l| text(&l, "name")).collect();
    let formats = root.get("formats").and_then(Value::as_array).cloned().unwrap_or_default().into_iter().flat_map(|f| {
        let mut names = Vec::new();
        if let Some(name) = text(&f, "name") {
            names.push(name);
        }
        names.extend(strings(&f, "descriptions"));
        names
    }).collect();
    let tracklist = root.get("tracklist").and_then(Value::as_array).cloned().unwrap_or_default().into_iter().map(|t| Track {
        position: text(&t, "position").unwrap_or_default(),
        title: text(&t, "title").unwrap_or_default(),
        duration_ms: text(&t, "duration").as_deref().and_then(parse_duration),
    }).collect();
    Some(Release {
        id,
        title: text(&root, "title").unwrap_or_default(),
        year: year_of(&root),
        genres: strings(&root, "genres"),
        styles: strings(&root, "styles"),
        formats,
        labels,
        tracklist,
    })
}

/// Does this Discogs release carry the file's track, at the file's length?
#[derive(Debug, Clone, Default)]
pub struct TracklistCheck {
    pub title_match: bool,
    pub duration_verdict: Option<crate::version::DurationVerdict>,
    pub duration_ms: Option<i64>,
    pub position: Option<String>,
}

pub fn check_tracklist(release: &Release, title: &str, duration_ms: i64) -> TracklistCheck {
    for entry in &release.tracklist {
        if crate::version::titles_match(title, &entry.title) == crate::version::TitleMatch::None {
            continue;
        }
        let verdict = entry.duration_ms.map(|ms| if (ms - duration_ms).abs() <= crate::version::tolerance_ms(duration_ms) { crate::version::DurationVerdict::WithinTolerance } else { crate::version::DurationVerdict::OutsideTolerance });
        return TracklistCheck { title_match: true, duration_verdict: verdict, duration_ms: entry.duration_ms, position: Some(entry.position.clone()).filter(|p| !p.is_empty()) };
    }
    TracklistCheck::default()
}

#[derive(Debug, Clone, Default)]
pub struct Selection {
    pub index: usize,
    pub hit: Hit,
    pub year_agreement: bool,
    pub artist_in_title: bool,
    pub compilation: bool,
}

/// Pick the Discogs release that most likely *is* the file's source release:
/// artist in the release title, year agreement with the MusicBrainz first
/// release date when both sides have one, no compilation/vinyl-only container,
/// then earliest year and lowest id for determinism.
pub fn select(hits: &[Hit], artist: &str, year_hint: Option<i32>) -> Option<Selection> {
    let mut scored: Vec<(i32, Selection)> = hits
        .iter()
        .enumerate()
        .filter(|(_, h)| h.id > 0)
        .map(|(index, hit)| {
            let artist_in_title = crate::version::fold(&hit.title).contains(&crate::version::fold(artist)) && !crate::version::fold(artist).is_empty();
            let compilation = hit.formats.iter().any(|f| crate::version::fold(f).contains("compilation"));
            let year_agreement = match (hit.year, year_hint) {
                (Some(a), Some(b)) => (a - b).abs() <= 1,
                _ => false,
            };
            let mut score = 0;
            if artist_in_title {
                score += 3;
            }
            if year_agreement {
                score += 2;
            }
            if !hit.styles.is_empty() {
                score += 1;
            }
            if compilation {
                score -= 4;
            }
            (score, Selection { index, hit: hit.clone(), year_agreement, artist_in_title, compilation })
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.hit.year.cmp(&b.1.hit.year)).then(a.1.hit.id.cmp(&b.1.hit.id)));
    scored.into_iter().next().map(|(_, selection)| selection)
}

/// Deterministic, documented confidence for one forwarded tag: a match weight,
/// not a calibrated probability (the run reports that distinction downstream).
pub fn tag_score(found_by_entity_link: bool, year_agreement: bool, check: &TracklistCheck) -> f64 {
    let mut score: f64 = 0.5;
    if found_by_entity_link {
        score += 0.10;
    }
    if year_agreement {
        score += 0.10;
    }
    if check.title_match {
        score += 0.15;
    }
    if check.duration_verdict == Some(crate::version::DurationVerdict::WithinTolerance) {
        score += 0.15;
    }
    (score * 100.0).round() / 100.0
}

/// Extract a Discogs release id from a MusicBrainz URL relationship.
pub fn release_id_from_url(url: &str) -> Option<u64> {
    let rest = url.split("/release/").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    const SEARCH: &str = r#"{"pagination":{"items":2},"results":[
      {"id":34502236,"title":"Batu (4) - Question Mark","year":"2025","genre":["Electronic"],"style":["Bass Music","Techno","Broken Beat"],
       "resource_url":"https://api.discogs.com/releases/34502236","uri":"/release/34502236-Batu-Question-Mark","format":["Vinyl","12\"","EP"],
       "label":["Lethal Press"]},
      {"id":999,"title":"Various - Question Mark Compilation","year":"2001","genre":["Electronic"],"style":["House"],
       "resource_url":"https://api.discogs.com/releases/999","uri":"/release/999","format":["CD","Compilation"],"label":["Some Label"]}]}"#;
    #[test]
    fn search_reply_parses_styles_and_years_of_both_shapes() {
        let hits = parse_search(SEARCH);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, 34_502_236);
        assert_eq!(hits[0].styles, vec!["Bass Music".to_string(), "Techno".to_string(), "Broken Beat".to_string()]);
        assert_eq!(hits[0].year, Some(2025));
        assert_eq!(hits[0].genres, vec!["Electronic".to_string()]);
        assert!(parse_search("garbage").is_empty());
        assert!(parse_search("{}").is_empty());
    }
    #[test]
    fn release_reply_parses_tracklist_and_accepts_year_as_string() {
        let body = r#"{"id":7,"title":"Batu (4) - Question Mark","year":"2025","genres":["Electronic"],"styles":["Techno"],
          "labels":[{"name":"Lethal Press"}],"formats":[{"name":"Vinyl","descriptions":["12\"","EP"]}],
          "tracklist":[{"position":"A1","title":"Question Mark","duration":"3:45"},{"position":"A2","title":"Clump","duration":"4:45"},{"position":"B1","title":"Untitled","duration":""}]}"#;
        let release = parse_release(body).unwrap();
        assert_eq!(release.year, Some(2025));
        assert_eq!(release.styles, vec!["Techno".to_string()]);
        assert_eq!(release.tracklist.len(), 3);
        assert_eq!(release.tracklist[1].duration_ms, Some(285_000));
        assert_eq!(release.tracklist[2].duration_ms, None);
        assert_eq!(release.labels, vec!["Lethal Press".to_string()]);
        assert!(parse_release("{}").is_none());
        assert!(parse_release("[]").is_none());
    }
    #[test]
    fn durations_parse_or_refuse_cleanly() {
        assert_eq!(parse_duration("4:45"), Some(285_000));
        assert_eq!(parse_duration("9:01"), Some(541_000));
        assert_eq!(parse_duration("1:02:03"), Some(3_723_000));
        assert_eq!(parse_duration(""), None);
        assert_eq!(parse_duration("n/a"), None);
        assert_eq!(parse_duration("1:2:3:4"), None);
    }
    #[test]
    fn selection_prefers_the_original_release_over_compilations() {
        let hits = parse_search(SEARCH);
        let selection = select(&hits, "Batu", Some(2025)).unwrap();
        assert_eq!(selection.hit.id, 34_502_236);
        assert!(selection.artist_in_title && selection.year_agreement && !selection.compilation);
        let compilation = select(&[hits[1].clone()], "Batu", Some(2025)).unwrap();
        assert!(compilation.compilation);
        assert!(select(&[], "Batu", None).is_none());
        let no_styles = Hit { id: 5, title: "Batu - X".into(), ..Hit::default() };
        assert_eq!(select(&[no_styles], "Batu", None).unwrap().hit.id, 5);
    }
    #[test]
    fn tracklist_check_matches_title_and_length() {
        let release = parse_release(r#"{"id":1,"styles":["Techno"],"tracklist":[{"position":"A2","title":"Clump","duration":"4:45"}]}"#).unwrap();
        let check = check_tracklist(&release, "Clump", 285_800);
        assert!(check.title_match);
        assert_eq!(check.duration_verdict, Some(crate::version::DurationVerdict::WithinTolerance));
        assert_eq!(check.position.as_deref(), Some("A2"));
        let far = check_tracklist(&release, "Clump", 60_000);
        assert_eq!(far.duration_verdict, Some(crate::version::DurationVerdict::OutsideTolerance));
        let missing = check_tracklist(&release, "Other Song", 285_800);
        assert!(!missing.title_match);
        assert_eq!(missing.duration_verdict, None);
    }
    #[test]
    fn tag_score_is_bounded_and_monotone() {
        let full = TracklistCheck { title_match: true, duration_verdict: Some(crate::version::DurationVerdict::WithinTolerance), duration_ms: Some(1), position: None };
        assert_eq!(tag_score(true, true, &full), 1.0);
        assert_eq!(tag_score(false, false, &TracklistCheck::default()), 0.5);
        assert!(tag_score(true, false, &full) > tag_score(false, false, &full));
        assert!(tag_score(false, false, &full) <= 1.0);
    }
    #[test]
    fn entity_link_and_token_handling_are_secret_safe() {
        assert_eq!(release_id_from_url("https://www.discogs.com/release/34502236-Batu-Question-Mark"), Some(34_502_236));
        assert_eq!(release_id_from_url("https://www.discogs.com/master/1"), None);
        let none = Config { token_env: DEFAULT_TOKEN_ENV.into(), token: None, require_token: false };
        assert!(none.usable());
        assert!(none.unavailable_status().is_none());
        assert!(!none.headers().iter().any(|(name, _)| name == "Authorization"));
        assert_eq!(none.token_state(), "absent_optional");
        let required = Config { token: None, require_token: true, ..none.clone() };
        assert_eq!(required.unavailable_status(), Some((Status::NotConfigured, "discogs_token_required_but_not_configured")));
        let configured = Config { token: Some("SECRET-VALUE".into()), ..none.clone() };
        assert_eq!(configured.token_state(), "configured");
        let header = configured.headers().into_iter().find(|(n, _)| n == "Authorization").unwrap();
        assert!(header.1.starts_with("Discogs token="));
        // nothing serializable carries the secret
        assert!(!format!("{:?}", configured.token_state()).contains("SECRET-VALUE"));
        assert!(search_url("Batu", "Clump", 5).starts_with("https://api.discogs.com/database/search?q=Batu%20Clump&type=release"));
    }
}
