//! Immutable provider cache and candidate lifecycle; never reads audio or writes DBs.
use super::{artist_credit, assess, transport::*, uuid};
use crate::{source_index::no_links, Metadata};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
pub fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
pub fn network_requests(result: &Value) -> u64 {
    result["observations"].as_array().into_iter().flatten().map(|o|o["network_requests"].as_u64().unwrap_or(u64::from(matches!(o["mode"].as_str(),Some("network" | "fetch"))))).sum()
}
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn io_fault(stage: &str) -> Fault {
    fault("cacheIO", stage)
}
pub fn write_new(p: &Path, b: &[u8]) -> Result<(), Fault> {
    no_links(p).map_err(|_| fault("refusal", "reparse_output"))?;
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .map_err(|_| io_fault("create_new"))?;
    f.write_all(b)
        .and_then(|_| f.sync_all())
        .map_err(|_| io_fault("write"))
}
pub fn save(p: &Path, v: &impl Serialize) -> Result<(), Fault> {
    write_new(
        p,
        &serde_json::to_vec_pretty(v).map_err(|_| fault("providerError", "serialize"))?,
    )
}
pub fn bounded_read(p: &Path, limit: usize) -> Result<Vec<u8>, Fault> {
    no_links(p).map_err(|_| fault("refusal", "reparse_input"))?;
    let f = fs::metadata(p).map_err(|_| io_fault("read"))?;
    if !f.is_file() || f.len() > limit as u64 {
        return Err(fault("bodyLimit", "cache_read"));
    }
    fs::read(p).map_err(|_| io_fault("read"))
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub track_id: String,
    pub uuid: String,
    pub raw_path: String,
    pub metadata: Metadata,
    pub protected: Value,
    pub inventory: PathBuf,
    pub inventory_sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema: String,
    pub target: Target,
    pub route: Route,
    pub cache: PathBuf,
    pub recording: Option<String>,
    pub release: Option<String>,
    pub cancel_marker: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_source: Option<SavedSourceRef>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedSourceRef {
    pub root: PathBuf,
    pub session: PathBuf,
    pub request_sha256: String,
    pub result_sha256: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CacheEntry {
    schema: String,
    url: String,
    observed_at: u64,
    route: Route,
    reply: Reply,
    body_sha256: String,
    network_evidence: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<super::origin::Seal>,
}
impl CacheEntry {
    fn payload(&self) -> Result<Value, Fault> {
        let mut v = serde_json::to_value(self)
            .map_err(|_| fault("providerError", "origin_cache_serialize"))?;
        v.as_object_mut().unwrap().remove("origin");
        Ok(v)
    }
    fn trusted(&self, root: &Path) -> Result<bool, Fault> {
        super::validate_reply_chain(&self.url, &self.reply)?;
        if let Some(proof) = &self.origin {
            super::origin::verify(root, "https_cache", &self.payload()?, proof)?;
            if self.network_evidence != "authenticated_https" || self.route == Route::Offline {
                return Err(fault("cacheTamper", "origin_cache_mode"));
            }
            Ok(true)
        } else if self.network_evidence == "authenticated_https" {
            Err(fault("originUnproven", "unsigned_https_cache"))
        } else {
            Ok(false)
        }
    }
}
/// Read-only exact zero-Transport outcome proof; does not authorize image or DB writes.
pub fn verify_cancelled_before_transport_outcome(root: &Path, cache: &Path, observation: &Value) -> Result<(),Fault> {
    for path in [root,cache] {
        crate::source_index::local_absolute(path).map_err(|_|fault("refusal","cancel_proof_path"))?;
        if !path.is_dir() {return Err(fault("refusal","cancel_proof_directory"));}
    }
    if !cache.starts_with(root) || cache==root {return Err(fault("refusal","cancel_proof_owned_cache"));}
    let cancel=root.join(".read-only-cancel-proof");
    let reader=Cache{root:cache,route:Route::Offline,observations:vec![],cancel:&cancel,gate_root:root};
    // Read only the concrete signed failure and its exact attempt ancestry. Never
    // ask Cache::get for a latest response, create a marker, or invoke Transport.
    reader.pinned_outcome(observation).map(|_|())
}
pub struct Cache<'a> {
    pub root: &'a Path,
    pub route: Route,
    pub observations: Vec<Value>,
    pub cancel: &'a Path,
    pub gate_root: &'a Path,
}
struct Gate(PathBuf);
impl Drop for Gate {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
#[cfg(test)]
std::thread_local! {
    // Same-thread seam at the exact committed-attempt / zero-transport boundary.
    static BEFORE_TRANSPORT_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
}
const CACHE_GENERATIONS: u64 = 64;
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyPins {
    reply: Option<String>,
    failure: Option<String>,
    legacy_failure: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CacheGeneration {
    schema: String,
    url: String,
    generation: u64,
    previous_sha256: Option<String>,
    legacy: LegacyPins,
    policy: String,
    kind: String,
    observed_at: u64,
    attempt_sha256: Option<String>,
    reply: Option<CacheEntry>,
    failure: Option<Value>,
    origin: Option<super::origin::Seal>,
}
impl CacheGeneration {
    fn payload(&self) -> Result<Value, Fault> {
        let mut v = serde_json::to_value(self).map_err(|_| io_fault("generation_serialize"))?;
        v.as_object_mut().unwrap().remove("origin");
        Ok(v)
    }
}
struct CachedReply {
    reply: Reply,
    observation: Value,
    age: u64,
}
struct CacheHistory {
    legacy: LegacyPins,
    reply: Option<CachedReply>,
    failure: Option<Value>,
    parser_note: Option<Value>,
    last: Option<CacheGeneration>,
    last_sha: Option<String>,
    sequence: u64,
}
fn generation_member(key: &str, sequence: u64) -> String {
    format!("{key}.g{sequence:06}.json")
}
fn cache_member_sequence(key: &str, member: &str) -> Result<u64, Fault> {
    if member == format!("{key}.json") { return Ok(0); }
    for n in 1..=CACHE_GENERATIONS {
        if member == generation_member(key,n) { return Ok(n); }
    }
    Err(fault("cacheTamper","cache_member_basename"))
}
fn checked_reply(cache: &Path, gate_root: &Path, url: &str, entry: CacheEntry, member: &str, raw: &[u8], limit: usize) -> Result<CachedReply, Fault> {
    if entry.schema != "mixtape.public-cover-cache.v1" || entry.url != url
        || entry.body_sha256.len()!=64 || !entry.body_sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(fault("cacheTamper","cache_binding"));
    }
    let trusted=entry.trusted(gate_root)?;
    let body=bounded_read(&cache.join(format!("{}.body",entry.body_sha256)),limit).map_err(|_|fault("cacheTamper","cache_body"))?;
    if hash(&body)!=entry.body_sha256 {return Err(fault("cacheTamper","cache_body_sha256"));}
    let age=now().checked_sub(entry.observed_at).ok_or_else(||fault("stale","cache_future_time"))?;
    let mut reply=entry.reply;
    reply.body=body;
    let observation=json!({"url":url,"mode":"cache","network_evidence":entry.network_evidence,"origin_verified":trusted,"original_route":entry.route,"observed_at":entry.observed_at,"age_seconds":age,"cache_member":member,"cache_member_sha256":hash(raw),"body_sha256":entry.body_sha256,"status":reply.status,"redirects":reply.redirects,"final_url":reply.final_url});
    Ok(CachedReply{reply,observation,age})
}
fn checked_failure(cache: &Path, gate_root: &Path, url: &str, raw: &[u8]) -> Result<Value, Fault> {
    let v:Value=serde_json::from_slice(raw).map_err(|_|fault("cacheTamper","saved_failure_json"))?;
    super::origin::check(gate_root,cache,"public_failed_url",&v)?;
    if v["url"]!=url {return Err(fault("cacheTamper","saved_failure_url"));}
    let _:Fault=serde_json::from_value(v["fault"].clone()).map_err(|_|fault("cacheTamper","saved_failure_fault"))?;
    Ok(v)
}
fn checked_generation(gate_root: &Path, url: &str, sequence: u64, previous: Option<&str>, legacy: &LegacyPins, raw: &[u8]) -> Result<CacheGeneration,Fault> {
    let g:CacheGeneration=serde_json::from_slice(raw).map_err(|_|fault("cacheTamper","generation_schema"))?;
    if g.schema!="mixtape.public-cover-cache-generation.v1" || g.url!=url || g.generation!=sequence
        || g.previous_sha256.as_deref()!=previous || &g.legacy!=legacy || g.policy!=super::REDIRECT_POLICY {
        return Err(fault("cacheTamper","generation_binding"));
    }
    let origin=g.origin.as_ref().ok_or_else(||fault("originUnproven","generation_unsigned"))?;
    super::origin::verify(gate_root,"https_cache_generation",&g.payload()?,origin)?;
    if g.observed_at>now() {return Err(fault("held","generation_future_time"));}
    match g.kind.as_str() {
        "attempt" if g.reply.is_none() && g.failure.is_none() && g.attempt_sha256.is_none()=>{},
        "reply" if g.reply.is_some() && g.failure.is_none() && g.attempt_sha256.as_deref()==previous=>{
            if g.reply.as_ref().unwrap().observed_at!=g.observed_at {return Err(fault("cacheTamper","generation_reply_time"));}
        },
        "failure" if g.reply.is_none() && g.failure.is_some() && g.attempt_sha256.as_deref()==previous=>{
            if g.failure.as_ref().unwrap()["observed_at"].as_u64()!=Some(g.observed_at) {return Err(fault("cacheTamper","generation_failure_time"));}
        },
        _=>return Err(fault("held","generation_unknown_kind")),
    }
    Ok(g)
}
fn history(cache: &Path, gate_root: &Path, url: &str, limit: usize, through: Option<u64>) -> Result<CacheHistory,Fault> {
    crate::source_index::local_absolute(cache).map_err(|_|fault("refusal","cache_absolute"))?;
    if !cache.starts_with(gate_root) {return Err(fault("refusal","cache_owned_scope"));}
    no_links(cache).map_err(|_|fault("refusal","cache_reparse"))?;
    let key=hash(url.as_bytes());
    if through.is_none() {
        let marker=cache.join(format!("{key}.publishing.json"));
        no_links(&marker).map_err(|_|fault("refusal","generation_publication_reparse"))?;
        if marker.exists() {
            checked_publication(cache,gate_root,url,&bounded_read(&marker,32768)?)?;
            return Err(fault("held","generation_publication_unknown"));
        }
    }
    let mut h=CacheHistory{legacy:LegacyPins::default(),reply:None,failure:None,parser_note:None,last:None,last_sha:None,sequence:0};
    let metadata=cache.join(format!("{key}.json"));
    if metadata.exists() {
        let raw=bounded_read(&metadata,32768)?;
        let entry=serde_json::from_slice(&raw).map_err(|_|fault("cacheTamper","cache_schema"))?;
        h.reply=Some(checked_reply(cache,gate_root,url,entry,&format!("{key}.json"),&raw,limit)?);
        h.legacy.reply=Some(hash(&raw));
    }
    let failed=cache.join(format!("{key}.failed.{}.json",super::REDIRECT_POLICY));
    if failed.exists() {let raw=bounded_read(&failed,32768)?;h.failure=Some(checked_failure(cache,gate_root,url,&raw)?);h.legacy.failure=Some(hash(&raw));}
    let legacy=cache.join(format!("{key}.failed.json"));
    if legacy.exists() {
        let raw=bounded_read(&legacy,32768)?;
        let v=checked_failure(cache,gate_root,url,&raw)?;
        h.legacy.legacy_failure=Some(hash(&raw));
        if h.failure.is_none() {
            let f:Fault=serde_json::from_value(v["fault"].clone()).unwrap();
            if super::parser_hold_changed(url,&f.stage) {
                h.parser_note=Some(json!({"url":url,"mode":"parser_policy_changed","old_fault":f,"old_hold_sha256":hash(&raw),"new_policy":super::REDIRECT_POLICY,"network_requests":0,"local_integrity_verified":true}));
            } else {h.failure=Some(v);}
        }
    }
    let bound=through.unwrap_or(CACHE_GENERATIONS);
    let mut gap=false;
    for n in 1..=bound {
        let member=generation_member(&key,n);
        let path=cache.join(&member);
        no_links(&path).map_err(|_|fault("refusal","generation_reparse"))?;
        if !path.exists() {gap=true;continue;}
        if gap {return Err(fault("held","generation_gap"));}
        let raw=bounded_read(&path,32768)?;
        let mut g=checked_generation(gate_root,url,n,h.last_sha.as_deref(),&h.legacy,&raw)?;
        let previous_kind=h.last.as_ref().map(|p|p.kind.as_str());
        if (g.kind=="attempt" && previous_kind==Some("attempt")) || (g.kind!="attempt" && previous_kind!=Some("attempt")) {
            return Err(fault("held","generation_attempt_chain"));
        }
        if let Some(entry)=g.reply.take() {
            h.reply=Some(checked_reply(cache,gate_root,url,entry,&member,&raw,limit)?);
            // Keep the full signed wrapper for subsequent chain validation/publication.
            g=serde_json::from_slice(&raw).map_err(|_|fault("cacheTamper","generation_schema"))?;
            h.failure=None;
        } else if let Some(v)=g.failure.as_ref() {
            h.failure=Some(checked_failure(cache,gate_root,url,&serde_json::to_vec(v).map_err(|_|io_fault("generation_failure"))?)?);
            h.reply=None;
        }
        h.sequence=n;h.last_sha=Some(hash(&raw));h.last=Some(g);
    }
    if through.is_none() {
        let overflow=cache.join(generation_member(&key,CACHE_GENERATIONS+1));
        no_links(&overflow).map_err(|_|fault("refusal","generation_reparse"))?;
        if overflow.exists() {return Err(fault("held","generation_limit"));}
    } else if h.sequence!=bound {return Err(fault("cacheTamper","cache_member_missing"));}
    Ok(h)
}
fn publish_generation(cache: &Path, gate_root: &Path, url: &str, h: &CacheHistory, kind: &str, reply: Option<CacheEntry>, failure: Option<Value>) -> Result<(String,String),Fault> {
    let n=h.sequence+1;
    if n>CACHE_GENERATIONS {return Err(fault("held","generation_limit"));}
    if (kind=="attempt" && h.last.as_ref().is_some_and(|g|g.kind=="attempt"))
        || (kind!="attempt" && h.last.as_ref().is_none_or(|g|g.kind!="attempt")) {
        return Err(fault("held","generation_attempt_chain"));
    }
    let observed_at=reply.as_ref().map(|r|r.observed_at).or_else(||failure.as_ref().and_then(|f|f["observed_at"].as_u64())).unwrap_or_else(now);
    let mut g=CacheGeneration{schema:"mixtape.public-cover-cache-generation.v1".into(),url:url.into(),generation:n,previous_sha256:h.last_sha.clone(),legacy:h.legacy.clone(),policy:super::REDIRECT_POLICY.into(),kind:kind.into(),observed_at,attempt_sha256:if kind=="attempt"{None}else{h.last_sha.clone()},reply,failure,origin:None};
    g.origin=Some(super::origin::seal(gate_root,"https_cache_generation",&g.payload()?)?);
    let raw=serde_json::to_vec_pretty(&g).map_err(|_|io_fault("generation_serialize"))?;
    let key=hash(url.as_bytes());
    let member=generation_member(&key,n);
    let publication=stage_generation(cache,gate_root,url,n,h.last_sha.as_deref(),&member,&raw)?;
    finish_generation(cache,gate_root,url,n,h,&publication,&raw)?;
    Ok((member,hash(&raw)))
}
struct GenerationPublication {
    temp:PathBuf,
    final_path:PathBuf,
    marker:PathBuf,
    marker_sha:String,
}
fn checked_publication(cache: &Path, gate_root: &Path, url: &str, raw: &[u8]) -> Result<Value,Fault> {
    let v:Value=serde_json::from_slice(raw).map_err(|_|fault("cacheTamper","generation_publication_json"))?;
    super::origin::check(gate_root,cache,"public_cache_publication",&v)?;
    let key=hash(url.as_bytes());
    let member=v["cache_member"].as_str().ok_or_else(||fault("held","generation_publication_member"))?;
    let sequence=cache_member_sequence(&key,member)?;
    let prev=v["previous_sha256"].as_str();
    let temp=v["temp_member"].as_str().ok_or_else(||fault("held","generation_publication_temp"))?;
    let hex=|s:&str|s.len()==64 && s.bytes().all(|b|b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if v["schema"]!="mixtape.public-cover-cache-publication.v1" || v["url"]!=url || v["owned_cache"]!=json!(cache)
        || sequence==0 || v["generation"].as_u64()!=Some(sequence)
        || v["observed_at"].as_u64().is_none_or(|t|t>now())
        || !v["member_sha256"].as_str().is_some_and(hex)
        || !(temp.starts_with(&format!("{key}.generation-temp-")) && temp.len()<160 && temp.bytes().all(|b|b.is_ascii_alphanumeric() || b".-".contains(&b)))
        || (sequence==1 && !v["previous_sha256"].is_null()) || (sequence>1 && !prev.is_some_and(hex)) {
        return Err(fault("held","generation_publication_binding"));
    }
    if sequence>1 && hash(&bounded_read(&cache.join(generation_member(&key,sequence-1)),32768)?)!=prev.unwrap() {
        return Err(fault("cacheTamper","generation_publication_previous"));
    }
    Ok(v)
}
fn stage_generation(cache: &Path, gate_root: &Path, url: &str, n: u64, previous: Option<&str>, member: &str, raw: &[u8]) -> Result<GenerationPublication,Fault> {
    let key=hash(url.as_bytes());
    if cache_member_sequence(&key,member)?!=n || n==0 {return Err(fault("held","generation_publication_member"));}
    let final_path=cache.join(member);
    no_links(&final_path).map_err(|_|fault("refusal","generation_reparse"))?;
    static TEMP_SEQUENCE:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
    let temp_member=format!("{key}.generation-temp-{}-{}-{}",std::process::id(),now(),TEMP_SEQUENCE.fetch_add(1,std::sync::atomic::Ordering::Relaxed));
    let temp=cache.join(&temp_member);
    let marker=cache.join(format!("{key}.publishing.json"));
    let mut v=json!({"schema":"mixtape.public-cover-cache-publication.v1","owned_cache":cache,"url":url,"generation":n,"cache_member":member,"member_sha256":hash(raw),"previous_sha256":previous,"temp_member":temp_member,"observed_at":now()});
    super::origin::stamp(gate_root,cache,"public_cache_publication",&mut v)?;
    save(&marker,&v)?;
    let marker_sha=hash(&bounded_read(&marker,32768)?);
    write_new(&temp,&raw)?;
    Ok(GenerationPublication{temp,final_path,marker,marker_sha})
}
fn finish_generation(cache: &Path, gate_root: &Path, url: &str, n: u64, h: &CacheHistory, publication: &GenerationPublication, raw: &[u8]) -> Result<(),Fault> {
    let marker_raw=bounded_read(&publication.marker,32768)?;
    if hash(&marker_raw)!=publication.marker_sha {return Err(fault("held","generation_publication_changed"));}
    let marker=checked_publication(cache,gate_root,url,&marker_raw)?;
    if marker["member_sha256"]!=hash(raw) || marker["cache_member"]!=publication.final_path.file_name().and_then(|s|s.to_str()).unwrap_or("")
        || marker["temp_member"]!=publication.temp.file_name().and_then(|s|s.to_str()).unwrap_or("") {
        return Err(fault("held","generation_publication_changed"));
    }
    checked_generation(gate_root,url,n,h.last_sha.as_deref(),&h.legacy,raw)?;
    if hash(&bounded_read(&publication.temp,32768)?)!=hash(raw) {return Err(fault("cacheTamper","generation_temp_changed"));}
    match fs::hard_link(&publication.temp,&publication.final_path) {
        Ok(())=>{},
        Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>{
            let winner=bounded_read(&publication.final_path,32768)?;
            checked_generation(gate_root,url,n,h.last_sha.as_deref(),&h.legacy,&winner)?;
            if winner!=raw {return Err(fault("held","generation_concurrent_winner"));}
        },
        Err(_)=>return Err(io_fault("generation_publish")),
    }
    // Only our exact, completed temporary file is removed; crash remnants are retained.
    no_links(&publication.temp).map_err(|_|fault("refusal","generation_temp_reparse"))?;
    if hash(&bounded_read(&publication.temp,32768)?)!=hash(raw) {return Err(fault("cacheTamper","generation_temp_changed"));}
    if hash(&bounded_read(&publication.final_path,32768)?)!=hash(raw) || hash(&bounded_read(&publication.marker,32768)?)!=publication.marker_sha {
        return Err(fault("held","generation_publication_changed"));
    }
    fs::remove_file(&publication.temp).map_err(|_|io_fault("generation_temp_remove"))?;
    fs::remove_file(&publication.marker).map_err(|_|io_fault("generation_publication_remove"))?;
    Ok(())
}
fn transient_ready(v: &Value) -> bool {
    transient_ready_at(v,now())
}
fn transient_ready_at(v: &Value, at: u64) -> bool {
    let Ok(f)=serde_json::from_value::<Fault>(v["fault"].clone()) else {return false};
    let Some(age)=v["observed_at"].as_u64().and_then(|t|at.checked_sub(t)) else{return false};
    age>=300 && f.redirect.is_none() && match f.reason.as_str() {
        "timeout"|"unreachable"=>f.http_status.is_none(),
        "rateLimit"=>f.http_status==Some(429),
        "providerBusy"=>f.http_status.is_some_and(|s|(500..=599).contains(&s)),
        _=>false,
    }
}
fn definite_before_transport_cancellation(v: &Value) -> bool {
    let Ok(f)=serde_json::from_value::<Fault>(v["fault"].clone()) else {return false};
    v["schema"]=="mixtape.public-failed-url.v1" && v["route"]=="direct"
        && v["network_evidence"]=="not_invoked"
        && v["observed_at"].as_u64().is_some_and(|at|at<=now())
        && f.reason=="cancelled" && f.stage=="before_transport"
        && f.native_code.is_none() && f.http_status.is_none() && f.redirect.is_none()
        && v["attempt_outcome"]==json!({"stage":"before_transport","transport_invoked":false,"network_requests":0})
}
fn saved_observation<'a>(observations: &'a [Value], url: &str, body: Option<&str>) -> Result<&'a Value,Fault> {
    let mut matches=observations.iter().filter(|o|o["url"]==url && o["cache_member_sha256"].is_string() && body.is_none_or(|sha|o["body_sha256"]==sha));
    let first=matches.next().ok_or_else(||fault("cacheTamper","saved_cache_observation_missing"))?;
    if matches.any(|other|["cache_member","cache_member_sha256","body_sha256","status","redirects","final_url","origin_verified"].iter().any(|key|first[*key]!=other[*key])) {
        return Err(fault("cacheTamper","saved_cache_observation_ambiguous"));
    }
    Ok(first)
}
fn cached_json(url: &str, reply: &Reply) -> Result<Value,Fault> {
    if let Some(reason)=reply_reason(url,reply) {return Err(Fault{reason:reason.into(),stage:"public_json".into(),native_code:None,http_status:Some(reply.status),redirect:None});}
    if !reply.content_type.contains("json") {return Err(fault("providerError","json_content_type"));}
    serde_json::from_slice(&reply.body).map_err(|_|fault("providerError","json_schema"))
}
impl Cache<'_> {
    fn ready(&mut self, url: &str, h: &CacheHistory) -> Result<Option<Reply>,Fault> {
        if h.last.as_ref().is_some_and(|g|g.kind=="attempt") {
            return Err(fault("held","generation_unfinished_attempt"));
        }
        if let Some(v)=h.failure.as_ref() {
            let f:Fault=serde_json::from_value(v["fault"].clone()).map_err(|_|fault("cacheTamper","saved_failure_fault"))?;
            // Only an exact, signed generation outcome from our pre-Transport branch is a
            // definite zero-request cancellation. Generic/legacy cancelled faults stay held.
            let cancelled_before_transport=h.last.as_ref().is_some_and(|g|
                g.kind=="failure" && g.failure.as_ref()==Some(v) && definite_before_transport_cancellation(v));
            if self.route==Route::Direct && (transient_ready(v) || cancelled_before_transport) {return Ok(None);}
            self.observations.push(json!({"url":url,"mode":"saved_failure","fault":f,"network_requests":0}));
            return Err(f);
        }
        if let Some(cached)=h.reply.as_ref() {
            if cached.age<=86400 {
                if let Some(note)=h.parser_note.as_ref(){self.observations.push(note.clone());}
                self.observations.push(cached.observation.clone());
                return Ok(Some(cached.reply.clone()));
            }
            if self.route!=Route::Direct || cached.observation["origin_verified"]!=true {
                return Err(fault("stale","cache_age"));
            }
            return Ok(None);
        }
        if self.route==Route::Offline {return Err(fault("cacheMiss","offline"));}
        Ok(None)
    }
    // This reads a cancellation outcome, never a provider response or image. Its
    // immutable member is verified through the original attempt chain, not latest.
    fn pinned_outcome(&self, observation: &Value) -> Result<Value,Fault> {
        crate::source_index::local_absolute(self.root).map_err(|_|fault("refusal","cache_absolute"))?;
        if !self.root.starts_with(self.gate_root) {return Err(fault("refusal","cache_owned_scope"));}
        let url=observation["url"].as_str().filter(|url|super::public_url_allowed(url)).ok_or_else(||fault("refusal","saved_outcome_url"))?;
        let key=hash(url.as_bytes());
        let member=observation["outcome_member"].as_str().ok_or_else(||fault("cacheTamper","saved_outcome_member"))?;
        let sequence=cache_member_sequence(&key,member)?;
        if sequence==0 {return Err(fault("cacheTamper","saved_outcome_member_kind"));}
        let pin=observation["outcome_member_sha256"].as_str().filter(|sha|sha.len()==64 && sha.bytes().all(|b|b.is_ascii_digit() || (b'a'..=b'f').contains(&b))).ok_or_else(||fault("cacheTamper","saved_outcome_pin"))?;
        if hash(&bounded_read(&self.root.join(member),32768)?)!=pin {return Err(fault("cacheTamper","saved_outcome_rebinding"));}
        let h=history(self.root,self.gate_root,url,8*1024*1024,Some(sequence))?;
        if h.last.as_ref().is_none_or(|g|g.kind!="failure") {return Err(fault("cacheTamper","saved_outcome_member_kind"));}
        let failure=h.failure.ok_or_else(||fault("cacheTamper","saved_outcome_failure"))?;
        if !definite_before_transport_cancellation(&failure)
            || observation["mode"]!="cancelled_before_transport" || observation["fault"]!=failure["fault"]
            || observation["transport_invoked"]!=false || observation["network_requests"]!=0
            || observation["network_evidence"]!="not_invoked"
            || observation.get("origin_verified").is_some()
            || ["cache_member","cache_member_sha256","body_sha256","status","redirects","final_url"].iter().any(|key|observation.get(*key).is_some()) {
            return Err(fault("cacheTamper","saved_outcome_semantics"));
        }
        Ok(failure)
    }
    fn pinned(&mut self, observation: &Value, limit: usize) -> Result<Reply,Fault> {
        crate::source_index::local_absolute(self.root).map_err(|_|fault("refusal","cache_absolute"))?;
        if !self.root.starts_with(self.gate_root) {return Err(fault("refusal","cache_owned_scope"));}
        let url=observation["url"].as_str().filter(|url|super::public_url_allowed(url)).ok_or_else(||fault("refusal","saved_cache_url"))?;
        let key=hash(url.as_bytes());
        let member=match observation.get("cache_member") {
            None=>format!("{key}.json"),
            Some(v)=>v.as_str().ok_or_else(||fault("cacheTamper","cache_member_type"))?.to_owned(),
        };
        let sequence=cache_member_sequence(&key,&member)?;
        let pin=observation["cache_member_sha256"].as_str().filter(|pin|pin.len()==64 && pin.bytes().all(|b|b.is_ascii_digit() || (b'a'..=b'f').contains(&b))).ok_or_else(||fault("cacheTamper","saved_cache_pin"))?;
        let raw=bounded_read(&self.root.join(&member),32768)?;
        if hash(&raw)!=pin {return Err(fault("cacheTamper","saved_cache_rebinding"));}
        let cached=if sequence==0 {
            let entry=serde_json::from_slice(&raw).map_err(|_|fault("cacheTamper","cache_schema"))?;
            checked_reply(self.root,self.gate_root,url,entry,&member,&raw,limit)?
        } else {
            let mut h=history(self.root,self.gate_root,url,limit,Some(sequence))?;
            if h.last.as_ref().is_none_or(|g|g.kind!="reply") {return Err(fault("cacheTamper","saved_cache_member_kind"));}
            h.reply.take().ok_or_else(||fault("cacheTamper","saved_cache_member_reply"))?
        };
        if cached.age>86400 {return Err(fault("stale","cache_age"));}
        for field in ["cache_member_sha256","body_sha256","status","redirects","final_url"] {
            if observation[field]!=cached.observation[field] {return Err(fault("cacheTamper","saved_reply_rebinding"));}
        }
        for field in ["origin_verified","observed_at","network_evidence"] {
            if observation.get(field).is_some() && observation[field]!=cached.observation[field] {
                return Err(fault("cacheTamper","saved_cache_provenance"));
            }
        }
        self.observations.push(cached.observation);
        Ok(cached.reply)
    }
    pub fn get(&mut self, url: &str, limit: usize, transport: &mut impl Transport) -> Result<Reply,Fault> {
        if !super::public_url_allowed(url) {return Err(fault("refusal","url_allowlist"));}
        if self.cancel.exists() {return Err(fault("cancelled","before_cache"));}
        let initial=history(self.root,self.gate_root,url,limit,None)?;
        if let Some(reply)=self.ready(url,&initial)? {return Ok(reply);}
        if initial.sequence>CACHE_GENERATIONS-2 {return Err(fault("held","generation_limit"));}
        fs::create_dir_all(self.root).map_err(|_|io_fault("cache_directory"))?;
        let gate=self.gate_root.join("public-cover-network.lock");
        no_links(&gate).map_err(|_|fault("refusal","network_gate"))?;
        let mut lock=OpenOptions::new().write(true).create_new(true).open(&gate).map_err(|_|fault("held","network_writer_busy_or_stale_lock"))?;
        lock.write_all(std::process::id().to_string().as_bytes()).map_err(|_|io_fault("network_gate"))?;
        let _guard=Gate(gate);
        let _session_guard=if transport.evidence_kind()=="authenticated_https"{Some(super::transport::network_gate()?)}else{None};
        std::thread::sleep(Duration::from_millis(1100));
        if self.cancel.exists() {return Err(fault("cancelled","before_transport"));}
        // Re-select under both gates: a completed response or hold published while waiting wins.
        let mut current=history(self.root,self.gate_root,url,limit,None)?;
        if let Some(reply)=self.ready(url,&current)? {return Ok(reply);}
        if current.sequence>CACHE_GENERATIONS-2 {return Err(fault("held","generation_limit"));}
        let key=hash(url.as_bytes());
        let refreshing=current.sequence>0 || current.legacy!=LegacyPins::default();
        if refreshing {
            publish_generation(self.root,self.gate_root,url,&current,"attempt",None,None)?;
            current=history(self.root,self.gate_root,url,limit,Some(current.sequence+1))?;
            #[cfg(test)]
            if let Some(hook)=BEFORE_TRANSPORT_TEST_HOOK.with(|slot|slot.borrow_mut().take()) {hook();}
        }
        if let Some(note)=current.parser_note.as_ref(){self.observations.push(note.clone());}
        if self.cancel.exists() {
            let cancelled=fault("cancelled","before_transport");
            if refreshing {
                // The Transport call below has not been entered. Close this exact signed
                // attempt with an immutable zero-GET outcome; publication faults remain held.
                let mut failed=json!({"schema":"mixtape.public-failed-url.v1","url":url,"fault":cancelled,"route":self.route,"observed_at":now(),"network_evidence":"not_invoked","redirect_policy":super::REDIRECT_POLICY,"attempt_outcome":{"stage":"before_transport","transport_invoked":false,"network_requests":0}});
                super::origin::stamp(self.gate_root,self.root,"public_failed_url",&mut failed)?;
                let (member,pin)=publish_generation(self.root,self.gate_root,url,&current,"failure",None,Some(failed))?;
                self.observations.push(json!({"url":url,"mode":"cancelled_before_transport","fault":cancelled,"transport_invoked":false,"network_requests":0,"network_evidence":"not_invoked","outcome_member":member,"outcome_member_sha256":pin}));
            }
            return Err(cancelled);
        }
        let result=(|| {
            let reply=transport.get(url,limit,self.cancel)?;
            super::validate_reply_chain(url,&reply)?;
            if let Some(reason)=reply_reason(url,&reply).filter(|r|*r!="noCandidate") {
                return Err(Fault{reason:reason.into(),stage:"public_json".into(),native_code:None,http_status:Some(reply.status),redirect:None});
            }
            let capability=transport.take_origin();
            let trusted=capability.as_ref().is_some_and(|proof|proof.matches(url,&reply,&self.route));
            if !trusted && transport.evidence_kind()=="authenticated_https" {return Err(fault("originUnproven","transport_capability_missing"));}
            let sha=hash(&reply.body);
            let body=self.root.join(format!("{sha}.body"));
            if body.exists() {
                if hash(&bounded_read(&body,limit)?)!=sha {return Err(fault("cacheTamper","existing_body"));}
            } else {write_new(&body,&reply.body)?;}
            let observed=capability.as_ref().filter(|_|trusted).map(|p|p.observed_at()).unwrap_or_else(now);
            let mut entry=CacheEntry{schema:"mixtape.public-cover-cache.v1".into(),url:url.into(),observed_at:observed,route:self.route.clone(),reply:reply.clone(),body_sha256:sha.clone(),network_evidence:transport.evidence_kind().into(),origin:None};
            // Store bodies once by SHA; the entry stores only the response headers/chain.
            entry.reply.body.clear();
            if trusted {entry.origin=Some(super::origin::seal(self.gate_root,"https_cache",&entry.payload()?)?);}
            let (member,pin)=if refreshing {
                publish_generation(self.root,self.gate_root,url,&current,"reply",Some(entry),None)?
            } else {
                let member=format!("{key}.json");
                let metadata=self.root.join(&member);
                if [200,404].contains(&reply.status) {save(&metadata,&entry)?;}
                (member,if metadata.exists(){Some(hash(&bounded_read(&metadata,32768)?))}else{None}.unwrap_or_default())
            };
            self.observations.push(json!({"url":url,"mode":"network","network_evidence":transport.evidence_kind(),"origin_verified":trusted,"cache_member":member,"cache_member_sha256":if pin.is_empty(){None}else{Some(pin)},"route":self.route,"observed_at":observed,"body_sha256":sha,"status":reply.status,"redirects":reply.redirects,"final_url":reply.final_url}));
            Ok(reply)
        })();
        if let Err(f)=&result {
            let mut failed=json!({"schema":"mixtape.public-failed-url.v1","url":url,"fault":f,"route":self.route,"observed_at":now(),"network_evidence":transport.evidence_kind(),"redirect_policy":super::REDIRECT_POLICY});
            let saved=if refreshing || f.reason!="cancelled" {
                super::origin::stamp(self.gate_root,self.root,"public_failed_url",&mut failed).and_then(|()|{
                    if refreshing {publish_generation(self.root,self.gate_root,url,&current,"failure",None,Some(failed)).map(|_|())}
                    else {save(&self.root.join(format!("{key}.failed.{}.json",super::REDIRECT_POLICY)),&failed)}
                })
            } else {Ok(())};
            self.observations.push(json!({"url":url,"mode":"attempt","fault":f,"network_requests":1}));
            saved?;
        }
        result
    }
    pub fn json(&mut self, url: &str, t: &mut impl Transport) -> Result<Value, Fault> {
        let r = self.get(url, 2 * 1024 * 1024, t)?;
        cached_json(url,&r)
    }
}
pub fn percent(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
fn quoted(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .flat_map(|c| {
            if ['\\', '"'].contains(&c) {
                vec!['\\', c]
            } else {
                vec![c]
            }
        })
        .collect()
}
pub fn query_url(m: &Metadata) -> Result<String, Fault> {
    let title = m
        .title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| fault("identityUncertain", "missing_public_title"))?;
    if title.len() > 512 || m.artists.is_empty() || m.artists.iter().any(|s| s.len() > 512) {
        return Err(fault("identityUncertain", "public_metadata_bounds"));
    }
    let q = format!(
        "recording:\"{}\" AND artist:\"{}\"",
        quoted(title),
        quoted(&m.artists.join(" & "))
    );
    Ok(format!(
        "https://musicbrainz.org/ws/2/recording?query={}&limit=5&fmt=json",
        percent(&q)
    ))
}
fn release_browse_url(id:&str,offset:usize)->String {
    format!("https://musicbrainz.org/ws/2/release?recording={id}&limit=100&offset={offset}&fmt=json")
}
fn release_page(page:&Value,offset:usize)->Result<&Vec<Value>,Fault> {
    let rows=page["releases"].as_array().ok_or_else(||fault("providerError","release_browse_rows"))?;
    let count=page["release-count"].as_u64().ok_or_else(||fault("providerError","release_browse_count"))?;
    let ids=rows.iter().filter_map(|r|r["id"].as_str()).collect::<std::collections::BTreeSet<_>>();
    if page["release-offset"].as_u64()!=Some(offset as u64) || rows.len()>100 || ids.len()!=rows.len() || rows.iter().any(|r|!r["id"].as_str().is_some_and(uuid)) || rows.len() as u64!=count.saturating_sub(offset as u64).min(100) {
        return Err(fault("providerError","release_browse_page_binding"));
    }
    Ok(rows)
}
pub fn run(
    request: &Request,
    out: &Path,
    gate_root: &Path,
    t: &mut impl Transport,
) -> Result<Value, Fault> {
    owned_path(gate_root, out)?;
    owned_path(gate_root, &request.cache)?;
    owned_path(gate_root, &request.cancel_marker)?;
    if request.previous_source.is_some() {
        previous_source(request)?;
    }
    if request.schema != "mixtape.public-cover-request.v1" {
        return Err(fault("refusal", "request_schema"));
    }
    super::validate_windows_path(&request.target.raw_path)
        .map_err(|_| fault("refusal", "windows_illegal_path"))?;
    let mut c = Cache {
        root: &request.cache,
        route: request.route.clone(),
        observations: vec![],
        cancel: &request.cancel_marker,
        gate_root,
    };
    let mut partial = json!({});
    let result = (|| -> Result<Value, Fault> {
        let url = query_url(&request.target.metadata)?;
        let search = c.json(&url, t)?;
        let records = search["recordings"]
            .as_array()
            .ok_or_else(|| fault("providerError", "search_recordings"))?;
        if records.len() > 5 {
            return Err(fault("providerError", "search_limit"));
        }
        let mut candidates=records.iter().map(|r|json!({"recording_id":r["id"],"title":r["title"],"artist":artist_credit(r),"disambiguation":r["disambiguation"],"length_ms":r["length"],"releases":r["releases"],"assessment":assess(&request.target.metadata,r,None),"raw_provider":r})).collect::<Vec<_>>();
        partial["recordings"] = json!(&candidates);
        let Some(id) = &request.recording else {
            return Ok(
                json!({"status":if candidates.is_empty(){"noCandidate"}else{"identityUncertain"},"recordings":candidates,"images":[],"summary_text":"录音候选已取得。请选择精确录音与发行；搜索分数和同名不证明本地发行身份。"}),
            );
        };
        let r = records
            .iter()
            .find(|r| r["id"].as_str() == Some(id))
            .ok_or_else(|| {
                fault(
                    "identityUncertain",
                    "selected_recording_not_in_frozen_search",
                )
            })?;
        if !uuid(id) {return Err(fault("refusal","recording_uuid"));}
        let mut release_members=r["releases"].as_array().cloned().unwrap_or_default();
        if request.release.as_deref().is_none_or(|selected|!release_members.iter().any(|v|v["id"]==selected)) {
            let mut pages=vec![];
            for offset in (0..500).step_by(100) {
                let page=c.json(&release_browse_url(id,offset),t)?;
                let rows=release_page(&page,offset)?;
                if offset==0 {release_members.clear();}
                if pages.first().is_some_and(|p:&Value|p["release-count"]!=page["release-count"]) || rows.iter().any(|r|release_members.iter().any(|old|old["id"]==r["id"])) {return Err(fault("providerError","release_browse_changed_or_duplicate"));}
                release_members.extend(rows.iter().cloned());
                let count=page["release-count"].as_u64().unwrap();pages.push(page);
                if release_members.len() as u64>=count {break;}
            }
            let count=pages[0]["release-count"].as_u64().unwrap();
            if let Some(candidate)=candidates.iter_mut().find(|v|v["recording_id"]==*id) {
                candidate["releases"]=json!(&release_members);
                candidate["release_list"]=json!({"basis":"authenticated_recording_browse","returned":release_members.len(),"provider_count":count,"complete":release_members.len() as u64==count,"bound":500});
            }
            partial["recordings"]=json!(&candidates);
        }
        if request.release.is_none() {
            return Ok(json!({"status":"identityUncertain","recordings":candidates,"images":[],"summary_text":"已载入所选录音的发行列表（最多 500 项）；请选择精确发行，不自动套用图片。"}));
        }
        let release = request
            .release
            .as_deref()
            .filter(|s| uuid(s))
            .ok_or_else(|| fault("identityUncertain", "exact_release_required"))?;
        if !uuid(id)
            || !release_members.iter().any(|v| v["id"].as_str() == Some(release))
        {
            return Err(fault(
                "identityUncertain",
                "release_not_in_recording_candidates",
            ));
        }
        let release_url=format!("https://musicbrainz.org/ws/2/release/{release}?inc=recordings%2Bartist-credits%2Blabels%2Brelease-groups&fmt=json");
        let release_v = c.json(&release_url, t)?;
        if release_v["id"].as_str() != Some(release) {
            return Err(fault("providerError", "release_id_binding"));
        }
        let assessment = assess(&request.target.metadata, r, Some(&release_v));
        partial["recording"] = r.clone();
        partial["release"] = release_v.clone();
        partial["assessment"] = assessment.clone();
        if assessment["state"] == "wrong" {
            return Ok(
                json!({"status":"wrong","recordings":candidates,"recording":r,"release":release_v,"assessment":assessment,"images":[],"summary_text":"录音/版本/发行存在明确冲突，保留证据并停止图片关联。"}),
            );
        }
        let caa_url = format!("https://coverartarchive.org/release/{release}/");
        let caa = c.json(&caa_url, t)?;
        let asserted_release = caa["release"].as_str().unwrap_or("");
        if ![
            format!("https://musicbrainz.org/release/{release}"),
            format!("http://musicbrainz.org/release/{release}"),
        ]
        .contains(&asserted_release.to_string())
        {
            return Err(fault("providerError", "art_release_binding"));
        }
        let art = caa["images"]
            .as_array()
            .ok_or_else(|| fault("providerError", "art_images"))?;
        let mut images = vec![];
        for im in art
            .iter()
            .filter(|v| v["approved"] == true && v["front"] == true)
            .take(3)
        {
            let aid = im["id"]
                .as_str()
                .map(str::to_string)
                .or_else(|| im["id"].as_u64().map(|n| n.to_string()))
                .ok_or_else(|| fault("providerError", "art_id"))?;
            if aid.is_empty() || aid.len() > 32 || !aid.bytes().all(|b| b.is_ascii_digit()) {
                return Err(fault("providerError", "art_id"));
            }
            // Request the documented release/id thumbnail, never an arbitrary URL from JSON.
            let image_url = format!("https://coverartarchive.org/release/{release}/{aid}-500.jpg");
            let reply = c.get(&image_url, 8 * 1024 * 1024, t)?;
            if let Some(reason) = reply_reason(&image_url, &reply) {
                return Err(Fault {
                    reason: reason.into(),
                    stage: "image".into(),
                    http_status: Some(reply.status), redirect:None,
                    native_code: None,
                });
            }
            let (mime, width, height) = crate::validate_image(&reply.body)
                .ok_or_else(|| fault("providerError", "image_decode"))?;
            if !reply.content_type.starts_with("image/") {
                return Err(fault("providerError", "image_content_type"));
            }
            let image = out.join(format!(
                "candidate-{aid}.{}",
                if mime == "image/png" { "png" } else { "jpg" }
            ));
            write_new(&image, &reply.body)?;
            images.push(json!({"image_id":aid,"path":image,"sha256":hash(&reply.body),"mime":mime,"width":width,"height":height,"provider":"Cover Art Archive","provider_front_asserted":true,"provider_approved_asserted":true,"front_role_verified":false,"verified_identifier":false,"release_id":release,"recording_id":id,"recording_source_url":format!("https://musicbrainz.org/recording/{id}"),"release_source_url":format!("https://musicbrainz.org/release/{release}"),"art_source_url":caa_url,"image_request_url":image_url,"image_final_url":reply.final_url,"provider_art_record":im,"artwork_rights":"copyright retained by rightsholder; redistribution license unknown; personal local review only","identity_state":"identityUncertain"}));
        }
        Ok(
            json!({"status":if images.is_empty(){"noCandidate"}else{"identityUncertain"},"recordings":candidates,"recording":r,"release":release_v,"assessment":assessment,"images":images,"summary_text":"发行图片已取得。provider front/approved、图片解码与本地发行身份分别记录；需明确人工复核后才可准备隔离库关联。"}),
        )
    })();
    let mut v = match result {
        Ok(v) => v,
        Err(f) => {
            partial["status"] = json!(f.reason);
            partial["fault"] = json!(f);
            partial["images"] = json!([]);
            partial["summary_text"]=json!("未取得可关联图片；已取得录音/发行线索保留，图片 held。原始失败已记录，不会自动换路线、重试或按标题套用封面。");
            partial
        }
    };
    v["schema"] = json!("mixtape.public-cover-result.v1");
    v["target"] = json!(&request.target);
    v["selected_recording_id"] = json!(&request.recording);
    v["selected_release_id"] = json!(&request.release);
    v["request_sha256"] = json!(hash(
        &serde_json::to_vec(request)
            .map_err(|_| fault("providerError", "request_serialization"))?
    ));
    v["observations"] = json!(c.observations);
    v["network_requests"] = json!(network_requests(&v));
    v["redirect_policy"] = json!(super::REDIRECT_POLICY);
    v["route"] = json!(request.route);
    v["audio_network"] = json!(false);
    v["manual_metadata_network"] = json!(false);
    v["source_write"] = json!(false);
    v["formal_DB_write"] = json!(false);
    v["verified_identifier"] = json!(false);
    v["review_state"] = json!("pending");
    v["acquisition_evidence"] = json!(if c
        .observations
        .iter()
        .any(|o| o["network_evidence"] == "synthetic_fixture")
    {
        "synthetic_fixture"
    } else if !c.observations.is_empty()
        && c.observations.iter().filter(|o|o["mode"]!="parser_policy_changed").all(|o| o["origin_verified"] == true)
    {
        "public_https_or_no_candidate"
    } else {
        "unverified_cache_or_no_candidate"
    });
    super::origin::stamp(gate_root, out, "public_source_result", &mut v)?;
    save(&out.join("source-result.json"), &v)?;
    Ok(v)
}

