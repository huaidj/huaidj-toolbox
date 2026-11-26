//! Anonymous, bounded HTTPS GET. No retry, route fallback or TLS bypass.
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    time::{Duration, Instant},
};
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Direct,
    Proxy,
    Offline,
}
impl Route {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "direct" => Ok(Self::Direct),
            "proxy" => Ok(Self::Proxy),
            "offline" => Ok(Self::Offline),
            _ => Err("route_direct_proxy_offline_required".into()),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fault {
    pub reason: String,
    pub stage: String,
    pub native_code: Option<u32>,
    pub http_status: Option<u32>,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub redirect: Option<serde_json::Value>,
}
pub fn fault(reason: &str, stage: &str) -> Fault {
    Fault {
        reason: reason.into(),
        stage: stage.into(),
        native_code: None,
        http_status: None,
        redirect: None,
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reply {
    pub status: u32,
    pub content_type: String,
    pub redirects: Vec<String>,
    pub final_url: String,
    #[serde(default, skip_serializing_if="Vec::is_empty")]
    pub redirect_evidence: Vec<serde_json::Value>,
    #[serde(skip)]
    pub body: Vec<u8>,
}
pub fn http_reason(code: u32) -> Option<&'static str> {
    match code {
        200 => None,
        404 => Some("noCandidate"),
        401 | 403 | 407 => Some("refusal"),
        429 => Some("rateLimit"),
        503 => Some("providerBusy"),
        _ => Some("providerError"),
    }
}
pub fn reply_reason(url: &str, reply: &Reply) -> Option<&'static str> {
    if reply.status == 503 {
        // CAA documents503 as its rate-limit response. MusicBrainz also uses503
        // for a busy server: do not infer rate limiting from status alone.
        let body = String::from_utf8_lossy(&reply.body).to_ascii_lowercase();
        if url.starts_with("https://coverartarchive.org/")
            || body.contains("rate limit")
            || body.contains("exceeding allowable request rate")
        {
            return Some("rateLimit");
        }
    }
    http_reason(reply.status)
}
#[cfg(test)]
mod http_tests {
    use super::*;
    #[test]
    fn musicbrainz_busy_and_rate_limit_bodies_are_distinct() {
        let mut r=Reply{status:503,content_type:"application/json".into(),redirects:vec![],final_url:String::new(), redirect_evidence:vec![],body:br#"{"error":"The MusicBrainz web server is currently busy. Please try again later."}"#.to_vec()};
        assert_eq!(
            reply_reason("https://musicbrainz.org/ws/2/recording?fmt=json", &r),
            Some("providerBusy")
        );
        r.body = b"exceeding allowable request rate".to_vec();
        assert_eq!(
            reply_reason("https://musicbrainz.org/ws/2/recording?fmt=json", &r),
            Some("rateLimit")
        );
        assert_eq!(
            reply_reason("https://coverartarchive.org/release/x/", &r),
            Some("rateLimit")
        );
    }
}
pub trait Transport {
    fn get(&mut self, url: &str, max_bytes: usize, cancel: &Path) -> Result<Reply, Fault>;
    fn take_origin(&mut self) -> Option<super::origin::LiveOrigin> {
        None
    }
    fn evidence_kind(&self) -> &'static str {
        "synthetic_fixture"
    }
}
/// Same desktop-session application gate, shared even by different workdirs.
/// Ephemeral kernel object only; no OS/proxy/security policy is modified.
pub struct RateGuard {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}
#[cfg(windows)]
impl Drop for RateGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Threading::ReleaseMutex(self.handle);
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}
pub fn network_gate() -> Result<RateGuard, Fault> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::{Foundation::*, System::Threading::*};
        let name: Vec<u16> = "Local\\MixtapeWorkbenchPublicCoverRateGate.v1"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return Err(fault("held", "session_rate_gate_unavailable"));
        }
        match WaitForSingleObject(handle, 0) {
            WAIT_OBJECT_0 => Ok(RateGuard { handle }),
            WAIT_ABANDONED_0 => {
                ReleaseMutex(handle);
                CloseHandle(handle);
                Err(fault("held", "session_rate_gate_abandoned"))
            }
            _ => {
                CloseHandle(handle);
                Err(fault("held", "session_network_writer_busy"))
            }
        }
    }
    #[cfg(not(windows))]
    {
        Ok(RateGuard {})
    }
}
#[cfg(all(test, windows))]
mod gate_tests {
    #[test]
    fn other_thread_cannot_overlap_public_network_gate() {
        let first = super::network_gate().unwrap();
        let reason = std::thread::spawn(|| super::network_gate().err().unwrap().reason)
            .join()
            .unwrap();
        assert_eq!(reason, "held");
        drop(first);
        assert!(super::network_gate().is_ok());
    }
}
pub struct PublicTransport {
    pub route: Route,
    pub timeout_ms: u32,
    last: Option<Instant>,
    origin: Option<super::origin::LiveOrigin>,
}
impl PublicTransport {
    pub fn new(route: Route) -> Self {
        Self {
            route,
            timeout_ms: 8000,
            last: None,
            origin: None,
        }
    }
}
impl Transport for PublicTransport {
    fn take_origin(&mut self) -> Option<super::origin::LiveOrigin> {
        self.origin.take()
    }
    fn evidence_kind(&self) -> &'static str {
        "authenticated_https"
    }
    fn get(&mut self, url: &str, max_bytes: usize, cancel: &Path) -> Result<Reply, Fault> {
        self.origin = None;
        if self.route == Route::Offline {
            return Err(fault("cacheMiss", "offline"));
        }
        if !super::public_url_allowed(url) {
            return Err(fault("refusal", "url_allowlist"));
        }
        if cancel.exists() {
            return Err(fault("cancelled", "before_request"));
        }
        if let Some(at) = self.last {
            let remaining = Duration::from_millis(1100).saturating_sub(at.elapsed());
            std::thread::sleep(remaining);
        }
        self.last = Some(Instant::now());
        if cancel.exists() {
            return Err(fault("cancelled", "rate_gate"));
        }
        #[cfg(windows)]
        {
            let reply = win::get(url, &self.route, self.timeout_ms, max_bytes, cancel)?;
            super::validate_reply_chain(url, &reply)?;
            self.origin = Some(super::origin::LiveOrigin::from_winhttp(
                url,
                &reply,
                &self.route,
            ));
            Ok(reply)
        }
        #[cfg(not(windows))]
        {
            let _ = max_bytes;
            Err(fault("unreachable", "windows_transport_required"))
        }
    }
}
#[cfg(windows)]
mod win {
    use super::*;
    use std::{
        ffi::c_void,
        mem::zeroed,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::{GetLastError, GlobalFree},
        Networking::WinHttp::*,
    };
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
    fn native(stage: &str) -> Fault {
        let code = unsafe { GetLastError() };
        Fault {
            reason: match code {
                12002 => "timeout",
                12007 | 12029 | 12030 | 12031 => "unreachable",
                5 | 12015 | 12175 => "refusal",
                _ => "transportError",
            }
            .into(),
            stage: stage.into(),
            native_code: Some(code),
            http_status: None, redirect:None,
        }
    }
    unsafe fn string(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while n < 8192 && *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
    pub(super) fn proxy() -> Result<String, Fault> {
        unsafe {
            let mut c: WINHTTP_CURRENT_USER_IE_PROXY_CONFIG = zeroed();
            if WinHttpGetIEProxyConfigForCurrentUser(&mut c) == 0 {
                return Err(native("proxy_config_read"));
            }
            let p = string(c.lpszProxy);
            let pac = !c.lpszAutoConfigUrl.is_null() || c.fAutoDetect != 0;
            for x in [c.lpszProxy, c.lpszProxyBypass, c.lpszAutoConfigUrl] {
                if !x.is_null() {
                    GlobalFree(x as *mut c_void);
                }
            }
            if p.is_empty() {
                return Err(fault(
                    if pac {
                        "proxyPacUnsupported"
                    } else {
                        "proxyConfigMissing"
                    },
                    "configured_proxy",
                ));
            }
            if p.contains('@') || p.contains(['\r', '\n']) {
                return Err(fault("refusal", "credential_proxy_not_supported"));
            }
            Ok(p)
        }
    }
    fn header(h: *mut c_void, kind: u32) -> String {
        unsafe {
            let mut b = vec![0u16; 4096];
            let mut n = (b.len() * 2) as u32;
            if WinHttpQueryHeaders(
                h,
                kind,
                null(),
                b.as_mut_ptr() as *mut c_void,
                &mut n,
                null_mut(),
            ) == 0
            {
                return String::new();
            }
            let n = (n as usize / 2).min(b.len());
            String::from_utf16_lossy(&b[..n])
                .trim_end_matches('\0')
                .into()
        }
    }
    pub(super) fn get(
        url: &str,
        route: &Route,
        timeout: u32,
        limit: usize,
        cancel: &Path,
    ) -> Result<Reply, Fault> {
        unsafe {
            let proxy = if *route == Route::Proxy {
                Some(wide(&proxy()?))
            } else {
                None
            };
            let ua = wide("HuaiDJWorkbench/0.7.0-desktop.1 (personal local metadata review)");
            let session = Handle(WinHttpOpen(
                ua.as_ptr(),
                if proxy.is_some() {
                    WINHTTP_ACCESS_TYPE_NAMED_PROXY
                } else {
                    WINHTTP_ACCESS_TYPE_NO_PROXY
                },
                proxy.as_ref().map_or(null(), |p| p.as_ptr()),
                null(),
                0,
            ));
            if session.0.is_null() {
                return Err(native("session"));
            }
            if WinHttpSetTimeouts(
                session.0,
                timeout as i32,
                timeout as i32,
                timeout as i32,
                timeout as i32,
            ) == 0
            {
                return Err(native("set_timeouts"));
            }
            let protocols =
                WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            if WinHttpSetOption(
                session.0,
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                &protocols as *const _ as *const c_void,
                4,
            ) == 0
            {
                return Err(native("tls_minimum"));
            }
            let mut current = url.to_string();
            let mut redirects = Vec::new();
            let mut redirect_evidence=Vec::new();
            for _ in 0..=4 {
                if !super::super::public_url_allowed(&current) {
                    return Err(fault("refusal", "redirect_allowlist"));
                }
                if cancel.exists() {
                    return Err(fault("cancelled", "request"));
                }
                let (host, path) = current
                    .strip_prefix("https://")
                    .and_then(|s| s.split_once('/'))
                    .ok_or_else(|| fault("refusal", "url"))?;
                let host = wide(host);
                let path = wide(&format!("/{path}"));
                let verb = wide("GET");
                let connection = Handle(WinHttpConnect(session.0, host.as_ptr(), 443, 0));
                if connection.0.is_null() {
                    return Err(native("connect"));
                }
                let request = Handle(WinHttpOpenRequest(
                    connection.0,
                    verb.as_ptr(),
                    path.as_ptr(),
                    null(),
                    null(),
                    null(),
                    WINHTTP_FLAG_SECURE,
                ));
                if request.0.is_null() {
                    return Err(native("request"));
                }
                let disabled = WINHTTP_DISABLE_REDIRECTS
                    | WINHTTP_DISABLE_COOKIES
                    | WINHTTP_DISABLE_AUTHENTICATION;
                if WinHttpSetOption(
                    request.0,
                    WINHTTP_OPTION_DISABLE_FEATURE,
                    &disabled as *const _ as *const c_void,
                    4,
                ) == 0
                {
                    return Err(native("disable_automatic"));
                }
                if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0 {
                    return Err(native("send"));
                }
                if WinHttpReceiveResponse(request.0, null_mut()) == 0 {
                    return Err(native("receive"));
                }
                let status = header(request.0, WINHTTP_QUERY_STATUS_CODE)
                    .parse::<u32>()
                    .map_err(|_| fault("providerError", "status"))?;
                if [301, 302, 303, 307, 308].contains(&status) {
                    let location = header(request.0, WINHTTP_QUERY_LOCATION);
                    let next=super::super::normalize_redirect(&current,&location).ok_or_else(||Fault{reason:"refusal".into(),stage:"redirect_allowlist".into(),native_code:None,http_status:Some(status),redirect:Some(serde_json::json!({"from":current,"location":location,"policy":super::super::REDIRECT_POLICY}))})?;
                    redirect_evidence.push(serde_json::json!({"from":current,"location":location,"request_url":next,"status":status,"policy":super::super::REDIRECT_POLICY}));
                    redirects.push(next.clone());
                    current = next;
                    continue;
                }
                let content_type = header(request.0, WINHTTP_QUERY_CONTENT_TYPE);
                let mut body = Vec::new();
                let mut buf = [0u8; 16384];
                let start = Instant::now();
                loop {
                    if cancel.exists() {
                        return Err(fault("cancelled", "read"));
                    }
                    if start.elapsed() > Duration::from_millis(timeout as u64) {
                        return Err(fault("timeout", "total_body"));
                    }
                    let mut read = 0;
                    if WinHttpReadData(
                        request.0,
                        buf.as_mut_ptr() as *mut c_void,
                        buf.len() as u32,
                        &mut read,
                    ) == 0
                    {
                        return Err(native("read"));
                    }
                    if read == 0 {
                        break;
                    }
                    if body.len() + read as usize > limit {
                        return Err(fault("bodyLimit", "read"));
                    }
                    body.extend_from_slice(&buf[..read as usize]);
                }
                return Ok(Reply {
                    status,
                    content_type,
                    redirects,
                    final_url: current, redirect_evidence,
                    body,
                });
            }
            Err(fault("refusal", "redirect_limit"))
        }
    }
}
pub fn proxy_summary() -> serde_json::Value {
    #[cfg(windows)]
    {
        match win::proxy() {
            Ok(p) => {
                serde_json::json!({"static_proxy_present":true,"configuration_sha256":super::acquisition::hash(p.as_bytes()),"credentials_used":false,"global_change":false})
            }
            Err(f) => {
                serde_json::json!({"static_proxy_present":false,"fault":f,"global_change":false})
            }
        }
    }
    #[cfg(not(windows))]
    {
        serde_json::json!({"static_proxy_present":false,"global_change":false})
    }
}
