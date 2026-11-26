// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! Anonymous, bounded HTTPS GET via WinHTTP. One allow-listed host per request,
//! no cookies, no automatic auth, no automatic redirects, no retry in here, and
//! no user-agent forgery: the caller passes the honest application user agent.
//! Precedent and API shape: `crates/identity-cover/src/public_transport.rs`.
use serde::{Deserialize, Serialize};

/// Hosts this collector may contact: exact match only, no wildcard, no alias.
pub const ALLOWED_HOSTS: &[&str] = &["musicbrainz.org", "api.discogs.com", "bandcamp.com", "www.beatport.com"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reply {
    pub url: String,
    pub status: u32,
    pub content_type: String,
    pub bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<u64>,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Timeout,
    Unreachable,
    Refused,
    BodyLimit,
    UrlRefused,
    Transport,
}

impl Failure {
    pub fn as_str(&self) -> &'static str {
        match self {
            Failure::Timeout => "timeout",
            Failure::Unreachable => "unreachable",
            Failure::Refused => "refused",
            Failure::BodyLimit => "body_limit",
            Failure::UrlRefused => "url_refused",
            Failure::Transport => "transport_error",
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn host_of(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    if host.is_empty() || host.contains(['@', ':']) {
        return None;
    }
    Some(host)
}

pub fn allowed(url: &str) -> bool {
    host_of(url).is_some_and(|h| ALLOWED_HOSTS.contains(&h))
}

/// Percent-encode everything outside RFC3986 unreserved characters. Used for
/// query values only; the path/host are built from constants.
pub fn urlencode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(*b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn get(url: &str, headers: &[(String, String)], user_agent: &str, timeout_ms: u32, max_bytes: usize) -> Result<Reply, Failure> {
    get_detailed(url, headers, user_agent, timeout_ms, max_bytes).map_err(|(failure, _)| failure)
}

/// Same request, but the WinHTTP native error code travels out with the failure,
/// so the evidence can quote what actually happened instead of a generic word.
pub fn get_detailed(url: &str, headers: &[(String, String)], user_agent: &str, timeout_ms: u32, max_bytes: usize) -> Result<Reply, (Failure, u32)> {
    if !allowed(url) {
        return Err((Failure::UrlRefused, 0));
    }
    if user_agent.is_empty() || user_agent.contains(['\r', '\n']) {
        return Err((Failure::UrlRefused, 0));
    }
    for (name, value) in headers {
        if name.is_empty() || name.contains(['\r', '\n', ':']) || value.contains(['\r', '\n']) {
            return Err((Failure::UrlRefused, 0));
        }
    }
    #[cfg(windows)]
    {
        win::get(url, headers, user_agent, timeout_ms, max_bytes)
    }
    #[cfg(not(windows))]
    {
        let _ = (url, headers, timeout_ms, max_bytes);
        Err((Failure::Transport, 0))
    }
}

/// `failure` with its native code appended, for logs and evidence lines.
pub fn describe_failure(failure: Failure, native_code: u32) -> String {
    match native_code {
        0 => failure.as_str().to_string(),
        code => format!("{}:native={code}", failure.as_str()),
    }
}

#[cfg(windows)]
mod win {
    use super::{Failure, Reply};
    use std::{
        ffi::c_void,
        ptr::{null, null_mut},
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{Foundation::GetLastError, Networking::WinHttp::*};
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
    fn native() -> (Failure, u32) {
        let code = unsafe { GetLastError() };
        let failure = match code {
            12002 => Failure::Timeout,
            12007 | 12029 | 12030 | 12031 => Failure::Unreachable,
            5 | 12015 | 12175 => Failure::Refused,
            _ => Failure::Transport,
        };
        (failure, code)
    }
    fn header(h: *mut c_void, kind: u32) -> String {
        unsafe {
            let mut b = vec![0u16; 4096];
            let mut n = (b.len() * 2) as u32;
            if WinHttpQueryHeaders(h, kind, null(), b.as_mut_ptr() as *mut c_void, &mut n, null_mut()) == 0 {
                return String::new();
            }
            let n = (n as usize / 2).min(b.len());
            String::from_utf16_lossy(&b[..n]).trim_end_matches('\0').to_string()
        }
    }
    /// Named header lookup (`WINHTTP_QUERY_CUSTOM` + name). Used for `Retry-After`
    /// so a throttled reply can be paced instead of hammered.
    fn header_named(h: *mut c_void, name: &str) -> String {
        const WINHTTP_QUERY_CUSTOM: u32 = 65535;
        unsafe {
            let name = wide(name);
            let mut b = vec![0u16; 256];
            let mut n = (b.len() * 2) as u32;
            if WinHttpQueryHeaders(h, WINHTTP_QUERY_CUSTOM, name.as_ptr(), b.as_mut_ptr() as *mut c_void, &mut n, null_mut()) == 0 {
                return String::new();
            }
            let n = (n as usize / 2).min(b.len());
            String::from_utf16_lossy(&b[..n]).trim_end_matches('\0').to_string()
        }
    }
    pub(super) fn get(url: &str, headers: &[(String, String)], user_agent: &str, timeout_ms: u32, max_bytes: usize) -> Result<Reply, (Failure, u32)> {
        unsafe {
            let (host, path) = super::host_of(url)
                .zip(url.strip_prefix("https://").map(|r| r.split_once('/')).flatten().map(|(_, p)| p))
                .ok_or((Failure::UrlRefused, 0))?;
            let ua = wide(user_agent);
            let session = Handle(WinHttpOpen(ua.as_ptr(), WINHTTP_ACCESS_TYPE_NO_PROXY, null(), null(), 0));
            if session.0.is_null() {
                return Err(native());
            }
            if WinHttpSetTimeouts(session.0, timeout_ms as i32, timeout_ms as i32, timeout_ms as i32, timeout_ms as i32) == 0 {
                return Err(native());
            }
            let protocols = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            if WinHttpSetOption(session.0, WINHTTP_OPTION_SECURE_PROTOCOLS, &protocols as *const _ as *const c_void, 4) == 0 {
                return Err(native());
            }
            let host = wide(host);
            let path = wide(&format!("/{path}"));
            let verb = wide("GET");
            let connection = Handle(WinHttpConnect(session.0, host.as_ptr(), 443, 0));
            if connection.0.is_null() {
                return Err(native());
            }
            let request = Handle(WinHttpOpenRequest(connection.0, verb.as_ptr(), path.as_ptr(), null(), null(), null(), WINHTTP_FLAG_SECURE));
            if request.0.is_null() {
                return Err(native());
            }
            let disabled = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
            if WinHttpSetOption(request.0, WINHTTP_OPTION_DISABLE_FEATURE, &disabled as *const _ as *const c_void, 4) == 0 {
                return Err(native());
            }
            for (name, value) in headers {
                let text = wide(&format!("{name}: {value}"));
                if WinHttpAddRequestHeaders(request.0, text.as_ptr(), (text.len() - 1) as u32, WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE) == 0 {
                    return Err(native());
                }
            }
            if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0 {
                return Err(native());
            }
            if WinHttpReceiveResponse(request.0, null_mut()) == 0 {
                return Err(native());
            }
            let status = header(request.0, WINHTTP_QUERY_STATUS_CODE).parse::<u32>().map_err(|_| (Failure::Transport, 0))?;
            let content_type = header(request.0, WINHTTP_QUERY_CONTENT_TYPE);
            let retry_after_seconds = header_named(request.0, "Retry-After").trim().parse::<u64>().ok();
            let mut body = Vec::new();
            let mut buf = [0u8; 16384];
            let start = Instant::now();
            loop {
                if start.elapsed() > Duration::from_millis(timeout_ms as u64) {
                    return Err((Failure::Timeout, 0));
                }
                let mut read = 0;
                if WinHttpReadData(request.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read) == 0 {
                    return Err(native());
                }
                if read == 0 {
                    break;
                }
                if body.len() + read as usize > max_bytes {
                    return Err((Failure::BodyLimit, 0));
                }
                body.extend_from_slice(&buf[..read as usize]);
            }
            Ok(Reply { url: url.into(), status, content_type, bytes: body.len(), retry_after_seconds, body: String::from_utf8_lossy(&body).into_owned() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_allowlisted_hosts_are_reachable() {
        assert!(allowed("https://musicbrainz.org/ws/2/recording/?query=x&fmt=json"));
        assert!(allowed("https://api.discogs.com/database/search?q=x"));
        assert!(allowed("https://bandcamp.com/search?q=x"));
        assert!(allowed("https://www.beatport.com/search?q=x"));
        assert!(!allowed("http://musicbrainz.org/ws/2/recording/"));
        assert!(!allowed("https://evil.example/musicbrainz.org"));
        assert!(!allowed("https://musicbrainz.org.evil.example/x"));
        assert!(!allowed("https://user:pass@musicbrainz.org/x"));
        assert!(!allowed("https://api.discogs.com:8443/x"));
        assert!(!allowed("file:///C:/x"));
        assert_eq!(host_of("https://musicbrainz.org/ws/2/x"), Some("musicbrainz.org"));
        assert_eq!(host_of("https://api.discogs.com"), Some("api.discogs.com"));
    }
    #[test]
    fn query_encoding_is_rfc3986_and_injection_free() {
        assert_eq!(urlencode("recording:\"Clump\" AND artist:\"Batu\""), "recording%3A%22Clump%22%20AND%20artist%3A%22Batu%22");
        assert_eq!(urlencode("a/b?c=d&e"), "a%2Fb%3Fc%3Dd%26e");
        assert_eq!(urlencode("Techno"), "Techno");
    }
    #[test]
    fn header_and_agent_injection_is_refused() {
        let bad = vec![("X-Test".to_string(), "a\r\nHost: evil".to_string())];
        assert_eq!(get("https://musicbrainz.org/x", &bad, "ua", 1000, 1024).unwrap_err(), Failure::UrlRefused);
        assert_eq!(get("https://musicbrainz.org/x", &[], "bad\r\nua", 1000, 1024).unwrap_err(), Failure::UrlRefused);
        assert_eq!(get("https://elsewhere.example/x", &[], "ua", 1000, 1024).unwrap_err(), Failure::UrlRefused);
    }
}
