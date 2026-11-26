// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! Disk cache for online replies: content-addressed by (provider, redacted URL),
//! self-describing with a TTL and a response hash. Nothing is trusted on read:
//! schema, key and body hash are re-checked, a damaged entry is a cache miss.
//! Secrets never enter the cache: keys and recorded URLs are redacted before
//! hashing/storing, and the body comes from the provider only.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const CACHE_SCHEMA: &str = "mixtape.online-evidence-cache.v1";
pub const MAX_ENTRY_BYTES: u64 = 4 * 1024 * 1024;
/// Positive payloads are stable release metadata: long TTL. Negative results
/// refresh sooner, and transport-level failures are retried within the hour.
pub const TTL_POSITIVE: u64 = 30 * 24 * 3600;
pub const TTL_NOT_FOUND: u64 = 7 * 24 * 3600;
pub const TTL_THROTTLED: u64 = 10 * 60;
pub const TTL_REFUSED: u64 = 6 * 3600;
pub const TTL_OTHER: u64 = 3600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub schema: String,
    pub provider: String,
    pub url_public: String,
    pub key: String,
    pub fetched_unix: u64,
    pub ttl_seconds: u64,
    pub http_status: u32,
    pub body_sha256: String,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub http_status: u32,
    pub body: String,
    pub fetched_unix: u64,
    pub age_seconds: u64,
}

pub fn ttl_seconds(http_status: u32) -> u64 {
    match http_status {
        200..=299 => TTL_POSITIVE,
        404 => TTL_NOT_FOUND,
        429 | 503 => TTL_THROTTLED,
        401 | 403 | 407 => TTL_REFUSED,
        _ => TTL_OTHER,
    }
}

pub fn sha256_hex(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}

/// Stable cache key: depends on the provider and the **redacted** URL only, so
/// rotating a token never invalidates the cache and never lands in a filename.
pub fn cache_key(provider: &str, url_public: &str) -> String {
    sha256_hex(format!("{provider}\n{url_public}").as_bytes())
}

pub struct Cache {
    root: PathBuf,
}

