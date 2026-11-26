// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! One paced, cached, bounded HTTP surface for every provider. Policy lives
//! here so no caller can forget it: cache first, >= 1 request/second per host,
//! at most `max_attempts` tries per logical request with exponential backoff and
//! a capped `Retry-After`, and a full request log (URLs are public URLs only —
//! credentials travel in headers and are never recorded).
use crate::cache::Cache;
use crate::rate::{self, Pacing};
use crate::transport::{self, Failure};

#[derive(Debug, Clone)]
pub struct RequestLog {
    /// Owning track id when the entry was made inside a per-track step.
    pub track: Option<String>,
    pub provider: String,
    pub kind: String,
    pub url: String,
    pub http_status: Option<u32>,
    pub bytes: usize,
    pub cached: bool,
    pub attempts: u32,
    pub waited_ms: u64,
    pub age_seconds: Option<u64>,
    pub retry_after_seconds: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Fetch {
    /// Set when the run was not approved to go online: no request was made.
    pub disabled: Option<String>,
    /// `failure` plus its WinHTTP native code, when there was one.
    pub failure_detail: Option<String>,
    pub provider: String,
    pub url: String,
    pub http_status: Option<u32>,
    pub body: Option<String>,
    pub cached: bool,
    pub age_seconds: Option<u64>,
    pub attempts: u32,
    pub waited_ms: u64,
    pub failure: Option<Failure>,
}

impl Fetch {
    pub fn succeeded(&self) -> bool {
        self.http_status.is_some_and(|s| (200..300).contains(&s)) && self.body.is_some()
    }
    pub fn status(&self) -> Option<u32> {
        self.http_status
    }
}

pub struct Client {
    cache: Cache,
    user_agent: String,
    timeout_ms: u32,
    max_bytes: usize,
    max_attempts: u32,
    min_interval_ms: u64,
    pacings: Vec<(String, Pacing)>,
    pub log: Vec<RequestLog>,
    /// Set when the operator has not approved online lookups: then no request is
    /// made at all and every provider reports `network_unavailable`.
    pub network_disabled: Option<String>,
    pub track: Option<String>,
    pub cache_hits: u64,
    pub network_requests: u64,
}

impl Client {
    pub fn new(cache: Cache, user_agent: String, timeout_ms: u32, max_bytes: usize, max_attempts: u32, min_interval_ms: u64) -> Client {
        Client { cache, user_agent, timeout_ms, max_bytes, max_attempts, min_interval_ms, pacings: Vec::new(), log: Vec::new(), network_disabled: None, track: None, cache_hits: 0, network_requests: 0 }
    }
    pub fn cache(&self) -> &Cache {
        &self.cache
    }
    pub fn set_track(&mut self, id: Option<String>) {
        self.track = id;
    }
    fn pacing(&mut self, provider: &str) -> &mut Pacing {
        if let Some(index) = self.pacings.iter().position(|(name, _)| name == provider) {
            return &mut self.pacings[index].1;
        }
        self.pacings.push((provider.to_string(), Pacing::new()));
        let index = self.pacings.len() - 1;
        &mut self.pacings[index].1
    }
    /// One logical GET: cache hit, or paced request with bounded retries.
    pub fn fetch(&mut self, provider: &str, kind: &str, url: &str, headers: &[(String, String)], now_unix: u64) -> Fetch {
        self.fetch_with(provider, kind, url, headers, now_unix, self.max_attempts)
    }
    /// Wall probes: a single attempt, no retry (we are measuring, not hammering).
    pub fn fetch_once(&mut self, provider: &str, kind: &str, url: &str, headers: &[(String, String)], now_unix: u64, max_bytes: usize) -> Fetch {
        let previous = self.max_bytes;
        self.max_bytes = max_bytes;
        let result = self.fetch_with(provider, kind, url, headers, now_unix, 1);
        self.max_bytes = previous;
        result
    }
    fn fetch_with(&mut self, provider: &str, kind: &str, url: &str, headers: &[(String, String)], now_unix: u64, attempts_cap: u32) -> Fetch {
        if let Some(reason) = self.network_disabled.clone() {
            self.log.push(RequestLog { track: self.track.clone(), provider: provider.into(), kind: kind.into(), url: url.into(), http_status: None, bytes: 0, cached: false, attempts: 0, waited_ms: 0, age_seconds: None, retry_after_seconds: None, error: Some(reason.clone()) });
            return Fetch { disabled: Some(reason), failure_detail: None, provider: provider.into(), url: url.into(), http_status: None, body: None, cached: false, age_seconds: None, attempts: 0, waited_ms: 0, failure: Some(Failure::Unreachable) };
        }
        if let Some(hit) = self.cache.load(provider, url, now_unix) {
            self.cache_hits += 1;
            self.log.push(RequestLog { track: self.track.clone(), provider: provider.into(), kind: kind.into(), url: url.into(), http_status: Some(hit.http_status), bytes: hit.body.len(), cached: true, attempts: 0, waited_ms: 0, age_seconds: Some(hit.age_seconds), retry_after_seconds: None, error: None });
            return Fetch { disabled: None, failure_detail: None, provider: provider.into(), url: url.into(), http_status: Some(hit.http_status), body: Some(hit.body), cached: true, age_seconds: Some(hit.age_seconds), attempts: 0, waited_ms: 0, failure: None };
        }
        let cap = attempts_cap.max(1);
        let mut attempts = 0u32;
        let mut waited_ms = 0u64;
        let mut retry_after = None;
        loop {
            attempts += 1;
            if attempts > 1 {
                let pause = rate::backoff_ms(attempts - 1, retry_after);
                std::thread::sleep(std::time::Duration::from_millis(pause));
                waited_ms += pause;
            }
            let interval = self.min_interval_ms;
            waited_ms += self.pacing(provider).acquire(interval);
            self.network_requests += 1;
            match transport::get_detailed(url, headers, &self.user_agent, self.timeout_ms, self.max_bytes) {
                Ok(reply) => {
                    let _ = self.cache.store(provider, url, reply.status, &reply.body, now_unix);
                    let throttled = matches!(reply.status, 429 | 503);
                    self.log.push(RequestLog {
                        track: self.track.clone(),
                        provider: provider.into(),
                        kind: kind.into(),
                        url: url.into(),
                        http_status: Some(reply.status),
                        bytes: reply.bytes,
                        cached: false,
                        attempts,
                        waited_ms,
                        age_seconds: None,
                        retry_after_seconds: reply.retry_after_seconds,
                        error: None,
                    });
                    if throttled && attempts < cap {
                        retry_after = reply.retry_after_seconds;
                        continue;
                    }
                    return Fetch { disabled: None, failure_detail: None, provider: provider.into(), url: url.into(), http_status: Some(reply.status), body: Some(reply.body), cached: false, age_seconds: None, attempts, waited_ms, failure: None };
                }
                Err((failure, native_code)) => {
                    let retryable = matches!(failure, Failure::Timeout | Failure::Unreachable | Failure::Transport);
                    self.log.push(RequestLog { track: self.track.clone(), provider: provider.into(), kind: kind.into(), url: url.into(), http_status: None, bytes: 0, cached: false, attempts, waited_ms, age_seconds: None, retry_after_seconds: None, error: Some(transport::describe_failure(failure, native_code)) });
                    if retryable && attempts < cap {
                        continue;
                    }
                    return Fetch { disabled: None, failure_detail: Some(transport::describe_failure(failure, native_code)), provider: provider.into(), url: url.into(), http_status: None, body: None, cached: false, age_seconds: None, attempts, waited_ms, failure: Some(failure) };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("huaidj-online-evidence-tests").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    #[test]
    fn an_unapproved_run_makes_no_request_and_returns_no_body() {
        let cache = Cache::new(&scratch("client-disabled")).unwrap();
        let mut client = Client::new(cache, "ua/1".into(), 1000, 4096, rate::MAX_ATTEMPTS, 0);
        client.network_disabled = Some("online_not_approved".into());
        let fetch = client.fetch("musicbrainz", "recording_search", "https://musicbrainz.org/ws/2/recording/?query=x&fmt=json", &[], 0);
        assert!(!fetch.succeeded());
        assert_eq!(fetch.attempts, 0);
        assert_eq!(client.network_requests, 0, "no request may leave the process");
        assert_eq!(client.log.len(), 1);
        assert_eq!(client.log[0].error.as_deref(), Some("online_not_approved"));
        assert!(fetch.failure.is_some());
    }
    #[test]
    fn a_cached_reply_is_served_without_a_request() {
        let cache = Cache::new(&scratch("client-cache")).unwrap();
        let url = "https://api.discogs.com/releases/42";
        cache.store("discogs", url, 200, r#"{"id":42}"#, 100).unwrap();
        let mut client = Client::new(cache, "ua/1".into(), 1000, 4096, rate::MAX_ATTEMPTS, 0);
        let fetch = client.fetch("discogs", "release", url, &[], 120);
        assert!(fetch.succeeded());
        assert!(fetch.cached);
        assert_eq!(fetch.body.as_deref(), Some(r#"{"id":42}"#));
        assert_eq!(fetch.age_seconds, Some(20));
        assert_eq!(client.network_requests, 0);
        assert_eq!(client.cache_hits, 1);
    }
    #[test]
    #[ignore = "makes one real HTTPS request to api.discogs.com; run with --ignored on the real-machine run"]
    fn pacing_is_recorded_per_provider_and_secrets_stay_out_of_the_log() {
        let cache = Cache::new(&scratch("client-pacing")).unwrap();
        let mut client = Client::new(cache, "MixtapeEvidence/0.1".into(), 1000, 4096, 1, 0);
        client.set_track(Some("t1".into()));
        // An unreachable host fails fast; what matters here is that the log line
        // keeps only the public URL and the header value never lands in it.
        let secret = "Discogs token=SUPERSECRET";
        let headers = vec![("Authorization".to_string(), secret.to_string())];
        let fetch = client.fetch_once("discogs", "search", "https://api.discogs.com/database/search?q=x&type=release", &headers, 0, 1024);
        assert!(fetch.failure.is_some() || fetch.http_status.is_some());
        let recorded = serde_json::to_string(&client.log.iter().map(|l| l.url.clone()).collect::<Vec<_>>()).unwrap();
        assert!(!recorded.contains("SUPERSECRET"));
        assert!(!recorded.contains("token"));
        assert_eq!(client.log[0].attempts, 1);
        // per-host pacing state exists for the provider that was used
        assert_eq!(client.pacings.len(), 1);
        assert_eq!(client.pacings[0].0, "discogs");
    }
}