fn owned_path(root: &Path, p: &Path) -> Result<(), Fault> {
    crate::source_index::local_absolute(root).map_err(|_| fault("refusal", "owned_origin_root"))?;
    crate::source_index::local_absolute(p).map_err(|_| fault("refusal", "owned_origin_path"))?;
    if !p.starts_with(root) || p == root {
        return Err(fault("refusal", "origin_path_outside_root"));
    }
    Ok(())
}

/// Common CLI/desktop/review/writer saved-state check. No network or writes.
pub fn validate_saved(
    root: &Path,
    dir: &Path,
    request: &Request,
    result: &Value,
) -> Result<(), Fault> {
    owned_path(root, dir)?;
    owned_path(root, &request.cache)?;
    owned_path(root, &request.cancel_marker)?;
    super::origin::check(root, dir, "public_source_result", result)?;
    if result["schema"] != "mixtape.public-cover-result.v1"
        || result["target"] != json!(request.target)
        || result["request_sha256"]
            != json!(hash(
                &serde_json::to_vec(request).map_err(|_| fault("cacheTamper", "saved_request"))?
            ))
        || result["verified_identifier"] != false
    {
        return Err(fault("cacheTamper", "saved_request_result_binding"));
    }
    let observations = result["observations"]
        .as_array()
        .ok_or_else(|| fault("cacheTamper", "saved_observations"))?;
    let authenticated = result["acquisition_evidence"] == "public_https_or_no_candidate";
    if authenticated
        && (observations.is_empty() || observations.iter().filter(|o|o["mode"]!="parser_policy_changed").any(|o| o["origin_verified"] != true))
    {
        return Err(fault("originUnproven", "saved_origin_claim"));
    }
    let cancel = dir.join(".no-network-validation");
    let mut c = Cache {
        root: &request.cache,
        route: Route::Offline,
        observations: vec![],
        cancel: &cancel,
        gate_root: root,
    };
    let images = result["images"]
        .as_array()
        .ok_or_else(|| fault("cacheTamper", "saved_images"))?;
    let notes=observations.iter().filter(|o|o["mode"]=="parser_policy_changed").count();
    if observations.len().saturating_sub(notes) > 11 || notes>4 || images.len() > 3 {
        return Err(fault("cacheTamper", "saved_limits"));
    }
    for o in observations {
        if o["mode"]=="parser_policy_changed" {
            let url=o["url"].as_str().ok_or_else(||fault("cacheTamper","saved_parser_url"))?;
            let old_path=request.cache.join(format!("{}.failed.json",hash(url.as_bytes())));
            let raw=bounded_read(&old_path,32768)?;
            let old:Value=serde_json::from_slice(&raw).map_err(|_|fault("cacheTamper","saved_parser_hold"))?;
            super::origin::check(root,&request.cache,"public_failed_url",&old)?;
            if o["old_hold_sha256"]!=hash(&raw) || old["url"]!=url || old["fault"]!=o["old_fault"] || o["new_policy"]!=super::REDIRECT_POLICY || !super::parser_hold_changed(url,old["fault"]["stage"].as_str().unwrap_or("")) || o["network_requests"]!=0 {
                return Err(fault("cacheTamper","saved_parser_hold_binding"));
            }
            continue;
        }
        if o["mode"]=="cancelled_before_transport" || o.get("outcome_member").is_some() || o.get("outcome_member_sha256").is_some() {
            let failure=c.pinned_outcome(o)?;
            if !images.is_empty() || result["status"]!="cancelled" || result["fault"]!=failure["fault"]
                || result["network_requests"].as_u64()!=Some(network_requests(result)) || authenticated {
                return Err(fault("cacheTamper","saved_outcome_result_binding"));
            }
            continue;
        }
        if o["cache_member_sha256"].is_string() {
            // Saved URL has to be a string; the reply itself is bound by the
            // recorded hashes below, so nothing else reads this value here.
            o["url"]
                .as_str()
                .ok_or_else(|| fault("cacheTamper", "saved_url"))?;
            let reply = c.pinned(o, 8 * 1024 * 1024)?;
            if json!(hash(&reply.body)) != o["body_sha256"]
                || json!(reply.status) != o["status"]
                || json!(reply.final_url) != o["final_url"]
                || json!(reply.redirects) != o["redirects"]
            {
                return Err(fault("cacheTamper", "saved_reply_rebinding"));
            }
            if authenticated
                && c.observations
                    .last()
                    .is_none_or(|v| v["origin_verified"] != true)
            {
                return Err(fault("originUnproven", "saved_cache_origin"));
            }
        } else if !images.is_empty() {
            return Err(fault("originUnproven", "saved_image_without_cache_chain"));
        }
    }
    if !images.is_empty() {
        let rec = request
            .recording
            .as_deref()
            .filter(|id| uuid(id))
            .ok_or_else(|| fault("cacheTamper", "saved_recording"))?;
        let release = request
            .release
            .as_deref()
            .filter(|id| uuid(id))
            .ok_or_else(|| fault("cacheTamper", "saved_release"))?;
        let assessment = assess(
            &request.target.metadata,
            &result["recording"],
            Some(&result["release"]),
        );
        if result["recording"]["id"] != rec
            || result["release"]["id"] != release
            || result["assessment"] != assessment
            || assessment["state"] == "wrong"
        {
            return Err(fault("cacheTamper", "saved_identity_semantics"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for im in images {
            let id = im["image_id"]
                .as_str()
                .filter(|id| {
                    !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_digit())
                })
                .ok_or_else(|| fault("cacheTamper", "saved_image_id"))?;
            let url = format!("https://coverartarchive.org/release/{release}/{id}-500.jpg");
            if !seen.insert(id)
                || im["image_request_url"] != url
                || im["release_id"] != release
                || im["recording_id"] != rec
                || im["front_role_verified"] != false
                || im["verified_identifier"] != false
                || im["provider_front_asserted"] != true
                || im["provider_approved_asserted"] != true
            {
                return Err(fault("cacheTamper", "saved_image_binding"));
            }
            let path = Path::new(
                im["path"]
                    .as_str()
                    .ok_or_else(|| fault("cacheTamper", "saved_image_path"))?,
            );
            owned_path(dir, path)?;
            let bytes = bounded_read(path, 8 * 1024 * 1024)?;
            let (mime, w, h) = crate::validate_image(&bytes)
                .ok_or_else(|| fault("cacheTamper", "saved_image_decode"))?;
            if im["sha256"] != hash(&bytes)
                || im["mime"] != mime
                || im["width"] != w
                || im["height"] != h
            {
                return Err(fault("cacheTamper", "saved_image_bytes"));
            }
            let body_sha=hash(&bytes);
            let observation=saved_observation(observations,&url,Some(&body_sha))?;
            let reply = c.pinned(observation, 8 * 1024 * 1024)?;
            if hash(&reply.body) != hash(&bytes) || im["image_final_url"] != reply.final_url {
                return Err(fault("cacheTamper", "saved_image_cache_bytes"));
            }
        }
    }
    Ok(())
}

// One immutable read-only predecessor. Its existing origin remains in its own
// workspace: no key/cache copy, new signature, recursive ancestry or apply authority.
fn previous_source(request: &Request) -> Result<Option<(Request, Value, PathBuf)>, Fault> {
    let Some(reference) = &request.previous_source else {
        return Ok(None);
    };
    let (old, result) = super::origin::load_saved(&reference.root, &reference.session)?;
    if old.previous_source.is_some()
        || json!(old.target) != json!(request.target)
        || hash(&bounded_read(
            &reference.session.join("source-request.json"),
            4 * 1024 * 1024,
        )?) != reference.request_sha256
        || hash(&bounded_read(
            &reference.session.join("source-result.json"),
            16 * 1024 * 1024,
        )?) != reference.result_sha256
    {
        return Err(fault("cacheTamper", "saved_source_reference_binding"));
    }
    Ok(Some((old, result, reference.root.clone())))
}
pub fn source_reference(
    root: &Path,
    dir: &Path,
    request: &Request,
) -> Result<SavedSourceRef, Fault> {
    if let Some(reference) = &request.previous_source {
        previous_source(request)?;
        return Ok(reference.clone());
    }
    // Caller has loaded this session through origin::load_saved. Binding is checked
    // again whenever the reference is read or a new source run begins.
    Ok(SavedSourceRef {
        root: root.into(),
        session: dir.into(),
        request_sha256: hash(&bounded_read(
            &dir.join("source-request.json"),
            4 * 1024 * 1024,
        )?),
        result_sha256: hash(&bounded_read(
            &dir.join("source-result.json"),
            16 * 1024 * 1024,
        )?),
    })
}
/// Read-only presentation after common saved-origin/request/cache checks.
/// Result/proof bytes stay unchanged; this value cannot authorize review or apply.
pub fn saved_view(
    root: &Path,
    dir: &Path,
    request: &Request,
    result: &Value,
) -> Result<Value, Fault> {
    validate_saved(root, dir, request, result)?;
    let previous = previous_source(request)?;
    let (metadata_request, metadata_result, metadata_root) = previous
        .as_ref()
        .map(|(q, v, p)| (q, v, p.as_path()))
        .unwrap_or((request, result, root));
    let cancel = dir.join(".saved-view-read-only");
    let mut cache = Cache {
        root: &metadata_request.cache,
        route: Route::Offline,
        observations: vec![],
        cancel: &cancel,
        gate_root: metadata_root,
    };
    let mut observed_json = |url: &str| -> Result<Option<Value>, Fault> {
        if !metadata_result["observations"].as_array().is_some_and(|v| {
            v.iter().any(|o| {
                o["url"] == url
                    && o["origin_verified"] == true
                    && o["status"] == 200
                    && o["cache_member_sha256"].is_string()
            })
        }) {
            return Ok(None);
        }
        let observations=metadata_result["observations"].as_array().ok_or_else(||fault("cacheTamper","saved_observations"))?;
        let observation=saved_observation(observations,url,None)?;
        let reply=cache.pinned(observation,2*1024*1024)?;
        let value=cached_json(url,&reply)?;
        if cache
            .observations
            .last()
            .is_none_or(|o| o["origin_verified"] != true)
        {
            return Err(fault("originUnproven", "saved_view_cache_origin"));
        }
        Ok(Some(value))
    };
    let search = if let Ok(url) = query_url(&request.target.metadata) {
        observed_json(&url)?.unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let release = if let Some(id) = request.release.as_deref().filter(|id| uuid(id)) {
        observed_json(&format!("https://musicbrainz.org/ws/2/release/{id}?inc=recordings%2Bartist-credits%2Blabels%2Brelease-groups&fmt=json"))?.filter(|v|v["id"]==id)
    } else {
        None
    };
    let mut records=search["recordings"].as_array().into_iter().flatten().take(5).filter(|r|r["id"].as_str().is_some_and(uuid)).map(|r|json!({"recording_id":r["id"],"title":r["title"],"artist":artist_credit(r),"releases":r["releases"].as_array().into_iter().flatten().filter(|v|v["id"].as_str().is_some_and(uuid)).take(20).map(|v|json!({"id":v["id"],"title":v["title"],"date":v["date"],"country":v["country"],"metadata_state":"authenticated_search_summary"})).collect::<Vec<_>>(),"assessment":assess(&request.target.metadata,r,None),"metadata_state":"authenticated_cache","eligible":false})).collect::<Vec<_>>();
    if let Some(id) = &request.recording {
        let mut browsed=vec![];
        let mut provider_count=None;
        for offset in (0..500).step_by(100) {
            let Some(page)=observed_json(&release_browse_url(id,offset))? else {break};
            let rows=release_page(&page,offset)?;
            if provider_count.is_some_and(|count|Some(count)!=page["release-count"].as_u64()) || rows.iter().any(|r|browsed.iter().any(|old:&Value|old["id"]==r["id"])) {return Err(fault("cacheTamper","saved_release_browse_changed_or_duplicate"));}
            provider_count=page["release-count"].as_u64();
            browsed.extend(rows.iter().map(|r|json!({"id":r["id"],"title":r["title"],"date":r["date"],"country":r["country"],"metadata_state":"authenticated_recording_browse"})));
            if Some(browsed.len() as u64)==provider_count {break;}
        }
        let at = if let Some(at) = records.iter().position(|r| r["recording_id"] == *id) {
            at
        } else {
            let member = release
                .as_ref()
                .and_then(|v| v["media"].as_array())
                .into_iter()
                .flatten()
                .flat_map(|m| m["tracks"].as_array().into_iter().flatten())
                .map(|t| &t["recording"])
                .find(|r| r["id"] == *id);
            records.push(json!({"recording_id":id,"title":member.map(|r|r["title"].clone()).unwrap_or(json!("保存录音 ID（未解析 / held）")),"artist":member.map(artist_credit),"releases":[],"assessment":{"state":"unknown","verified_identifier":false},"metadata_state":if member.is_some(){"authenticated_exact_release_member"}else{"unresolved"},"held_reason":if member.is_some(){"local_recording_identity_unverified"}else{"no_authenticated_observed_recording_metadata"},"eligible":false}));
            records.len() - 1
        };
        if let Some(count)=provider_count {
            records[at]["release_list"]=json!({"basis":"authenticated_recording_browse","returned":browsed.len(),"provider_count":count,"complete":browsed.len() as u64==count,"bound":500});
            records[at]["releases"]=json!(browsed);
        }
        if let Some(rid) = &request.release {
            let releases = records[at]["releases"]
                .as_array_mut()
                .ok_or_else(|| fault("providerError", "saved_view_releases"))?;
            let full = release.as_ref().filter(|v| v["id"] == *rid);
            let existing = releases.iter().position(|r| r["id"] == *rid);
            if full.is_some() || existing.is_none() {
                let row = json!({"id":rid,"title":full.map(|v|v["title"].clone()).unwrap_or(json!("保存发行 ID（未解析 / held）")),"date":full.map(|v|v["date"].clone()),"country":full.map(|v|v["country"].clone()),"metadata_state":if full.is_some(){"authenticated_cache"}else{"unresolved"},"held_reason":if full.is_some(){"local_release_identity_unverified"}else{"no_authenticated_observed_release_metadata"},"eligible":false});
                if let Some(n) = existing {
                    releases[n] = row
                } else {
                    releases.push(row)
                }
            }
        }
    }
    Ok(
        json!({"schema":"mixtape.public-cover-saved-view.v1","display_only":true,"request_selection_integrity_verified":true,"selected_recording_id":request.recording,"selected_release_id":request.release,"selection_basis":"saved_request_bound_by_existing_verified_result_origin","recordings":records,"images":result["images"],"status":result["status"],"fault":result["fault"],"saved_failure":{"status":metadata_result["status"],"fault":metadata_result["fault"]},"metadata_basis":"authenticated_observed_cache_only_or_explicit_unresolved_saved_ID","metadata_from_previous_source":previous.is_some(),"target":request.target,"verified_identifier":false,"front_role_verified":false,"eligible":false,"source_write":false,"network_requests":0}),
    )
}

#[cfg(all(test,windows))]
pub(crate) mod controlled_cancel_fixture {
    use super::*;
    pub(crate) fn metadata(index:u64)->Metadata{
        Metadata{title:Some(format!("Controlled Song {index} (DJ Remix)")),artists:vec![format!("Controlled Artist {index}")],album:Some(format!("Controlled Album {index}")),version:Some("DJ Remix".into()),duration_ms:Some(200000+index*1000),..Default::default()}
    }
    pub(crate) fn unit_root()->PathBuf{
        static NEXT:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
        let root=std::env::temp_dir().join(format!("cancel-proof-sdk-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed)));
        assert!(root.to_string_lossy().to_ascii_lowercase().starts_with("f:"),"controlled fixture must stay on F");no_links(&root).unwrap();fs::create_dir(&root).unwrap();root
    }
    pub(crate) fn generate(root:&Path,cache:&Path,m:&Metadata,index:u64)->(PathBuf,Value){
        no_links(cache).unwrap();if !cache.exists(){fs::create_dir(cache).unwrap();}
        let term=percent(&format!("{} {} {}",m.artists.join(" & "),m.title.as_deref().unwrap(),m.album.as_deref().unwrap()));
        let url=format!("https://music.163.com/api/search/get/web?s={term}&type=1&offset=0&total=true&limit=8");
        // Controlled prior local-integrity fixture, never a real HTTPS observation.
        // Only the NEW cancellation proof below is emitted by actual Cache/search.
        let mut prior=json!({"schema":"mixtape.public-failed-url.v1","url":url,"fault":fault("timeout","controlled_prior_timeout_not_https"),"route":"direct","observed_at":now()-301,"network_evidence":"synthetic_fixture","redirect_policy":super::super::REDIRECT_POLICY});
        super::super::origin::stamp(root,cache,"public_failed_url",&mut prior).unwrap();save(&cache.join(format!("{}.failed.{}.json",hash(url.as_bytes()),super::super::REDIRECT_POLICY)),&prior).unwrap();
        let session=root.join(format!("catalogue-cancel-{index}"));fs::create_dir(&session).unwrap();let marker=session.join("cancel.json");let hook_marker=marker.clone();
        BEFORE_TRANSPORT_TEST_HOOK.with(|slot|*slot.borrow_mut()=Some(Box::new(move||save(&hook_marker,&json!({"cancel_requested":true})).unwrap())));
        struct NeverTransport(usize);
        impl Transport for NeverTransport{fn get(&mut self,_:&str,_:usize,_:&Path)->Result<Reply,Fault>{self.0+=1;panic!("controlled typed cancellation must never enter Transport");}}
        let mut transport=NeverTransport(0);
        let result=crate::online_cover::search(m,&session,cache,root,&marker,Route::Direct,&mut transport).unwrap();
        assert_eq!(transport.0,0);assert_eq!(result["status"],"cancelled");assert_eq!(result["network_requests"],0);assert_eq!(result["ready_images"],0);assert!(result["candidates"].as_array().unwrap().is_empty());
        let obs=result["observations"].as_array().unwrap();assert_eq!(obs.len(),1);assert_eq!(obs[0]["mode"],"cancelled_before_transport");
        // Existing private verifier proves the fixture is real product output. The new
        // public APIs remain RED and are deliberately not prerequisites for export.
        let reader=Cache{root:cache,route:Route::Offline,observations:vec![],cancel:&marker,gate_root:root};reader.pinned_outcome(&obs[0]).unwrap();
        crate::online_cover::verify_result(root,&session,&result).unwrap();(session,result)
    }
    pub(crate) fn install_refusal_stopper(root:&Path,cache:&Path,m:&Metadata,index:u64)->usize{
        struct Mock403(usize);
        impl Transport for Mock403{fn get(&mut self,_:&str,_:usize,_:&Path)->Result<Reply,Fault>{self.0+=1;let mut f=fault("refusal","controlled_mock_403_not_https");f.http_status=Some(403);Err(f)}}
        let out=root.join(format!("cache-stopper-{index}"));fs::create_dir(&out).unwrap();let mut transport=Mock403(0);
        let result=crate::online_cover::search(m,&out,cache,root,&out.join("cancel.json"),Route::Direct,&mut transport).unwrap();assert_eq!(result["ready_images"],0);assert_eq!(transport.0,3);transport.0
    }
    pub(crate) fn immutable_json_files(root:&Path)->Vec<Value>{
        fn walk(root:&Path,dir:&Path,depth:usize,files:&mut Vec<Value>){
            assert!(depth<=3);let mut paths=fs::read_dir(dir).unwrap().map(|e|e.unwrap().path()).collect::<Vec<_>>();paths.sort();
            for p in paths{no_links(&p).unwrap();assert!(p.starts_with(root));if p.is_dir(){walk(root,&p,depth+1,files);}else if p.extension().is_some_and(|e|e=="json"){let raw=bounded_read(&p,32*1024*1024).unwrap();files.push(json!({"path":p,"sha256":hash(&raw),"bytes":raw.len()}));assert!(files.len()<=80);}}
        }
        let mut files=vec![];walk(root,root,0,&mut files);files
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn shared_cancel_api_accepts_actual_catalogue_zero_transport_outcome(){
        let root=controlled_cancel_fixture::unit_root();let cache=root.join("online-cover-cache");let m=controlled_cancel_fixture::metadata(1);
        let(_,result)=controlled_cancel_fixture::generate(&root,&cache,&m,1);let obs=&result["observations"][0];
        verify_cancelled_before_transport_outcome(&root,&cache,obs).unwrap();
    }
    #[cfg(windows)]
    #[test]
    fn shared_cancel_api_rejects_changed_concrete_outcome_and_legacy_or_invoked_claims(){
        let root=controlled_cancel_fixture::unit_root();let cache=root.join("online-cover-cache");let m=controlled_cancel_fixture::metadata(1);
        let(_,result)=controlled_cancel_fixture::generate(&root,&cache,&m,1);let obs=&result["observations"][0];
        for(field,value)in[("outcome_member",json!("../outside.json")),("outcome_member_sha256",json!("0".repeat(64))),("mode",json!("attempt")),("transport_invoked",json!(true)),("network_requests",json!(1)),("fault",json!(fault("cancelled","transport_entered_cancelled")))]{let mut bad=obs.clone();bad[field]=value;assert!(verify_cancelled_before_transport_outcome(&root,&cache,&bad).is_err(),"{field}");}
        let mut legacy=obs.clone();legacy.as_object_mut().unwrap().remove("outcome_member_sha256");assert!(verify_cancelled_before_transport_outcome(&root,&cache,&legacy).is_err());
    }
    #[cfg(windows)]
    #[test]
    #[ignore = "Controlled bridge producer; explicit fresh F output required; no actual HTTPS"]
    fn actual_catalogue_cancel_fixture_export(){
        let output=PathBuf::from(std::env::var("MIXTAPE_CANCEL_PROOF_FIXTURE_OUTPUT").expect("fresh F fixture output required"));
        crate::source_index::local_absolute(&output).unwrap();assert!(output.to_string_lossy().to_ascii_lowercase().starts_with("f:"));no_links(&output).unwrap();fs::create_dir(&output).expect("fixture output must be fresh");
        let root=output.join("owned-state");fs::create_dir(&root).unwrap();let cache=root.join("online-cover-cache");let mut rows=vec![];let mut mock403_calls=0;
        for index in 1..=2{let metadata=controlled_cancel_fixture::metadata(index);let(session,result)=controlled_cancel_fixture::generate(&root,&cache,&metadata,index);let result_file=session.join("online-result.json");let raw=fs::read(&result_file).unwrap();let obs=result["observations"][0].clone();let typed_member=cache.join(obs["outcome_member"].as_str().unwrap());let before=fs::read(&typed_member).unwrap();
            mock403_calls+=controlled_cancel_fixture::install_refusal_stopper(&root,&cache,&metadata,index);assert_eq!(fs::read(&typed_member).unwrap(),before);
            let reader=Cache{root:&cache,route:Route::Offline,observations:vec![],cancel:&session.join("cancel.json"),gate_root:&root};reader.pinned_outcome(&obs).unwrap();
            rows.push(json!({"object_ref":format!("sdk-row-{index}"),"track_id":format!("sdk-track-{index}"),"uuid":format!("sdk-uuid-{index}"),"metadata":metadata,"result_session":session,"result_file":{"path":result_file,"sha256":hash(&raw),"bytes":raw.len()},"typed_observations":result["observations"]}));
        }
        let manifest=json!({"schema":"mixtape.controlled-cancel-proof-fixture.v1","root":root,"cache":cache,"rows":rows,"immutable_files":controlled_cancel_fixture::immutable_json_files(&root),"network":"synthetic","SDK_transport_counts":{"typed_cancel_phase":0,"refusal_stopper_mock_calls":mock403_calls,"actual_public_gets":0},"proof_basis":"actual catalogue::search and existing private pinned_outcome; new public APIs NOT_VERIFIED","cache_key_copied":false,"source_write":false,"rb_write":false,"public_API_pass_claim":false});
        save(&output.join("CONTROLLED_CANCEL_PROOF_FIXTURE.json"),&manifest).unwrap();
    }
    #[cfg(windows)]
    struct RecoveryReply(usize);
    #[cfg(windows)]
    impl Transport for RecoveryReply {
        fn get(&mut self, url: &str, _: usize, _: &Path) -> Result<Reply, Fault> {
            self.0 += 1;
            Ok(Reply {
                status: 200,
                content_type: "application/json".into(),
                redirects: vec![],
                final_url: url.into(),
                redirect_evidence: vec![],
                body: br#"{"generation":"fresh"}"#.to_vec(),
            })
        }
    }
    #[cfg(windows)]
    fn recovery_cache_fixture(url: &str, observed_at: u64) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let root = dir();
        let cache = root.join("cache");
        fs::create_dir(&cache).unwrap();
        let body = br#"{"generation":"prior"}"#;
        let body_sha = hash(body);
        write_new(&cache.join(format!("{body_sha}.body")), body).unwrap();
        let mut entry = CacheEntry {
            schema: "mixtape.public-cover-cache.v1".into(),
            url: url.into(),
            observed_at,
            route: Route::Direct,
            reply: Reply {
                status: 200,
                content_type: "application/json".into(),
                redirects: vec![],
                final_url: url.into(),
                redirect_evidence: vec![],
                body: vec![],
            },
            body_sha256: body_sha,
            network_evidence: "authenticated_https".into(),
            origin: None,
        };
        // Locally authored integrity fixture, as in protected_cache_covers_all_response_and_origin_fields;
        // this does not assert a real provider response or obtain an HTTPS capability.
        entry.origin = Some(super::super::origin::seal(&root, "https_cache", &entry.payload().unwrap()).unwrap());
        let metadata = cache.join(format!("{}.json", hash(url.as_bytes())));
        save(&metadata, &entry).unwrap();
        (root.clone(), cache, root.join("cancel.json"), metadata)
    }
    #[cfg(windows)]
    fn recovery_hold_fixture(url: &str, observed_at: Option<u64>, reason: &str, status: Option<u32>) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let root = dir();
        let cache = root.join("cache");
        fs::create_dir(&cache).unwrap();
        let mut prior_fault = fault(reason, "prior_request_fault");
        prior_fault.http_status = status;
        let mut hold = json!({
            "schema":"mixtape.public-failed-url.v1", "url":url, "fault":prior_fault,
            "route":"direct", "network_evidence":"synthetic_fixture",
            "redirect_policy":super::super::REDIRECT_POLICY
        });
        if let Some(observed_at) = observed_at { hold["observed_at"] = json!(observed_at); }
        super::super::origin::stamp(&root, &cache, "public_failed_url", &mut hold).unwrap();
        let file = cache.join(format!("{}.failed.{}.json", hash(url.as_bytes()), super::super::REDIRECT_POLICY));
        save(&file, &hold).unwrap();
        (root.clone(), cache, root.join("cancel.json"), file)
    }
    #[cfg(windows)]
    #[test]
    fn direct_refreshes_expired_verified_cache_without_overwriting_prior_bytes() {
        let url = "https://musicbrainz.org/ws/2/recording?query=expired-cache-recovery&fmt=json";
        let (root, cache, cancel, metadata) = recovery_cache_fixture(url, now() - 86401);
        let prior_metadata = fs::read(&metadata).unwrap();
        let prior_body = cache.join(format!("{}.body", hash(br#"{"generation":"prior"}"#)));
        let prior_body_bytes = fs::read(&prior_body).unwrap();
        let mut transport = RecoveryReply(0);
        let mut c = Cache { root:&cache, route:Route::Direct, observations:vec![], cancel:&cancel, gate_root:&root };
        assert_eq!(c.get(url, 1024, &mut transport).unwrap().body, br#"{"generation":"fresh"}"#);
        assert_eq!(transport.0, 1);
        assert_eq!(network_requests(&json!({"observations":c.observations})), 1);
        assert_eq!(fs::read(&metadata).unwrap(), prior_metadata);
        assert_eq!(fs::read(&prior_body).unwrap(), prior_body_bytes);
        for route in [Route::Direct, Route::Offline] {
            let mut reopened = Cache { root:&cache, route, observations:vec![], cancel:&cancel, gate_root:&root };
            assert_eq!(reopened.get(url, 1024, &mut NoNetwork).unwrap().body, br#"{"generation":"fresh"}"#);
            assert_eq!(network_requests(&json!({"observations":reopened.observations})), 0);
        }
        assert_eq!(fs::read(&metadata).unwrap(), prior_metadata);
    }
    #[cfg(windows)]
    #[test]
    fn direct_recovers_transient_hold_after_backoff_without_overwriting_prior_bytes() {
        for (reason, status) in [("timeout", None), ("unreachable", None), ("rateLimit", Some(429)), ("providerBusy", Some(503))] {
            let url = format!("https://musicbrainz.org/ws/2/recording?query={reason}-hold-recovery&fmt=json");
            let (root, cache, cancel, hold) = recovery_hold_fixture(&url, Some(now() - 301), reason, status);
            let prior_hold = fs::read(&hold).unwrap();
            let mut transport = RecoveryReply(0);
            let mut c = Cache { root:&cache, route:Route::Direct, observations:vec![], cancel:&cancel, gate_root:&root };
            assert_eq!(c.get(&url, 1024, &mut transport).unwrap().body, br#"{"generation":"fresh"}"#);
            assert_eq!(transport.0, 1, "{reason}");
            assert_eq!(network_requests(&json!({"observations":c.observations})), 1, "{reason}");
            assert_eq!(fs::read(&hold).unwrap(), prior_hold, "{reason}");
            let mut reopened = Cache { root:&cache, route:Route::Offline, observations:vec![], cancel:&cancel, gate_root:&root };
            assert_eq!(reopened.get(&url, 1024, &mut NoNetwork).unwrap().body, br#"{"generation":"fresh"}"#);
            assert_eq!(network_requests(&json!({"observations":reopened.observations})), 0);
            assert_eq!(fs::read(&hold).unwrap(), prior_hold, "{reason}");
        }
    }
    #[cfg(windows)]
    #[test]
    fn direct_refresh_failure_saves_new_hold_and_counts_only_the_new_attempt() {
        struct Timeout(usize);
        impl Transport for Timeout {
            fn get(&mut self, _: &str, _: usize, _: &Path) -> Result<Reply, Fault> {
                self.0 += 1;
                Err(fault("timeout", "new_attempt_timeout"))
            }
        }
        let url = "https://musicbrainz.org/ws/2/recording?query=recovery-fails-again&fmt=json";
        let (root, cache, cancel, hold) = recovery_hold_fixture(url, Some(now() - 301), "timeout", None);
        let prior_hold = fs::read(&hold).unwrap();
        let mut transport = Timeout(0);
        let mut c = Cache { root:&cache, route:Route::Direct, observations:vec![], cancel:&cancel, gate_root:&root };
        assert_eq!(c.get(url, 1024, &mut transport).unwrap_err().stage, "new_attempt_timeout");
        assert_eq!(transport.0, 1);
        assert_eq!(network_requests(&json!({"observations":c.observations})), 1);
        assert_eq!(fs::read(&hold).unwrap(), prior_hold);
        let mut reopened = Cache { root:&cache, route:Route::Direct, observations:vec![], cancel:&cancel, gate_root:&root };
        assert_eq!(reopened.get(url, 1024, &mut NoNetwork).unwrap_err().stage, "new_attempt_timeout");
        assert_eq!(network_requests(&json!({"observations":reopened.observations})), 0);
        assert_eq!(fs::read(&hold).unwrap(), prior_hold);
    }
    #[cfg(windows)]
    #[test]
    fn cache_recovery_preserves_offline_backoff_permanent_and_unknown_holds() {
        for (route, observed_at, reason, status) in [
            (Route::Direct, Some(now()), "timeout", None),
            (Route::Offline, Some(now() - 301), "timeout", None),
            (Route::Direct, Some(now() + 3600), "timeout", None),
            (Route::Direct, None, "timeout", None),
            (Route::Direct, Some(now() - 301), "refusal", Some(403)),
            (Route::Direct, Some(now() - 301), "held", None),
        ] {
            let url = "https://musicbrainz.org/ws/2/recording?query=retained-hold&fmt=json";
            let (root, cache, cancel, hold) = recovery_hold_fixture(url, observed_at, reason, status);
            let before = fs::read(&hold).unwrap();
            let mut c = Cache { root:&cache, route, observations:vec![], cancel:&cancel, gate_root:&root };
            assert!(c.get(url, 1024, &mut NoNetwork).is_err());
            assert_eq!(network_requests(&json!({"observations":c.observations})), 0);
            assert_eq!(fs::read(&hold).unwrap(), before);
        }
    }
    #[cfg(windows)]
    #[test]
    fn direct_cache_recovery_rejects_future_tampered_or_cancelled_inputs_before_transport() {
        let url = "https://musicbrainz.org/ws/2/recording?query=unsafe-cache-recovery&fmt=json";
        let (root, cache, cancel, _) = recovery_cache_fixture(url, now() + 3600);
        let mut c = Cache { root:&cache, route:Route::Direct, observations:vec![], cancel:&cancel, gate_root:&root };
        assert_eq!(c.get(url, 1024, &mut NoNetwork).unwrap_err().reason, "stale");
        let (root, cache, cancel, _) = recovery_cache_fixture(url, now() - 86401);
        fs::write(cache.join(format!("{}.body", hash(br#"{"generation":"prior"}"#))), b"controlled tamper").unwrap();
        let mut c = Cache { root:&cache, route:Route::Direct, observations:vec![], cancel:&cancel, gate_root:&root };
        assert_eq!(c.get(url, 1024, &mut NoNetwork).unwrap_err().reason, "cacheTamper");
        let (root, cache, cancel, metadata) = recovery_cache_fixture(url, now() - 86401);
        let mut altered:Value = serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
        altered["observed_at"] = json!(now() - 86402);
        fs::write(&metadata, serde_json::to_vec(&altered).unwrap()).unwrap();
        let mut c = Cache { root:&cache, route:Route::Direct, observations:vec![], cancel:&cancel, gate_root:&root };
        assert!(c.get(url, 1024, &mut NoNetwork).is_err());
        let (root, cache, cancel, hold) = recovery_hold_fixture(url, Some(now() - 301), "timeout", None);
        let mut altered:Value = serde_json::from_slice(&fs::read(&hold).unwrap()).unwrap();
        altered["observed_at"] = json!(now() - 302);
        fs::write(&hold, serde_json::to_vec(&altered).unwrap()).unwrap();
        let mut c = Cache { root:&cache, route:Route::Direct, observations:vec![], cancel:&cancel, gate_root:&root };
        assert!(c.get(url, 1024, &mut NoNetwork).is_err());
        let (root, cache, cancel, _) = recovery_cache_fixture(url, now() - 86401);
        write_new(&cancel, b"cancel").unwrap();
        let mut c = Cache { root:&cache, route:Route::Direct, observations:vec![], cancel:&cancel, gate_root:&root };
        assert_eq!(c.get(url, 1024, &mut NoNetwork).unwrap_err().reason, "cancelled");
    }
    #[cfg(windows)]
    fn synthetic_entry(cache:&Path,url:&str,body:&[u8],observed_at:u64)->CacheEntry {
        let sha=hash(body);
        let path=cache.join(format!("{sha}.body"));
        if !path.exists(){write_new(&path,body).unwrap();}
        CacheEntry{schema:"mixtape.public-cover-cache.v1".into(),url:url.into(),observed_at,route:Route::Direct,reply:Reply{status:200,content_type:"application/json".into(),redirects:vec![],final_url:url.into(),redirect_evidence:vec![],body:vec![]},body_sha256:sha,network_evidence:"synthetic_fixture".into(),origin:None}
    }
    #[cfg(windows)]
    fn synthetic_cache(url:&str,observed_at:u64)->(PathBuf,PathBuf,PathBuf) {
        let root=dir();let cache=root.join("cache");fs::create_dir(&cache).unwrap();
        let entry=synthetic_entry(&cache,url,br#"{"generation":"prior"}"#,observed_at);
        save(&cache.join(format!("{}.json",hash(url.as_bytes()))),&entry).unwrap();
        (root.clone(),cache,root.join("cancel"))
    }
    #[cfg(windows)]
    fn append_synthetic_response(root:&Path,cache:&Path,url:&str) {
        let h=history(cache,root,url,1024,None).unwrap();
        publish_generation(cache,root,url,&h,"attempt",None,None).unwrap();
        let h=history(cache,root,url,1024,Some(h.sequence+1)).unwrap();
        let entry=synthetic_entry(cache,url,br#"{"generation":"fresh"}"#,now());
        publish_generation(cache,root,url,&h,"reply",Some(entry),None).unwrap();
    }
    #[cfg(windows)]
    fn append_synthetic_failure(root:&Path,cache:&Path,url:&str,observed_at:u64) {
        let h=history(cache,root,url,1024,None).unwrap();
        publish_generation(cache,root,url,&h,"attempt",None,None).unwrap();
        let h=history(cache,root,url,1024,Some(h.sequence+1)).unwrap();
        let mut v=json!({"schema":"mixtape.public-failed-url.v1","url":url,"fault":fault("timeout","later_synthetic_failure"),"route":"direct","observed_at":observed_at,"network_evidence":"synthetic_fixture","redirect_policy":super::super::REDIRECT_POLICY});
        super::super::origin::stamp(root,cache,"public_failed_url",&mut v).unwrap();
        publish_generation(cache,root,url,&h,"failure",None,Some(v)).unwrap();
    }
    #[cfg(windows)]
    #[test]
    fn concrete_synthetic_pins_keep_old_and_new_bodies_after_later_success_and_failure() {
        let url="https://musicbrainz.org/ws/2/recording?query=concrete-pins&fmt=json";
        let (root,cache,cancel)=synthetic_cache(url,now());
        let mut c=Cache{root:&cache,route:Route::Offline,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut NoNetwork).unwrap().body,br#"{"generation":"prior"}"#);
        let mut old=c.observations[0].clone();old.as_object_mut().unwrap().remove("cache_member"); // Legacy signed observations had no member field.
        append_synthetic_response(&root,&cache,url);
        let mut c=Cache{root:&cache,route:Route::Offline,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut NoNetwork).unwrap().body,br#"{"generation":"fresh"}"#);
        let new=c.observations[0].clone();
        assert_eq!(new["origin_verified"],false);assert_eq!(old["origin_verified"],false);
        append_synthetic_failure(&root,&cache,url,now());
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut NoNetwork).unwrap_err().stage,"later_synthetic_failure");
        assert_eq!(c.pinned(&old,1024).unwrap().body,br#"{"generation":"prior"}"#);
        assert_eq!(c.pinned(&new,1024).unwrap().body,br#"{"generation":"fresh"}"#);
        let observations=vec![old.clone(),new.clone()];
        let old_image_observation=saved_observation(&observations,url,old["body_sha256"].as_str()).unwrap();
        assert_eq!(c.pinned(old_image_observation,1024).unwrap().body,br#"{"generation":"prior"}"#);
        assert!(saved_observation(&observations,url,None).is_err());
        assert_eq!(network_requests(&json!({"observations":c.observations})),0);
    }
    #[cfg(windows)]
    #[test]
    fn concrete_pin_rejects_bad_member_sha_body_origin_and_clock_without_transport() {
        let url="https://musicbrainz.org/ws/2/recording?query=bad-concrete-pins&fmt=json";
        let (root,cache,cancel)=synthetic_cache(url,now());
        let mut c=Cache{root:&cache,route:Route::Offline,observations:vec![],cancel:&cancel,gate_root:&root};
        c.get(url,1024,&mut NoNetwork).unwrap();let pin=c.observations[0].clone();
        for (field,value) in [("cache_member",json!("../outside.json")),("cache_member",json!("F:\\outside.json")),("cache_member",json!(generation_member(&hash(url.as_bytes()),65))),("cache_member_sha256",json!("0".repeat(64))),("body_sha256",json!("0".repeat(64))),("origin_verified",json!(true)),("observed_at",json!(now()+3600))] {
            let mut bad=pin.clone();bad[field]=value;
            assert!(c.pinned(&bad,1024).is_err(),"{field}");
        }
        assert_eq!(network_requests(&json!({"observations":c.observations})),0);
        let (root,cache,cancel)=synthetic_cache(url,now()-86401);
        let file=cache.join(format!("{}.json",hash(url.as_bytes())));let raw=fs::read(&file).unwrap();
        let mut expired=pin.clone();expired["cache_member_sha256"]=json!(hash(&raw));expired["observed_at"]=json!(now()-86401);
        let mut c=Cache{root:&cache,route:Route::Offline,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.pinned(&expired,1024).unwrap_err().reason,"stale");
        let (root,cache,cancel)=synthetic_cache(url,now()+3600);
        let raw=fs::read(cache.join(format!("{}.json",hash(url.as_bytes())))).unwrap();expired["cache_member_sha256"]=json!(hash(&raw));
        let mut c=Cache{root:&cache,route:Route::Offline,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.pinned(&expired,1024).unwrap_err().reason,"stale");
    }
    #[test]
    fn transient_backoff_is_exact_and_does_not_accept_unknown_redirect_or_http_faults() {
        let at=10000;
        for (reason,status,ready) in [("timeout",None,true),("unreachable",None,true),("rateLimit",Some(429),true),("providerBusy",Some(503),true),("held",None,false),("refusal",Some(403),false),("providerBusy",None,false),("rateLimit",Some(403),false)] {
            let mut f=fault(reason,"controlled_fault");f.http_status=status;
            let mut v=json!({"fault":f,"observed_at":at-299});assert!(!transient_ready_at(&v,at));
            v["observed_at"]=json!(at-300);assert_eq!(transient_ready_at(&v,at),ready,"{reason}");
            v["fault"]["redirect"]=json!({"unknown_redirect":true});assert!(!transient_ready_at(&v,at));
        }
        for observed in [Value::Null,json!("9700"),json!(at+1)] {assert!(!transient_ready_at(&json!({"fault":fault("timeout","unknown_time"),"observed_at":observed}),at));}
    }
    #[cfg(windows)]
    #[test]
    fn generation_gap_tamper_pending_and_exhaustion_never_call_transport() {
        let url="https://musicbrainz.org/ws/2/recording?query=generation-holds&fmt=json";let key=hash(url.as_bytes());
        let (root,cache,cancel)=synthetic_cache(url,now());
        write_new(&cache.join(generation_member(&key,2)),b"gap fixture").unwrap();
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut NoNetwork).unwrap_err().stage,"generation_gap");
        let (root,cache,cancel)=synthetic_cache(url,now());let h=history(&cache,&root,url,1024,None).unwrap();
        let (member,_)=publish_generation(&cache,&root,url,&h,"attempt",None,None).unwrap();
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut NoNetwork).unwrap_err().stage,"generation_unfinished_attempt");
        let file=cache.join(&member);let mut v:Value=serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();v["url"]=json!("https://musicbrainz.org/changed");fs::write(&file,serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(c.get(url,1024,&mut NoNetwork).is_err());
        let (root,cache,cancel)=synthetic_cache(url,now());
        // Synthetic signed timestamps model completed older fault observations, not real HTTPS.
        for _ in 0..32 {append_synthetic_failure(&root,&cache,url,now()-301);}
        let old_pin=history(&cache,&root,url,1024,Some(64)).unwrap();assert_eq!(old_pin.sequence,64);
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut NoNetwork).unwrap_err().stage,"generation_limit");
        assert_eq!(network_requests(&json!({"observations":c.observations})),0);
        let (root,cache,cancel)=synthetic_cache(url,now()-86401);
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut NoNetwork).unwrap_err().reason,"stale"); // Untrusted stale data never earns a refresh.
    }
    #[cfg(windows)]
    #[test]
    fn staged_generation_is_not_a_final_member_and_complete_concurrent_winner_is_verified() {
        let url="https://musicbrainz.org/ws/2/recording?query=atomic-generation&fmt=json";
        let (root,cache,cancel)=synthetic_cache(url,now());let h=history(&cache,&root,url,1024,None).unwrap();
        let mut g=CacheGeneration{schema:"mixtape.public-cover-cache-generation.v1".into(),url:url.into(),generation:1,previous_sha256:None,legacy:h.legacy.clone(),policy:super::super::REDIRECT_POLICY.into(),kind:"attempt".into(),observed_at:now(),attempt_sha256:None,reply:None,failure:None,origin:None};
        g.origin=Some(super::super::origin::seal(&root,"https_cache_generation",&g.payload().unwrap()).unwrap());
        let raw=serde_json::to_vec_pretty(&g).unwrap();let member=generation_member(&hash(url.as_bytes()),1);
        let mut old_reader=Cache{root:&cache,route:Route::Offline,observations:vec![],cancel:&cancel,gate_root:&root};
        old_reader.get(url,1024,&mut NoNetwork).unwrap();let old_pin=old_reader.observations[0].clone();
        let p=stage_generation(&cache,&root,url,1,None,&member,&raw).unwrap();
        assert!(!p.final_path.exists());assert_eq!(fs::read(&p.temp).unwrap(),raw);
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut NoNetwork).unwrap_err().stage,"generation_publication_unknown");
        assert_eq!(c.pinned(&old_pin,1024).unwrap().body,br#"{"generation":"prior"}"#);
        fs::hard_link(&p.temp,&p.final_path).unwrap(); // Deterministic complete winner between stage and commit.
        finish_generation(&cache,&root,url,1,&h,&p,&raw).unwrap();
        assert_eq!(fs::read(&p.final_path).unwrap(),raw);assert!(!p.temp.exists());assert!(!p.marker.exists());
        assert_eq!(c.get(url,1024,&mut NoNetwork).unwrap_err().stage,"generation_unfinished_attempt");
    }
    #[cfg(windows)]
    #[test]
    fn generation_future_wrong_sequence_policy_and_unknown_kind_are_not_recoverable() {
        let url="https://musicbrainz.org/ws/2/recording?query=invalid-signed-generation&fmt=json";
        for (field,value) in [("observed_at",json!(now()+3600)),("generation",json!(2)),("policy",json!("foreign-policy")),("kind",json!("unknown-outcome"))] {
            let (root,cache,cancel)=synthetic_cache(url,now());let h=history(&cache,&root,url,1024,None).unwrap();
            let mut g=CacheGeneration{schema:"mixtape.public-cover-cache-generation.v1".into(),url:url.into(),generation:1,previous_sha256:None,legacy:h.legacy,policy:super::super::REDIRECT_POLICY.into(),kind:"attempt".into(),observed_at:now(),attempt_sha256:None,reply:None,failure:None,origin:None};
            let mut v=serde_json::to_value(&g).unwrap();v[field]=value;g=serde_json::from_value(v).unwrap();
            g.origin=Some(super::super::origin::seal(&root,"https_cache_generation",&g.payload().unwrap()).unwrap());
            save(&cache.join(generation_member(&hash(url.as_bytes()),1)),&g).unwrap();
            let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
            assert!(c.get(url,1024,&mut NoNetwork).is_err(),"{field}");assert_eq!(network_requests(&json!({"observations":c.observations})),0);
        }
    }
    #[cfg(windows)]
    #[test]
    fn publication_marker_tamper_future_and_illegal_member_remain_unknown_without_transport() {
        let url="https://musicbrainz.org/ws/2/recording?query=publication-holds&fmt=json";
        for (field,value,resign) in [("member_sha256",json!("0".repeat(64)),false),("observed_at",json!(now()+3600),true),("cache_member",json!("../outside.json"),true),("owned_cache",json!("F:\\outside"),true)] {
            let (root,cache,cancel)=synthetic_cache(url,now());let h=history(&cache,&root,url,1024,None).unwrap();
            let member=generation_member(&hash(url.as_bytes()),1);let p=stage_generation(&cache,&root,url,1,None,&member,b"not committed").unwrap();
            let mut v:Value=serde_json::from_slice(&fs::read(&p.marker).unwrap()).unwrap();v[field]=value;
            if resign {v.as_object_mut().unwrap().remove("origin");super::super::origin::stamp(&root,&cache,"public_cache_publication",&mut v).unwrap();}
            let changed=serde_json::to_vec(&v).unwrap();fs::write(&p.marker,&changed).unwrap();
            let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
            assert!(c.get(url,1024,&mut NoNetwork).is_err());assert_eq!(fs::read(&p.marker).unwrap(),changed);assert!(p.temp.exists());assert!(!p.final_path.exists());
            assert_eq!(network_requests(&json!({"observations":c.observations})),0);
            assert!(finish_generation(&cache,&root,url,1,&h,&p,b"not committed").is_err());assert_eq!(fs::read(&p.marker).unwrap(),changed);assert!(p.temp.exists());
        }
    }
    #[cfg(windows)]
    #[test]
    fn newer_generation_published_during_gate_wait_prevents_duplicate_transport() {
        let url="https://musicbrainz.org/ws/2/recording?query=gate-generation&fmt=json";
        let (root,cache,cancel,_)=recovery_cache_fixture(url,now()-86401);
        let writer_root=root.clone();let writer_cache=cache.clone();
        let writer=std::thread::spawn(move||{
            let deadline=std::time::Instant::now()+Duration::from_secs(5);
            while !writer_root.join("public-cover-network.lock").exists(){assert!(std::time::Instant::now()<deadline);std::thread::sleep(Duration::from_millis(5));}
            append_synthetic_response(&writer_root,&writer_cache,url);
        });
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut NoNetwork).unwrap().body,br#"{"generation":"fresh"}"#);writer.join().unwrap();
        assert_eq!(network_requests(&json!({"observations":c.observations})),0);
    }
    #[cfg(windows)]
    #[test]
    fn committed_attempt_cancelled_before_transport_is_closed_with_zero_requests_and_recoverable() {
        let url="https://musicbrainz.org/ws/2/recording?query=before-transport-cancel&fmt=json";
        let (root,cache,cancel,hold)=recovery_hold_fixture(url,Some(now()-301),"timeout",None);
        let prior_hold=fs::read(&hold).unwrap();
        let hook_root=root.clone();let hook_cache=cache.clone();let hook_cancel=cancel.clone();
        BEFORE_TRANSPORT_TEST_HOOK.with(|slot|*slot.borrow_mut()=Some(Box::new(move||{
            let committed=history(&hook_cache,&hook_root,url,1024,None).unwrap();
            assert_eq!(committed.sequence,1);assert_eq!(committed.last.unwrap().kind,"attempt");
            write_new(&hook_cancel,b"cancel at committed zero-GET boundary").unwrap();
        })));
        let mut transport=RecoveryReply(0);
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut transport).unwrap_err().stage,"before_transport");
        assert_eq!(transport.0,0);assert_eq!(network_requests(&json!({"observations":c.observations})),0);
        assert_eq!(fs::read(&hold).unwrap(),prior_hold);
        let closed=history(&cache,&root,url,1024,None).unwrap();
        assert_eq!(closed.sequence,2,"A definite zero-GET cancellation must close the signed attempt");
        assert_eq!(closed.last.as_ref().unwrap().kind,"failure");
        let failure=closed.failure.as_ref().unwrap();
        assert_eq!(failure["fault"]["reason"],"cancelled");
        assert_eq!(failure["attempt_outcome"],json!({"stage":"before_transport","transport_invoked":false,"network_requests":0}));
        let key=hash(url.as_bytes());
        let attempt_path=cache.join(generation_member(&key,1));let cancel_path=cache.join(generation_member(&key,2));
        let attempt_bytes=fs::read(&attempt_path).unwrap();let cancel_bytes=fs::read(&cancel_path).unwrap();
        // Only this test's marker is cleared; signed attempt/outcome and old hold stay immutable.
        fs::remove_file(&cancel).unwrap();
        let mut offline=Cache{root:&cache,route:Route::Offline,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(offline.get(url,1024,&mut NoNetwork).unwrap_err().reason,"cancelled");
        let mut next=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(next.get(url,1024,&mut transport).unwrap().body,br#"{"generation":"fresh"}"#);
        assert_eq!(transport.0,1);assert_eq!(network_requests(&json!({"observations":next.observations})),1);
        assert_eq!(fs::read(&hold).unwrap(),prior_hold);
        assert_eq!(fs::read(&attempt_path).unwrap(),attempt_bytes);assert_eq!(fs::read(&cancel_path).unwrap(),cancel_bytes);
    }
    #[cfg(windows)]
    #[test]
    fn cancellation_from_invoked_transport_remains_held_and_is_not_a_zero_request_retry() {
        struct InvokedCancelled(usize);
        impl Transport for InvokedCancelled {
            fn get(&mut self,_:&str,_:usize,_:&Path)->Result<Reply,Fault>{self.0+=1;Err(fault("cancelled","transport_entered_cancelled"))}
        }
        let url="https://musicbrainz.org/ws/2/recording?query=invoked-transport-cancel&fmt=json";
        let (root,cache,cancel,hold)=recovery_hold_fixture(url,Some(now()-301),"timeout",None);
        let before=fs::read(&hold).unwrap();let mut transport=InvokedCancelled(0);
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut transport).unwrap_err().stage,"transport_entered_cancelled");
        assert_eq!(transport.0,1);assert_eq!(network_requests(&json!({"observations":c.observations})),1);
        let held=history(&cache,&root,url,1024,None).unwrap();assert_eq!(held.sequence,2);
        assert!(held.failure.as_ref().unwrap().get("attempt_outcome").is_none());
        let held_file=cache.join(generation_member(&hash(url.as_bytes()),2));let held_bytes=fs::read(&held_file).unwrap();
        let mut next=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(next.get(url,1024,&mut NoNetwork).unwrap_err().stage,"transport_entered_cancelled");
        assert_eq!(network_requests(&json!({"observations":next.observations})),0);
        assert_eq!(fs::read(&hold).unwrap(),before);assert_eq!(fs::read(&held_file).unwrap(),held_bytes);
    }
    #[test]
    fn definite_before_transport_cancellation_rejects_malformed_or_invoked_outcomes() {
        let good=json!({"schema":"mixtape.public-failed-url.v1","route":"direct","fault":fault("cancelled","before_transport"),"observed_at":now(),"network_evidence":"not_invoked","attempt_outcome":{"stage":"before_transport","transport_invoked":false,"network_requests":0}});
        assert!(definite_before_transport_cancellation(&good));
        for (field,value) in [("attempt_outcome",Value::Null),("attempt_outcome",json!({"stage":"before_transport","transport_invoked":true,"network_requests":0})),("attempt_outcome",json!({"stage":"before_transport","transport_invoked":false,"network_requests":1})),("attempt_outcome",json!({"stage":"transport_entered","transport_invoked":false,"network_requests":0})),("attempt_outcome",json!({"stage":"before_transport","transport_invoked":false,"network_requests":0,"unknown":true})),("network_evidence",json!("authenticated_https")),("route",json!("offline")),("schema",json!("unknown")),("observed_at",json!(now()+3600))] {
            let mut bad=good.clone();bad[field]=value;assert!(!definite_before_transport_cancellation(&bad),"{field}");
        }
        for (field,value) in [("reason",json!("timeout")),("stage",json!("transport_entered_cancelled")),("native_code",json!(1)),("http_status",json!(429)),("redirect",json!({"unknown":true}))] {
            let mut bad=good.clone();bad["fault"][field]=value;assert!(!definite_before_transport_cancellation(&bad),"fault.{field}");
        }
    }
    #[cfg(windows)]
    #[test]
    fn legacy_cancelled_hold_cannot_claim_the_signed_generation_zero_request_branch() {
        let url="https://musicbrainz.org/ws/2/recording?query=legacy-cancelled-outcome&fmt=json";
        let (root,cache,cancel,hold)=recovery_hold_fixture(url,Some(now()-301),"cancelled",None);
        let mut v:Value=serde_json::from_slice(&fs::read(&hold).unwrap()).unwrap();
        v["fault"]=json!(fault("cancelled","before_transport"));v["network_evidence"]=json!("not_invoked");
        v["attempt_outcome"]=json!({"stage":"before_transport","transport_invoked":false,"network_requests":0});
        v.as_object_mut().unwrap().remove("origin");super::super::origin::stamp(&root,&cache,"public_failed_url",&mut v).unwrap();
        // Controlled legacy fixture is intentionally reauthored before the operation, never
        // a product rewrite; a valid generic hold still cannot stand in for a linked attempt.
        fs::write(&hold,serde_json::to_vec_pretty(&v).unwrap()).unwrap();let before=fs::read(&hold).unwrap();
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};
        assert_eq!(c.get(url,1024,&mut NoNetwork).unwrap_err().reason,"cancelled");
        assert_eq!(network_requests(&json!({"observations":c.observations})),0);
        assert_eq!(history(&cache,&root,url,1024,None).unwrap().sequence,0);assert_eq!(fs::read(&hold).unwrap(),before);
    }
    #[cfg(windows)]
    #[test]
    fn before_transport_cancelled_run_can_be_saved_loaded_and_presented_without_reply_promotion() {
        struct EmptySearch(usize);
        impl Transport for EmptySearch {
            fn get(&mut self,url:&str,_:usize,_:&Path)->Result<Reply,Fault>{
                self.0+=1;Ok(Reply{status:200,content_type:"application/json".into(),redirects:vec![],final_url:url.into(),redirect_evidence:vec![],body:br#"{"recordings":[]}"#.to_vec()})
            }
        }
        let metadata=Metadata{title:Some("Synthetic cancelled saved query".into()),artists:vec!["Synthetic artist".into()],..Default::default()};
        let url=query_url(&metadata).unwrap();
        let (root,cache,cancel,hold)=recovery_hold_fixture(&url,Some(now()-301),"timeout",None);
        let before_hold=fs::read(&hold).unwrap();let out=root.join("cancelled-source");fs::create_dir(&out).unwrap();
        let inventory=root.join("synthetic-inventory.json");write_new(&inventory,b"{\"synthetic\":true}").unwrap();
        let request=Request{schema:"mixtape.public-cover-request.v1".into(),target:Target{track_id:"synthetic".into(),uuid:"synthetic".into(),raw_path:"C:/synthetic/中文 é 😀.wav".into(),metadata,protected:json!({"manual_rating":4,"notes":"keep original raw é 😀"}),inventory:inventory.clone(),inventory_sha256:hash(&fs::read(&inventory).unwrap())},route:Route::Direct,cache:cache.clone(),recording:None,release:None,cancel_marker:cancel.clone(),previous_source:None};
        let hook_cancel=cancel.clone();
        BEFORE_TRANSPORT_TEST_HOOK.with(|slot|*slot.borrow_mut()=Some(Box::new(move||write_new(&hook_cancel,b"cancel after attempt before Transport").unwrap())));
        let mut transport=EmptySearch(0);
        let result=run(&request,&out,&root,&mut transport).unwrap();
        assert_eq!(result["status"],"cancelled");assert_eq!(result["network_requests"],0);assert_eq!(transport.0,0);
        assert!(result["images"].as_array().unwrap().is_empty());assert_eq!(result["verified_identifier"],false);
        assert_eq!(result["target"]["protected"],request.target.protected);
        save(&out.join("source-request.json"),&request).unwrap();
        save(&out.join("source-receipt.json"),&json!({"schema":"mixtape.public-cover-receipt.v1","owned_workdir":root,"session":out,"request_sha256":hash(&fs::read(out.join("source-request.json")).unwrap()),"result_sha256":hash(&fs::read(out.join("source-result.json")).unwrap())})).unwrap();
        let saved_request=fs::read(out.join("source-request.json")).unwrap();let saved_result=fs::read(out.join("source-result.json")).unwrap();let saved_receipt=fs::read(out.join("source-receipt.json")).unwrap();
        // Use the production loader and saved presentation, not only Cache::get helpers.
        let (loaded_request,loaded_result)=super::super::origin::load_saved(&root,&out).unwrap();
        validate_saved(&root,&out,&loaded_request,&loaded_result).unwrap();
        let view=saved_view(&root,&out,&loaded_request,&loaded_result).unwrap();
        assert_eq!(view["status"],"cancelled");assert_eq!(view["network_requests"],0);assert_eq!(view["eligible"],false);assert_eq!(view["verified_identifier"],false);
        let observation=&loaded_result["observations"][0];
        assert!(observation["outcome_member"].is_string());assert!(observation["outcome_member_sha256"].is_string());
        assert!(observation.get("cache_member").is_none());assert!(observation.get("cache_member_sha256").is_none());assert!(observation.get("body_sha256").is_none());
        let key=hash(url.as_bytes());let attempt=cache.join(generation_member(&key,1));let cancelled=cache.join(generation_member(&key,2));
        let attempt_bytes=fs::read(&attempt).unwrap();let cancelled_bytes=fs::read(&cancelled).unwrap();
        // A new legitimate session may recover, while the old signed result stays cancelled.
        let next_out=root.join("next-source");fs::create_dir(&next_out).unwrap();let mut next_request=request.clone();next_request.cancel_marker=next_out.join("cancel.json");
        let next_result=run(&next_request,&next_out,&root,&mut transport).unwrap();
        assert_eq!(next_result["status"],"noCandidate");assert_eq!(next_result["network_requests"],1);assert_eq!(transport.0,1);
        validate_saved(&root,&next_out,&next_request,&next_result).unwrap();
        let (_,unchanged_result)=super::super::origin::load_saved(&root,&out).unwrap();
        assert_eq!(saved_view(&root,&out,&request,&unchanged_result).unwrap()["status"],"cancelled");
        assert_eq!(fs::read(out.join("source-request.json")).unwrap(),saved_request);assert_eq!(fs::read(out.join("source-result.json")).unwrap(),saved_result);assert_eq!(fs::read(out.join("source-receipt.json")).unwrap(),saved_receipt);
        assert_eq!(fs::read(&hold).unwrap(),before_hold);assert_eq!(fs::read(&attempt).unwrap(),attempt_bytes);assert_eq!(fs::read(&cancelled).unwrap(),cancelled_bytes);
    }
    #[cfg(windows)]
    #[test]
    fn saved_cancelled_outcome_rejects_re_signed_outer_member_kind_fault_count_and_response_claims() {
        let metadata=Metadata{title:Some("Synthetic outcome integrity".into()),artists:vec!["Synthetic artist".into()],..Default::default()};
        let url=query_url(&metadata).unwrap();
        let (root,cache,cancel,hold)=recovery_hold_fixture(&url,Some(now()-301),"timeout",None);
        let out=root.join("cancelled-source");fs::create_dir(&out).unwrap();
        let inventory=root.join("synthetic-inventory.json");write_new(&inventory,b"{\"synthetic\":true}").unwrap();
        let request=Request{schema:"mixtape.public-cover-request.v1".into(),target:Target{track_id:"synthetic".into(),uuid:"synthetic".into(),raw_path:"C:/synthetic/原件保留.wav".into(),metadata,protected:json!({"rating":4}),inventory:inventory.clone(),inventory_sha256:hash(&fs::read(&inventory).unwrap())},route:Route::Direct,cache:cache.clone(),recording:None,release:None,cancel_marker:cancel.clone(),previous_source:None};
        let marker=cancel.clone();BEFORE_TRANSPORT_TEST_HOOK.with(|slot|*slot.borrow_mut()=Some(Box::new(move||write_new(&marker,b"cancel before Transport").unwrap())));
        let result=run(&request,&out,&root,&mut NoNetwork).unwrap();
        validate_saved(&root,&out,&request,&result).unwrap();
        let saved_bytes=fs::read(out.join("source-result.json")).unwrap();let hold_bytes=fs::read(&hold).unwrap();
        let key=hash(url.as_bytes());let attempt=generation_member(&key,1);let attempt_sha=hash(&fs::read(cache.join(&attempt)).unwrap());
        let outcome_file=cache.join(result["observations"][0]["outcome_member"].as_str().unwrap());let outcome_bytes=fs::read(&outcome_file).unwrap();
        let reject=|mut bad:Value| {
            // New controlled in-memory signed claim, never rewriting the original document.
            bad.as_object_mut().unwrap().remove("origin");super::super::origin::stamp(&root,&out,"public_source_result",&mut bad).unwrap();
            assert!(validate_saved(&root,&out,&request,&bad).is_err());assert!(saved_view(&root,&out,&request,&bad).is_err());
        };
        for (field,value) in [("outcome_member",Value::Null),("outcome_member",json!("../outside.json")),("outcome_member",json!(format!("{}.g000002.json","0".repeat(64)))),("outcome_member_sha256",json!("0".repeat(64))),("outcome_member_sha256",json!(false)),("mode",json!("cache")),("fault",json!(fault("cancelled","transport_entered_cancelled"))),("transport_invoked",json!(true)),("transport_invoked",json!("false")),("network_requests",json!(1)),("network_evidence",json!("authenticated_https")),("origin_verified",json!(true)),("body_sha256",json!("0".repeat(64))),("cache_member",json!(attempt.clone()))] {
            let mut bad=result.clone();bad["observations"][0][field]=value;reject(bad);
        }
        let mut bad=result.clone();bad["observations"][0]["outcome_member"]=json!(attempt);bad["observations"][0]["outcome_member_sha256"]=json!(attempt_sha);reject(bad);
        let mut bad=result.clone();bad["observations"][0].as_object_mut().unwrap().remove("outcome_member_sha256");reject(bad);
        let mut bad=result.clone();bad["fault"]=json!(fault("cancelled","different_fault"));reject(bad);
        let mut bad=result.clone();bad["status"]=json!("noCandidate");reject(bad);
        let mut bad=result.clone();bad["network_requests"]=json!(1);reject(bad);
        let mut bad=result.clone();bad["images"]=json!([{}]);reject(bad);
        let mut bad=result.clone();bad["acquisition_evidence"]=json!("public_https_or_no_candidate");reject(bad);
        assert_eq!(fs::read(out.join("source-result.json")).unwrap(),saved_bytes);assert_eq!(fs::read(&hold).unwrap(),hold_bytes);assert_eq!(fs::read(&outcome_file).unwrap(),outcome_bytes);
    }
    #[test]
    fn release_browse_page_rejects_wrong_offsets_counts_ids_and_excess() {
        let id="00000000-0000-0000-0000-000000000000";
        let good=json!({"release-count":1,"release-offset":0,"releases":[{"id":id}]});assert!(release_page(&good,0).is_ok());
        for bad in [json!({"release-count":101,"release-offset":0,"releases":[{"id":id}]}),json!({"release-count":1,"release-offset":100,"releases":[{"id":id}]}),json!({"release-count":1,"release-offset":0,"releases":[{"id":"bad"}]}),json!({"release-count":2,"release-offset":0,"releases":[{"id":id},{"id":id}]})] {assert!(release_page(&bad,0).is_err());}
        assert!(super::super::public_url_allowed(&release_browse_url(id,400)));
        assert!(!super::super::public_url_allowed(&release_browse_url(id,500)));
        assert!(!super::super::public_url_allowed(&release_browse_url("bad",0)));
    }
    #[test]
    fn network_count_separates_real_requests_cached_and_saved_failures() {
        let v=json!({"observations":[{"mode":"network"},{"mode":"cache"},{"mode":"attempt","network_requests":1},{"mode":"offline","network_requests":0},{"mode":"saved_failure","network_requests":0}]});
        assert_eq!(network_requests(&v),2);
    }
    #[cfg(windows)]
    #[test]
    fn failure_published_during_gate_wait_prevents_transport() {
        struct Never;
        impl Transport for Never {fn get(&mut self,_:&str,_:usize,_:&Path)->Result<Reply,Fault>{panic!("saved failed URL must prevent GET")}}
        let root=dir();let cache=root.join("cache");fs::create_dir(&cache).unwrap();let cancel=root.join("cancel.json");let url="https://musicbrainz.org/ws/2/recording?query=gate-test&fmt=json";
        let thread_root=root.clone();let thread_cache=cache.clone();
        let writer=std::thread::spawn(move||{
            let deadline=std::time::Instant::now()+Duration::from_secs(5);
            while !thread_root.join("public-cover-network.lock").exists(){assert!(std::time::Instant::now()<deadline);std::thread::sleep(Duration::from_millis(5));}
            let mut v=json!({"url":url,"fault":fault("refusal","concurrent_saved_failure")});
            super::super::origin::stamp(&thread_root,&thread_cache,"public_failed_url",&mut v).unwrap();save(&thread_cache.join(format!("{}.failed.{}.json",hash(url.as_bytes()),super::super::REDIRECT_POLICY)),&v).unwrap();
        });
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};assert_eq!(c.get(url,100,&mut Never).unwrap_err().stage,"concurrent_saved_failure");writer.join().unwrap();assert_eq!(network_requests(&json!({"observations":c.observations})),0);
    }
    #[cfg(windows)]
    #[test]
    fn failed_url_is_saved_and_route_change_or_offline_cannot_repeat_it() {
        struct Busy(usize);
        impl Transport for Busy {
            fn get(&mut self,_:&str,_:usize,_:&Path)->Result<Reply,Fault>{self.0+=1;Err(fault("providerBusy","synthetic_503"))}
        }
        let root=dir();let cache=root.join("cache");let cancel=root.join("cancel.json");let url="https://musicbrainz.org/ws/2/recording?query=test&limit=5&fmt=json";
        let mut t=Busy(0);
        for route in [Route::Direct,Route::Proxy,Route::Offline] {
            let mut c=Cache{root:&cache,route,observations:vec![],cancel:&cancel,gate_root:&root};
            assert_eq!(c.get(url,100,&mut t).unwrap_err().stage,"synthetic_503");
        }
        assert_eq!(t.0,1);
        let p=cache.join(format!("{}.failed.{}.json",hash(url.as_bytes()),super::super::REDIRECT_POLICY));
        let mut v:Value=serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();v["url"]=json!("https://musicbrainz.org/changed");fs::write(&p,serde_json::to_vec(&v).unwrap()).unwrap();
        let mut c=Cache{root:&cache,route:Route::Direct,observations:vec![],cancel:&cancel,gate_root:&root};assert!(c.get(url,100,&mut t).is_err());assert_eq!(t.0,1);
    }
    #[cfg(windows)]
    #[test]
    fn metadata_only_review_can_be_saved_but_never_promoted_to_correct() {
        let (root,source,req,_)=legacy_id_only_fixture();
        for decision in ["wrong","unknown","held"] {
            let out=root.join(decision);fs::create_dir(&out).unwrap();
            let mut v=json!({"source_session":source,"decision":decision,"value":crate::review::ArtworkReview::new("No source image; preserve original uncertainty.","source_image").unwrap(),"recording_id":req.recording,"release_id":req.release,"image_id":null,"image_sha256":null,"provider_front_asserted":false,"source_result_sha256":hash(&fs::read(source.join("source-result.json")).unwrap()),"protected":req.target.protected,"verified_identifier":false,"identity_verification":"manual_review_only"});
            super::super::origin::record_review(&root,&out,&mut v).unwrap();super::super::origin::verify_saved_review(&root,&out,&v).unwrap();
            v["decision"]=json!("correct");assert!(super::super::origin::record_review(&root,&out,&mut v).is_err());assert!(super::super::origin::verify_saved_review(&root,&out,&v).is_err());
        }
    }
    #[cfg(windows)]
    fn legacy_id_only_fixture() -> (PathBuf, PathBuf, Request, Value) {
        // New local synthetic integrity fixture; never provider origin or a real task rewrite.
        let root = dir();
        let out = root.join("synthetic-legacy");
        fs::create_dir(&out).unwrap();
        let ip = root.join("inventory.json");
        write_new(&ip, b"{\"synthetic\":true}").unwrap();
        let request = Request {
            schema: "mixtape.public-cover-request.v1".into(),
            target: Target {
                track_id: "synthetic".into(),
                uuid: "synthetic".into(),
                raw_path: "C:/synthetic/中文 é Ａ 😀.wav".into(),
                metadata: Metadata::default(),
                protected: json!({"manual_rating":4,"notes":"raw é Ａ 😀","version":"原版"}),
                inventory: ip.clone(),
                inventory_sha256: hash(&fs::read(ip).unwrap()),
            },
            route: Route::Offline,
            cache: root.join("absent-cache"),
            recording: Some("00000000-0000-0000-0000-000000000001".into()),
            release: Some("00000000-0000-0000-0000-000000000002".into()),
            cancel_marker: out.join("cancel.json"),
            previous_source: None,
        };
        let mut value = json!({"schema":"mixtape.public-cover-result.v1","status":"cacheMiss","target":request.target,"request_sha256":hash(&serde_json::to_vec(&request).unwrap()),"observations":[],"images":[],"verified_identifier":false,"acquisition_evidence":"unverified_cache_or_no_candidate"});
        super::super::origin::stamp(&root, &out, "public_source_result", &mut value).unwrap();
        save(&out.join("source-request.json"), &request).unwrap();
        save(&out.join("source-result.json"), &value).unwrap();
        save(&out.join("source-receipt.json"),&json!({"schema":"mixtape.public-cover-receipt.v1","owned_workdir":root,"session":out,"request_sha256":hash(&fs::read(out.join("source-request.json")).unwrap()),"result_sha256":hash(&fs::read(out.join("source-result.json")).unwrap())})).unwrap();
        (root, out, request, value)
    }
    #[cfg(windows)]
    #[test]
    fn legacy_ids_without_metadata_are_visible_held_and_byte_preserved() {
        let (root, out, request, value) = legacy_id_only_fixture();
        let before = fs::read(out.join("source-result.json")).unwrap();
        assert!(serde_json::to_value(&request)
            .unwrap()
            .get("previous_source")
            .is_none());
        let view = saved_view(&root, &out, &request, &value).unwrap();
        assert_eq!(view["selected_recording_id"], json!(request.recording));
        assert_eq!(view["selected_release_id"], json!(request.release));
        assert_eq!(view["recordings"][0]["metadata_state"], "unresolved");
        assert_eq!(
            view["recordings"][0]["releases"][0]["metadata_state"],
            "unresolved"
        );
        assert_eq!(view["target"]["protected"], request.target.protected);
        assert_eq!(view["eligible"], false);
        assert_eq!(view["verified_identifier"], false);
        assert_eq!(before, fs::read(out.join("source-result.json")).unwrap());
    }
    #[cfg(windows)]
    #[test]
    fn legacy_view_rejects_request_result_and_receipt_tampering() {
        let (root, out, mut request, mut value) = legacy_id_only_fixture();
        request.recording = Some("foreign".into());
        assert!(saved_view(&root, &out, &request, &value).is_err());
        request.recording = Some("00000000-0000-0000-0000-000000000001".into());
        value["target"]["protected"]["manual_rating"] = json!(1);
        assert!(saved_view(&root, &out, &request, &value).is_err());
        let mut receipt: Value =
            serde_json::from_slice(&fs::read(out.join("source-receipt.json")).unwrap()).unwrap();
        receipt["owned_workdir"] = json!(root.join("foreign"));
        fs::write(
            out.join("source-receipt.json"),
            serde_json::to_vec(&receipt).unwrap(),
        )
        .unwrap();
        assert!(super::super::origin::load_saved_read_only(&out).is_err());
    }
    #[cfg(windows)]
    #[test]
    fn cross_workspace_offline_resume_references_original_without_rewriting_it() {
        let (old, original, mut request, _) = legacy_id_only_fixture();
        let before = fs::read(original.join("source-result.json")).unwrap();
        let reference = source_reference(&old, &original, &request).unwrap();
        let new = dir();
        let out = new.join("new-job");
        fs::create_dir(&out).unwrap();
        request.previous_source = Some(reference);
        request.cache = new.join("empty-cache");
        request.cancel_marker = out.join("cancel.json");
        let result = run(&request, &out, &new, &mut NoNetwork).unwrap();
        let view = saved_view(&new, &out, &request, &result).unwrap();
        assert_eq!(view["metadata_from_previous_source"], true);
        assert_eq!(view["selected_release_id"], json!(request.release));
        assert_eq!(view["eligible"], false);
        assert_eq!(
            before,
            fs::read(original.join("source-result.json")).unwrap()
        );
        assert!(!request.cache.exists());
        request.target.protected["manual_rating"] = json!(0);
        assert!(previous_source(&request).is_err());
    }
    struct NoNetwork;
    impl Transport for NoNetwork {
        fn get(&mut self, _: &str, _: usize, _: &Path) -> Result<Reply, Fault> {
            panic!("offline or tampered cache must not call network")
        }
    }
    fn dir() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "huaidj-source-test-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&p).unwrap();
        p
    }
    #[test]
    fn offline_miss_does_not_create_cache_or_network() {
        let p = dir();
        let cache = p.join("absent");
        let cancel = p.join("cancel.json");
        let mut c = Cache {
            root: &cache,
            route: Route::Offline,
            observations: vec![],
            cancel: &cancel,
            gate_root: &p,
        };
        let e = c
            .get(
                "https://musicbrainz.org/ws/2/recording?fmt=json",
                100,
                &mut NoNetwork,
            )
            .unwrap_err();
        assert_eq!(e.reason, "cacheMiss");
        assert!(!cache.exists());
    }
    #[test]
    fn stale_and_tampered_cache_do_not_refetch() {
        let p = dir();
        let cancel = p.join("cancel");
        let url = "https://musicbrainz.org/ws/2/recording?fmt=json";
        let body = b"{\"recordings\":[]}";
        let sha = hash(body);
        write_new(&p.join(format!("{sha}.body")), body).unwrap();
        let entry = CacheEntry {
            schema: "mixtape.public-cover-cache.v1".into(),
            url: url.into(),
            observed_at: now() - 86401,
            route: Route::Direct,
            body_sha256: sha.clone(),
            network_evidence: "synthetic_fixture".into(),
            origin: None,
            reply: Reply {
                status: 200,
                content_type: "application/json".into(),
                redirects: vec![],
                final_url: url.into(), redirect_evidence:vec![],
                body: vec![],
            },
        };
        save(&p.join(format!("{}.json", hash(url.as_bytes()))), &entry).unwrap();
        let mut c = Cache {
            root: &p,
            route: Route::Offline,
            observations: vec![],
            cancel: &cancel,
            gate_root: &p,
        };
        assert_eq!(c.get(url, 100, &mut NoNetwork).unwrap_err().reason, "stale");
        fs::write(p.join(format!("{sha}.body")), b"altered").unwrap();
        assert_eq!(
            c.get(url, 100, &mut NoNetwork).unwrap_err().reason,
            "cacheTamper"
        );
    }
    #[test]
    fn statuses_stay_distinct() {
        assert_eq!(http_reason(404), Some("noCandidate"));
        assert_eq!(http_reason(403), Some("refusal"));
        assert_eq!(http_reason(429), Some("rateLimit"));
        assert_eq!(http_reason(503), Some("providerBusy"));
        assert_eq!(http_reason(200), None);
    }
    #[cfg(windows)]
    #[test]
    fn partial_metadata_survives_missing_art_without_claiming_public_origin() {
        let p = dir();
        let cache = p.join("synthetic-cache");
        fs::create_dir(&cache).unwrap();
        let out = p.join("result");
        fs::create_dir(&out).unwrap();
        let rec = "00000000-0000-0000-0000-000000000001";
        let rel = "00000000-0000-0000-0000-000000000002";
        let metadata = Metadata {
            title: Some("Synthetic Track".into()),
            artists: vec!["Synthetic Artist".into()],
            album: Some("Synthetic Album".into()),
            ..Default::default()
        };
        let r = json!({"id":rec,"title":"Synthetic Track","artist-credit":[{"name":"Synthetic Artist"}],"releases":[{"id":rel,"title":"Synthetic Album"}]});
        for (url,doc) in [(query_url(&metadata).unwrap(),json!({"recordings":[r]})),(format!("https://musicbrainz.org/ws/2/release/{rel}?inc=recordings%2Bartist-credits%2Blabels%2Brelease-groups&fmt=json"),json!({"id":rel,"title":"Synthetic Album","media":[{"tracks":[{"recording":{"id":rec}}]}]}))] {
            let body=serde_json::to_vec(&doc).unwrap();let body_sha256=hash(&body);write_new(&cache.join(format!("{body_sha256}.body")),&body).unwrap();
            let entry=CacheEntry{schema:"mixtape.public-cover-cache.v1".into(),url:url.clone(),observed_at:now(),route:Route::Direct,body_sha256,network_evidence:"synthetic_fixture".into(),origin:None,reply:Reply{status:200,content_type:"application/json".into(),redirects:vec![],final_url:url.clone(), redirect_evidence:vec![],body:vec![]}};
            save(&cache.join(format!("{}.json",hash(url.as_bytes()))),&entry).unwrap();
        }
        let request = Request {
            schema: "mixtape.public-cover-request.v1".into(),
            target: Target {
                track_id: "synthetic".into(),
                uuid: "synthetic".into(),
                raw_path: "C:/synthetic/中文 é 😀.wav".into(),
                metadata,
                protected: json!({"manual_rating":4,"notes":"raw é 😀"}),
                inventory: p.join("synthetic-inventory.json"),
                inventory_sha256: "0".repeat(64),
            },
            route: Route::Offline,
            cache,
            recording: Some(rec.into()),
            release: Some(rel.into()),
            cancel_marker: out.join("cancel.json"),
            previous_source: None,
        };
        let result = run(&request, &out, &p, &mut NoNetwork).unwrap();
        assert_eq!(result["status"], "cacheMiss");
        assert_eq!(result["recording"]["id"], rec);
        assert_eq!(result["release"]["id"], rel);
        assert_eq!(result["selected_release_id"], rel);
        assert_eq!(result["recordings"].as_array().unwrap().len(), 1);
        assert!(result["images"].as_array().unwrap().is_empty());
        assert_eq!(result["verified_identifier"], false);
        assert_eq!(result["acquisition_evidence"], "synthetic_fixture");
        assert_eq!(result["target"]["protected"], request.target.protected);
        validate_saved(&p, &out, &request, &result).unwrap();
        let view = saved_view(&p, &out, &request, &result).unwrap();
        assert_eq!(view["recordings"][0]["metadata_state"], "unresolved"); // Synthetic metadata never becomes authenticated presentation.
        let entry: CacheEntry = serde_json::from_slice(
            &fs::read(request.cache.join(format!(
                "{}.json",
                hash(query_url(&request.target.metadata).unwrap().as_bytes())
            )))
            .unwrap(),
        )
        .unwrap();
        let body = request.cache.join(format!("{}.body", entry.body_sha256));
        fs::write(&body, b"OWN synthetic cache tamper").unwrap();
        assert!(saved_view(&p, &out, &request, &result).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn protected_cache_covers_all_response_and_origin_fields() {
        let p = dir();
        let cancel = p.join("cancel");
        let url =
            "https://coverartarchive.org/release/00000000-0000-0000-0000-000000000002/100-500.jpg";
        let body = b"local integrity contract; not real public cover";
        let sha = hash(body);
        write_new(&p.join(format!("{sha}.body")), body).unwrap();
        let mut entry = CacheEntry {
            schema: "mixtape.public-cover-cache.v1".into(),
            url: url.into(),
            observed_at: now(),
            route: Route::Direct,
            reply: Reply {
                status: 200,
                content_type: "image/png".into(),
                redirects: vec![],
                final_url: url.into(), redirect_evidence:vec![],
                body: vec![],
            },
            body_sha256: sha,
            network_evidence: "authenticated_https".into(),
            origin: None,
        };
        entry.origin =
            Some(super::super::origin::seal(&p, "https_cache", &entry.payload().unwrap()).unwrap());
        let metadata = p.join(format!("{}.json", hash(url.as_bytes())));
        save(&metadata, &entry).unwrap();
        struct NoCall;
        impl Transport for NoCall {
            fn get(&mut self, _: &str, _: usize, _: &Path) -> Result<Reply, Fault> {
                panic!("offline validation must not call network")
            }
        }
        let mut c = Cache {
            root: &p,
            route: Route::Offline,
            observations: vec![],
            cancel: &cancel,
            gate_root: &p,
        };
        let mut none = NoCall;
        assert_eq!(c.get(url, 1024, &mut none).unwrap().body, body);
        assert_eq!(c.observations[0]["origin_verified"], true);
        let original = serde_json::to_value(&entry).unwrap();
        for (pointer,value) in [("/network_evidence",json!("synthetic_fixture")),("/route",json!("proxy")),("/observed_at",json!(now()+1)),("/reply/content_type",json!("image/jpeg")),("/reply/status",json!(404)),("/body_sha256",json!("0".repeat(64))), ("/reply/final_url",json!("https://archive.org/download/mbid-00000000-0000-0000-0000-000000000099/foreign.jpg"))]{
            let mut changed=original.clone();*changed.pointer_mut(pointer).unwrap()=value;fs::write(&metadata,serde_json::to_vec(&changed).unwrap()).unwrap();assert!(c.get(url,1024,&mut none).is_err(),"{pointer}");
        }
    }
    #[test]
    fn public_query_contains_only_artist_title() {
        let m = Metadata {
            title: Some("中文 \"Song\" 😀".into()),
            artists: vec!["Beyonce\u{301}".into()],
            album: Some("Private album".into()),
            ..Default::default()
        };
        let q = query_url(&m).unwrap();
        assert!(!q.contains("Private"));
        assert!(!q.contains('😀'));
        assert!(q.contains("%F0%9F%98%80"));
    }
}