impl Cache {
    /// `root` must be a local absolute path without parent components or links;
    /// it is created on first write (never on construction).
    pub fn new(root: &Path) -> Result<Cache, String> {
        let root = huaidj_identity_cover::source_index::local_absolute(root)?;
        Ok(Cache { root })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn path(&self, provider: &str, url_public: &str) -> PathBuf {
        self.root.join(provider).join(format!("{}.json", cache_key(provider, url_public)))
    }
    /// TTL- and hash-checked read. Any mismatch, unreadable file or expired
    /// entry is a plain miss (and reported as such by the caller).
    pub fn load(&self, provider: &str, url_public: &str, now_unix: u64) -> Option<Hit> {
        let path = self.path(provider, url_public);
        let meta = std::fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_ENTRY_BYTES {
            return None;
        }
        let raw = std::fs::read(&path).ok()?;
        let entry: Entry = serde_json::from_slice(&raw).ok()?;
        if entry.schema != CACHE_SCHEMA || entry.provider != provider || entry.key != cache_key(provider, url_public) || entry.url_public != url_public {
            return None;
        }
        if sha256_hex(entry.body.as_bytes()) != entry.body_sha256 {
            return None;
        }
        let age = now_unix.checked_sub(entry.fetched_unix)?;
        if age > entry.ttl_seconds.min(ttl_seconds(entry.http_status)) {
            return None;
        }
        Some(Hit { http_status: entry.http_status, body: entry.body, fetched_unix: entry.fetched_unix, age_seconds: age })
    }
    /// Store a reply (create-or-replace, self-contained entry, no secrets).
    pub fn store(&self, provider: &str, url_public: &str, http_status: u32, body: &str, now_unix: u64) -> Result<PathBuf, String> {
        let entry = Entry {
            schema: CACHE_SCHEMA.into(),
            provider: provider.into(),
            url_public: url_public.into(),
            key: cache_key(provider, url_public),
            fetched_unix: now_unix,
            ttl_seconds: ttl_seconds(http_status),
            http_status,
            body_sha256: sha256_hex(body.as_bytes()),
            body: body.to_string(),
        };
        let raw = serde_json::to_vec(&entry).map_err(|e| e.to_string())?;
        if raw.len() as u64 > MAX_ENTRY_BYTES {
            return Err("cache_entry_too_large".into());
        }
        let path = self.path(provider, url_public);
        let dir = path.parent().ok_or("cache_parent")?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        huaidj_identity_cover::source_index::no_links(dir)?;
        let tmp = dir.join(format!("{}.{}.tmp", entry.key, std::process::id()));
        std::fs::write(&tmp, &raw).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("huaidj-online-evidence-tests").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    #[test]
    fn ttl_table_is_bounded_and_status_driven() {
        assert_eq!(ttl_seconds(200), TTL_POSITIVE);
        assert_eq!(ttl_seconds(404), TTL_NOT_FOUND);
        assert_eq!(ttl_seconds(429), TTL_THROTTLED);
        assert_eq!(ttl_seconds(503), TTL_THROTTLED);
        assert_eq!(ttl_seconds(403), TTL_REFUSED);
        assert!(ttl_seconds(500) <= TTL_OTHER && TTL_THROTTLED < TTL_POSITIVE);
    }
    #[test]
    fn key_is_token_free_and_stable() {
        let a = cache_key("discogs", "https://api.discogs.com/database/search?q=Batu%20Clump&type=release");
        let b = cache_key("discogs", "https://api.discogs.com/database/search?q=Batu%20Clump&type=release");
        let c = cache_key("musicbrainz", "https://api.discogs.com/database/search?q=Batu%20Clump&type=release");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 64);
        assert!(!a.contains("token"));
    }
    #[test]
    fn store_then_load_is_a_hit_until_ttl_expires() {
        let root = scratch("cache-ttl");
        let cache = Cache::new(&root).unwrap();
        let url = "https://musicbrainz.org/ws/2/recording/?query=x&fmt=json";
        cache.store("musicbrainz", url, 200, r#"{"count":0}"#, 1_000).unwrap();
        let hit = cache.load("musicbrainz", url, 1_000 + TTL_POSITIVE).expect("fresh at ttl edge");
        assert_eq!(hit.http_status, 200);
        assert_eq!(hit.body, r#"{"count":0}"#);
        assert_eq!(hit.age_seconds, TTL_POSITIVE);
        assert!(cache.load("musicbrainz", url, 1_001 + TTL_POSITIVE).is_none(), "one second past ttl");
    }
    #[test]
    fn damaged_or_foreign_entries_are_misses() {
        let root = scratch("cache-damage");
        let cache = Cache::new(&root).unwrap();
        let url = "https://api.discogs.com/releases/1";
        let path = cache.store("discogs", url, 200, r#"{"id":1}"#, 10).unwrap();
        // tampered body
        let mut entry: Entry = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        entry.body = r#"{"id":2}"#.into();
        std::fs::write(&path, serde_json::to_vec(&entry).unwrap()).unwrap();
        assert!(cache.load("discogs", url, 11).is_none());
        // well-formed but foreign key
        cache.store("discogs", url, 200, r#"{"id":1}"#, 10).unwrap();
        assert!(cache.load("discogs", "https://api.discogs.com/releases/2", 11).is_none());
        // not json at all
        std::fs::write(&path, b"not json").unwrap();
        assert!(cache.load("discogs", url, 11).is_none());
    }
    #[test]
    fn negative_and_error_replies_are_cached_with_short_ttls() {
        let root = scratch("cache-negative");
        let cache = Cache::new(&root).unwrap();
        let url = "https://api.discogs.com/database/search?q=nothing";
        cache.store("discogs", url, 404, "{}", 5).unwrap();
        assert!(cache.load("discogs", url, 5 + TTL_NOT_FOUND).is_some());
        assert!(cache.load("discogs", url, 6 + TTL_NOT_FOUND).is_none());
        cache.store("discogs", url, 429, "{}", 5).unwrap();
        assert!(cache.load("discogs", url, 5 + TTL_THROTTLED).is_some());
        assert!(cache.load("discogs", url, 6 + TTL_THROTTLED).is_none());
    }
    #[test]
    fn relative_cache_root_is_refused() {
        assert!(Cache::new(Path::new("relative/cache")).is_err());
    }
}
