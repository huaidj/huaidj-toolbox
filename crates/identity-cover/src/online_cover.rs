//! Metadata-only domestic catalogue discovery. No encrypted source, audio,
//! account, cookie, playback endpoint, proxy change or database writer.
//! Public web endpoints have no availability contract: refusals are evidence,
//! not an invitation to emulate authentication. Reuse the signed HTTPS cache.
use crate::{Metadata, public_source::{self, acquisition as acq, transport::*}};
use serde_json::{json, Value};
use std::path::Path;

const IMAGE_CANDIDATE_LIMIT_PER_PROVIDER: usize = 3;

fn encoded(s: &str) -> bool {
    !s.is_empty() && s.len()<=8192 && s.bytes().all(|c|c.is_ascii_alphanumeric() || b"%-._~".contains(&c))
}
fn digits(s: &str) -> bool { !s.is_empty() && s.len()<=20 && s.bytes().all(|b|b.is_ascii_digit()) }
pub fn allowed_url(url: &str) -> bool {
    if url.contains(['#','\\']) || url.chars().any(char::is_control) {return false;}
    if let Some(q)=url.strip_prefix("https://music.163.com/api/search/get/web?s=") {
        return q.strip_suffix("&type=1&offset=0&total=true&limit=8").is_some_and(encoded);
    }
    if let Some(q)=url.strip_prefix("https://music.163.com/api/song/detail/?id=") {
        return q.split_once("&ids=%5B").is_some_and(|(id,tail)|digits(id) && tail==format!("{id}%5D"));
    }
    if let Some(q)=url.strip_prefix("https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w=") {
        return q.strip_suffix("&format=json&p=1&n=8&t=0").is_some_and(encoded);
    }
    if let Some(q)=url.strip_prefix("https://www.theaudiodb.com/api/v1/json/123/searchtrack.php?s=") {
        return q.split_once("&t=").is_some_and(|(a,t)|encoded(a)&&encoded(t));
    }
    if let Some(id)=url.strip_prefix("https://www.theaudiodb.com/api/v1/json/123/album.php?m=") {return digits(id);}
    if let Some(id)=url.strip_prefix("https://y.qq.com/music/photo_new/T002R500x500M000").and_then(|p|p.strip_suffix(".jpg")) {
        return !id.is_empty() && id.len()<=32 && id.bytes().all(|b|b.is_ascii_alphanumeric());
    }
    let Some((host,path))=url.strip_prefix("https://").and_then(|s|s.split_once('/')) else{return false};
    (["p1.music.126.net","p2.music.126.net","p3.music.126.net","p4.music.126.net"].contains(&host)
        || (["www.theaudiodb.com","r2.theaudiodb.com"].contains(&host) && path.starts_with("images/media/") && (path.contains("/album/thumb/")||path.contains("/track/thumb/"))))
        && path.ends_with(".jpg") && path.len()<=256 && !path.contains("..")
        && path.bytes().all(|b|b.is_ascii_alphanumeric() || b"/_-.=".contains(&b))
}
fn image_url(raw:&str)->Option<String> {
    let raw=raw.split('?').next()?;
    let url=raw.strip_prefix("http://").map(|s|format!("https://{s}")).unwrap_or_else(||raw.to_owned());
    allowed_url(&url).then_some(url)
}
fn key(s:&str)->String {public_source::matching_key(s)}
fn candidate(m:&Metadata, provider:&str, id:String, title:&str, artists:Vec<String>, album:&str, duration:Option<u64>, image:Option<String>)->Value {
    let rec=json!({"id":id,"title":title,"length":duration,"artist-credit":artists.iter().map(|a|json!({"name":a})).collect::<Vec<_>>()});
    let mut a=public_source::assess(m,&rec,None);
    let album_conflict=m.album.as_deref().filter(|s|!s.trim().is_empty()).is_some_and(|s|key(s)!=key(album));
    if album_conflict {a["state"]=json!("wrong");a["reasons"].as_array_mut().unwrap().push(json!("album_conflict"));}
    let supporting=a["recording_name_support"]==true && !album_conflict;
    let strong=supporting && m.duration_ms.zip(duration).is_some() && m.album.as_deref().is_some_and(|s|!s.is_empty() && key(s)==key(album));
    json!({"provider":provider,"provider_track_id":id,"title":title,"artists":artists,"album":album,"duration_ms":duration,"image_url":image,"assessment":a,"metadata_support":if strong{"strong"}else if supporting{"limited"}else{"conflict"},"verified_identifier":false,"automatic_apply":false})
}
fn netease(v:&Value,m:&Metadata)->Result<Vec<Value>,Fault> {
    if v["code"]!=200 {return Err(fault("refusal","netease_public_response"));}
    let songs=v["result"]["songs"].as_array().ok_or_else(||fault("providerError","netease_search_schema"))?;
    if songs.len()>8{return Err(fault("providerError","netease_search_bound"));}
    Ok(songs.iter().filter_map(|s|Some(candidate(m,"netease_public_web",s["id"].as_u64()?.to_string(),s["name"].as_str()?,s["artists"].as_array()?.iter().filter_map(|a|a["name"].as_str().map(str::to_owned)).collect(),s["album"]["name"].as_str()?,s["duration"].as_u64(),s["album"]["picUrl"].as_str().and_then(image_url)))).collect())
}
fn qq(v:&Value,m:&Metadata)->Result<Vec<Value>,Fault> {
    if v["code"]!=0 {return Err(fault("refusal","qq_public_response"));}
    let songs=v["data"]["song"]["list"].as_array().ok_or_else(||fault("providerError","qq_search_schema"))?;
    if songs.len()>8{return Err(fault("providerError","qq_search_bound"));}
    Ok(songs.iter().filter_map(|s|{
        let mid=s["albummid"].as_str()?;
        let url=format!("https://y.qq.com/music/photo_new/T002R500x500M000{mid}.jpg");
        Some(candidate(m,"qq_public_web",s["songid"].as_u64()?.to_string(),s["songname"].as_str()?,s["singer"].as_array()?.iter().filter_map(|a|a["name"].as_str().map(str::to_owned)).collect(),s["albumname"].as_str()?,s["interval"].as_u64()?.checked_mul(1000),allowed_url(&url).then_some(url)))
    }).collect())
}
fn audiodb(v:&Value,m:&Metadata)->Result<Vec<Value>,Fault>{
    if v["track"].is_null() && v.get("track").is_some(){return Ok(vec![]);}
    let songs=v["track"].as_array().ok_or_else(||fault("providerError","audiodb_track_schema"))?;
    if songs.len()>8{return Err(fault("providerError","audiodb_track_bound"));}
    Ok(songs.iter().filter_map(|s|{
        let id=s["idTrack"].as_str()?.to_owned();if !digits(&id){return None;}
        // Track thumb can be the single cover even when strAlbum names the
        // parent album. Never treat that field as the requested album image.
        let mut c=candidate(m,"theaudiodb_free_development",id,s["strTrack"].as_str()?,vec![s["strArtist"].as_str()?.into()],s["strAlbum"].as_str()?,s["intDuration"].as_str().and_then(|s|s.parse().ok()),None);
        c["provider_release_id"]=json!(s["idAlbum"].as_str().filter(|s|digits(s)));Some(c)
    }).collect())
}
fn audiodb_album(v:&Value,c:&Value)->Result<String,Fault>{
    let album=v["album"].as_array().filter(|a|a.len()==1).and_then(|a|a.first()).ok_or_else(||fault("providerError","audiodb_exact_album_rows"))?;
    if album["idAlbum"]!=c["provider_release_id"] || key(album["strAlbum"].as_str().unwrap_or(""))!=key(c["album"].as_str().unwrap_or("")) || json!([album["strArtist"].as_str().unwrap_or("")])!=c["artists"] {return Err(fault("identityUncertain","audiodb_album_identity_conflict"));}
    album["strAlbumThumb"].as_str().and_then(image_url).ok_or_else(||fault("noCandidate","audiodb_exact_album_image_missing"))
}
fn catalogue_json(c:&mut acq::Cache<'_>,url:&str,t:&mut impl Transport)->Result<Value,Fault>{
    let r=c.get(url,2*1024*1024,t)?;
    parse_catalogue_json(url,&r)
}
fn parse_catalogue_json(url:&str,r:&Reply)->Result<Value,Fault>{
    if let Some(reason)=reply_reason(url,&r){return Err(Fault{reason:reason.into(),stage:"catalogue_json".into(),native_code:None,http_status:Some(r.status),redirect:None});}
    let ct=r.content_type.split(';').next().unwrap_or("").trim();
    // These public web endpoints return bare JSON labelled as plain text or
    // JavaScript. Parse JSON data only; reject JSONP, HTML and script wrappers.
    let allowed=ct=="application/json" || (url.starts_with("https://music.163.com/") && ct=="text/plain") || (url.starts_with("https://c.y.qq.com/") && ["application/x-javascript","application/javascript","text/javascript"].contains(&ct));
    if !allowed{return Err(fault("providerError","catalogue_json_content_type"));}
    let v:Value=serde_json::from_slice(&r.body).map_err(|_|fault("providerError","catalogue_json_schema"))?;
    if !v.is_object(){return Err(fault("providerError","catalogue_json_object"));}Ok(v)
}
pub fn verify_result(root:&Path,out:&Path,result:&Value)->Result<(),Fault>{
    public_source::origin::check(root,out,"online_cover_result",result)
}
fn catalogue_sources(m:&Metadata)->Result<[(&'static str,String);3],Fault>{
    let title=m.title.as_deref().filter(|s|!s.trim().is_empty()).ok_or_else(||fault("identityUncertain","missing_title"))?;
    if title.len()>512 || m.artists.is_empty() || m.artists.iter().any(|s|s.trim().is_empty()||s.len()>512) {return Err(fault("identityUncertain","metadata_bounds"));}
    if m.album.as_ref().is_some_and(|s|s.len()>512) || m.version.as_ref().is_some_and(|s|s.len()>512){return Err(fault("identityUncertain","metadata_bounds"));}
    // A known album narrows search before ranking, so a popular single cannot
    // occupy every result slot when the requested recording is on an album.
    let term=acq::percent(&format!("{} {}{}",m.artists.join(" & "),title,m.album.as_deref().filter(|s|!s.trim().is_empty()).map(|a|format!(" {a}")).unwrap_or_default()));
    Ok([("netease_public_web",format!("https://music.163.com/api/search/get/web?s={term}&type=1&offset=0&total=true&limit=8")),("qq_public_web",format!("https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w={term}&format=json&p=1&n=8&t=0")),("theaudiodb_free_development",format!("https://www.theaudiodb.com/api/v1/json/123/searchtrack.php?s={}&t={}",acq::percent(&m.artists.join(" & ")),acq::percent(title)))])
}
/// Whole-result read-only eligibility; outer signature alone is not an outcome proof.
pub fn verified_cancelled_before_transport(root:&Path,out:&Path,cache:&Path,result:&Value)->Result<bool,Fault>{
    for path in [root,out,cache] {
        crate::source_index::local_absolute(path).map_err(|_|fault("refusal","cancel_result_path"))?;
        if (path==root || path==out) && !path.is_dir() {return Err(fault("refusal","cancel_result_directory"));}
        if path!=root && !path.starts_with(root) {return Err(fault("refusal","cancel_result_owned_scope"));}
    }
    if out==root || cache==root {return Err(fault("refusal","cancel_result_owned_scope"));}
    verify_result(root,out,result)?;
    // Legacy and mixed zero-count summaries are not exact Transport proofs.
    // A typed member fault is visible even when another observation is ineligible.
    let Some(observations)=result["observations"].as_array().filter(|v|!v.is_empty() && v.len()<=3) else{return Ok(false)};
    let mut all_typed=true;
    for observation in observations {
        if observation["mode"]=="cancelled_before_transport" || observation.get("outcome_member").is_some() || observation.get("outcome_member_sha256").is_some() {
            acq::verify_cancelled_before_transport_outcome(root,cache,observation)?;
        } else {all_typed=false;}
    }
    if !all_typed || result["schema"]!="mixtape.online-cover-search.v1"
        || result["acquisition_policy"]!="mixtape.cover-catalogue-identity.v2"
        || result["route"]!="direct" || result["status"]!="cancelled"
        || result["ready_images"].as_u64()!=Some(0) || result["network_requests"].as_u64()!=Some(0)
        || result["candidates"].as_array().is_none_or(|v|!v.is_empty()) {
        return Ok(false);
    }
    let Some(providers)=result["providers"].as_array().filter(|v|!v.is_empty() && v.len()==observations.len()) else{return Ok(false)};
    let metadata:Metadata=serde_json::from_value(result["raw_metadata"].clone()).map_err(|_|fault("cacheTamper","cancel_result_metadata"))?;
    // Search and proof qualification share the same metadata bounds and exact URLs.
    let sources=catalogue_sources(&metadata)?;
    for ((provider,observation),(name,url)) in providers.iter().zip(observations).zip(sources.iter()) {
        let Ok(f)=serde_json::from_value::<Fault>(provider["fault"].clone()) else{return Ok(false)};
        if provider["provider"]!=*name || provider.get("returned").is_some() || provider["same_request_retry"]!=false
            || observation["url"]!=*url || provider["fault"]!=observation["fault"]
            || f.reason!="cancelled" || f.stage!="before_transport" || f.native_code.is_some() || f.http_status.is_some() || f.redirect.is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}
/// Reuse the existing domestic metadata parsers and authenticated HTTPS cache.
/// Do not download images or audio, or turn catalogue matches into verification.
pub fn search_metadata(m:&Metadata,out:&Path,cache:&Path,root:&Path,cancel:&Path,route:Route,t:&mut impl Transport)->Result<Value,Fault>{
    for p in [out,cache,cancel] {
        crate::source_index::local_absolute(p).map_err(|_|fault("refusal","metadata_path"))?;
        crate::source_index::no_links(p).map_err(|_|fault("refusal","metadata_reparse"))?;
        if !p.starts_with(root)||p==root{return Err(fault("refusal","metadata_output_scope"));}
    }
    let title=m.title.as_deref().filter(|s|!s.trim().is_empty()).ok_or_else(||fault("identityUncertain","missing_title"))?;
    if title.len()>512 || m.artists.is_empty() || m.artists.iter().any(|s|s.trim().is_empty()||s.len()>512) || m.album.as_ref().is_some_and(|s|s.len()>512) || m.version.as_ref().is_some_and(|s|s.len()>512){return Err(fault("identityUncertain","metadata_bounds"));}
    let term=acq::percent(&format!("{} {}{}",m.artists.join(" & "),title,m.album.as_deref().filter(|s|!s.trim().is_empty()).map(|a|format!(" {a}")).unwrap_or_default()));
    let mut c=acq::Cache{root:cache,gate_root:root,cancel,route:route.clone(),observations:vec![]};
    let mut providers=vec![];let mut candidates=vec![];
    for (name,url) in [("netease_public_web",format!("https://music.163.com/api/search/get/web?s={term}&type=1&offset=0&total=true&limit=8")),("qq_public_web",format!("https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w={term}&format=json&p=1&n=8&t=0")),("theaudiodb_free_development",format!("https://www.theaudiodb.com/api/v1/json/123/searchtrack.php?s={}&t={}",acq::percent(&m.artists.join(" & ")),acq::percent(title)))]{
        let response=catalogue_json(&mut c,&url,t).and_then(|v|match name{"netease_public_web"=>netease(&v,m),"qq_public_web"=>qq(&v,m),_=>audiodb(&v,m)});
        match response {
            Ok(rows)=>{providers.push(json!({"provider":name,"returned":rows.len(),"same_request_retry":false}));for mut row in rows{row["state"]=json!(if row["metadata_support"]=="conflict"{"rejected_metadata_conflict"}else{"metadata_review_required"});candidates.push(row);}if candidates.iter().any(|r|r["state"]=="metadata_review_required"){break;}}
            Err(f)=>{let stop=matches!(f.reason.as_str(),"cancelled"|"cacheTamper"|"originUnproven"|"held");providers.push(json!({"provider":name,"fault":f,"same_request_retry":false}));if stop{break;}}
        }
    }
    let mut result=json!({"schema":"mixtape.catalogue-metadata.v1","status":if cancel.exists(){"cancelled"}else if candidates.iter().any(|r|r["state"]=="metadata_review_required"){"review_required"}else{"unavailable"},"route":route,"raw_metadata":m,"providers":providers,"candidates":candidates,"observations":c.observations,"audio_read_attempts":0,"image_downloads":0,"encrypted_original_required":false,"automatic_apply":false,"verified_identifier":false,"source_write":false,"rb_write":false,"acquisition_evidence":t.evidence_kind()});
    result["network_requests"]=json!(acq::network_requests(&result));
    public_source::origin::stamp(root,out,"catalogue_metadata",&mut result)?;
    acq::save(&out.join("metadata-result.json"),&result)?;Ok(result)
}
pub fn verify_metadata(root:&Path,out:&Path,result:&Value)->Result<(),Fault>{
    public_source::origin::check(root,out,"catalogue_metadata",result)
}
/// Save a bounded failure without exposing the internal origin-signing API.
/// Failure records cannot claim successful HTTPS or verified identity.
pub fn save_metadata_failure(root:&Path,out:&Path,m:&Metadata,failure:Fault)->Result<Value,Fault>{
    crate::source_index::local_absolute(out).map_err(|_|fault("refusal","metadata_path"))?;
    crate::source_index::no_links(out).map_err(|_|fault("refusal","metadata_reparse"))?;
    if !out.starts_with(root)||out==root{return Err(fault("refusal","metadata_output_scope"));}
    let mut result=json!({"schema":"mixtape.catalogue-metadata.v1","status":"unavailable","raw_metadata":m,"providers":[{"fault":failure}],"candidates":[],"observations":[],"audio_read_attempts":0,"image_downloads":0,"network_requests":0,"encrypted_original_required":false,"automatic_apply":false,"verified_identifier":false,"source_write":false,"rb_write":false,"acquisition_evidence":"no_successful_response"});
    public_source::origin::stamp(root,out,"catalogue_metadata",&mut result)?;
    acq::save(&out.join("metadata-result.json"),&result)?;Ok(result)
}
/// Reopen the immutable HTTPS result before a manual association/copy.
pub fn verify_saved(root:&Path,out:&Path,expected:&str)->Result<Value,Fault>{
    crate::source_index::no_links(out).map_err(|_|fault("refusal","online_saved_reparse"))?;
    if !out.starts_with(root) || out==root{return Err(fault("refusal","online_saved_scope"));}
    let p=out.join("online-result.json");crate::source_index::no_links(&p).map_err(|_|fault("refusal","online_saved_reparse"))?;
    let bytes=acq::bounded_read(&p,2*1024*1024)?;
    if bytes.len()>2*1024*1024 || acq::hash(&bytes)!=expected {return Err(fault("cacheTamper","online_saved_sha"));}
    let v:Value=serde_json::from_slice(&bytes).map_err(|_|fault("cacheTamper","online_saved_json"))?;
    verify_result(root,out,&v)?;
    if v["acquisition_policy"]!="mixtape.cover-catalogue-identity.v2" {return Err(fault("identityUncertain","online_result_requires_album_policy_revalidation"));}
    if v["acquisition_evidence"]!="authenticated_https" || v["observations"].as_array().into_iter().flatten().any(|o|o.get("status").is_some() && o["origin_verified"]!=true) {return Err(fault("originUnproven","online_saved_https_required"));}
    Ok(v)
}
/// Caller owns/pins the metadata and local output scope. All successful images
/// remain review candidates; matching metadata does not prove the local audio.
pub fn search(m:&Metadata,out:&Path,cache:&Path,root:&Path,cancel:&Path,route:Route,t:&mut impl Transport)->Result<Value,Fault> {
    for p in [out,cache,cancel] {
        crate::source_index::local_absolute(p).map_err(|_|fault("refusal","online_path"))?;
        crate::source_index::no_links(p).map_err(|_|fault("refusal","online_reparse"))?;
        if !p.starts_with(root) || p==root{return Err(fault("refusal","online_output_scope"));}
    }
    let sources=catalogue_sources(m)?;
    let mut c=acq::Cache{root:cache,gate_root:root,cancel,route:route.clone(),observations:vec![]};
    let mut providers=vec![];let mut candidates=vec![];let mut ready=0;let mut total_image_attempts=0;let mut fatal=false;
    let total_image_limit=sources.len()*IMAGE_CANDIDATE_LIMIT_PER_PROVIDER;
    for (name,url) in sources {
        // Unusable images from one catalogue must not consume the independent
        // fallback catalogue's bounded opportunity. No URL is retried here.
        let mut image_attempts=0;
        let response=catalogue_json(&mut c,&url,t).and_then(|v|match name{"netease_public_web"=>netease(&v,m),"qq_public_web"=>qq(&v,m),_=>audiodb(&v,m)});
        match response {
            Err(f)=>{
                let stop=matches!(f.reason.as_str(),"cancelled"|"cacheTamper"|"originUnproven"|"held");
                providers.push(json!({"provider":name,"fault":f,"same_request_retry":false}));
                if stop{break;}
            },
            Ok(rows)=>{
                providers.push(json!({"provider":name,"returned":rows.len(),"endpoint_contract":if name=="theaudiodb_free_development"{"official_free_development_API"}else{"public_web_unofficial"},"same_request_retry":false}));
                for mut row in rows {
                    if row["metadata_support"]=="conflict" {row["state"]=json!("rejected_metadata_conflict");candidates.push(row);continue;}
                    if image_attempts>=IMAGE_CANDIDATE_LIMIT_PER_PROVIDER {row["state"]=json!("candidate_download_bound");candidates.push(row);continue;}
                    image_attempts+=1;
                    total_image_attempts+=1;
                    let acquired=(||{
                        if name=="theaudiodb_free_development" {
                            let album_id=row["provider_release_id"].as_str().filter(|s|digits(s)).ok_or_else(||fault("identityUncertain","audiodb_album_id_required"))?;
                            let album=catalogue_json(&mut c,&format!("https://www.theaudiodb.com/api/v1/json/123/album.php?m={album_id}"),t)?;
                            row["image_url"]=json!(audiodb_album(&album,&row)?);
                            row["image_basis"]=json!("exact_provider_album_id_artist_album_title");
                        }
                        if row["image_url"].is_null() && name=="netease_public_web" {
                            let id=row["provider_track_id"].as_str().unwrap();
                            let detail=catalogue_json(&mut c,&format!("https://music.163.com/api/song/detail/?id={id}&ids=%5B{id}%5D"),t)?;
                            let song=detail["songs"].as_array().filter(|a|a.len()==1).and_then(|a|a.first()).ok_or_else(||fault("providerError","netease_detail_bound"))?;
                            if detail["code"]!=200 || song["id"].as_u64().map(|i|i.to_string()).as_deref()!=Some(id) || key(song["name"].as_str().unwrap_or(""))!=key(row["title"].as_str().unwrap()) || key(song["album"]["name"].as_str().unwrap_or(""))!=key(row["album"].as_str().unwrap()) {return Err(fault("providerError","netease_detail_identity"));}
                            let artists=song["artists"].as_array().into_iter().flatten().filter_map(|a|a["name"].as_str()).map(str::to_owned).collect::<Vec<_>>();
                            if json!(artists)!=row["artists"] {return Err(fault("providerError","netease_detail_artist"));}
                            row["image_url"]=json!(song["album"]["picUrl"].as_str().and_then(image_url));
                        }
                        let url=row["image_url"].as_str().ok_or_else(||fault("noCandidate","missing_image"))?;
                        let reply=c.get(url,8*1024*1024,t)?;
                        if let Some(reason)=reply_reason(url,&reply){return Err(fault(reason,"online_image"));}
                        if !reply.content_type.starts_with("image/"){return Err(fault("providerError","image_content_type"));}
                        let (mime,w,h)=crate::validate_image(&reply.body).ok_or_else(||fault("providerError","image_decode"))?;
                        let digest=acq::hash(&reply.body);let dest=out.join(format!("image-{}-{}.{}",candidates.len(),&digest[..16],if mime=="image/png"{"png"}else{"jpg"}));
                        acq::write_new(&dest,&reply.body)?;
                        Ok(json!({"path":dest,"sha256":digest,"mime":mime,"width":w,"height":h}))
                    })();
                    match acquired {Ok(image)=>{row["state"]=json!("review_required");row["image"]=image;ready+=1;},Err(f)=>{fatal=matches!(f.reason.as_str(),"cancelled"|"cacheTamper"|"originUnproven"|"held");let stop=fatal||matches!(f.reason.as_str(),"rateLimit"|"providerBusy"|"refusal"|"timeout"|"unreachable");row["state"]=json!("image_unavailable");row["fault"]=json!(f);candidates.push(row);if stop{break;}continue;}}
                    candidates.push(row);
                }
                if ready>0 || cancel.exists() || fatal{break;}
            }
        }
    }
    let mut result=json!({"schema":"mixtape.online-cover-search.v1","status":if cancel.exists(){"cancelled"}else if ready>0{"review_required"}else{"no_confirmable_image"},"route":route,"raw_metadata":m,"providers":providers,"candidates":candidates,"ready_images":ready,"observations":c.observations,"audio_read_attempts":0,"encrypted_original_required":false,"automatic_apply":false,"verified_identifier":false,"source_write":false,"rb_write":false,"acquisition_evidence":t.evidence_kind()});
    result["network_requests"]=json!(acq::network_requests(&result));
    result["acquisition_policy"]=json!("mixtape.cover-catalogue-identity.v2");
    result["image_candidate_attempts"]=json!(total_image_attempts);
    result["image_candidate_limit_per_provider"]=json!(IMAGE_CANDIDATE_LIMIT_PER_PROVIDER);
    result["image_candidate_limit_total"]=json!(total_image_limit);
    public_source::origin::stamp(root,out,"online_cover_result",&mut result)?;
    acq::save(&out.join("online-result.json"),&result)?;Ok(result)
}

#[cfg(test)] mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn whole_cancel_api_accepts_actual_search_with_all_exact_zero_transport_proofs(){
        let root=acq::controlled_cancel_fixture::unit_root();let cache=root.join("online-cover-cache");let m=acq::controlled_cancel_fixture::metadata(1);
        let(session,result)=acq::controlled_cancel_fixture::generate(&root,&cache,&m,1);
        assert!(verified_cancelled_before_transport(&root,&session,&cache,&result).unwrap());
    }
    #[cfg(windows)]
    #[test]
    fn whole_cancel_api_rejects_resigned_wrong_query_provider_and_mixed_observations(){
        let root=acq::controlled_cancel_fixture::unit_root();let cache=root.join("online-cover-cache");let m=acq::controlled_cancel_fixture::metadata(1);
        let(session,result)=acq::controlled_cancel_fixture::generate(&root,&cache,&m,1);let original=std::fs::read(session.join("online-result.json")).unwrap();
        let reject=|mut candidate:Value|{
            // Only controlled in-memory negative claims; original producer files stay intact.
            public_source::origin::stamp(&root,&session,"online_cover_result",&mut candidate).unwrap();
            assert!(!matches!(verified_cancelled_before_transport(&root,&session,&cache,&candidate),Ok(true)));
        };
        let mut bad=result.clone();bad["raw_metadata"]["title"]=json!("Different Song (DJ Remix)");reject(bad);
        let mut bad=result.clone();bad["providers"][0]["provider"]=json!("qq_public_web");reject(bad);
        let mut bad=result.clone();bad["providers"][0]["fault"]=json!(fault("cancelled","transport_entered_cancelled"));reject(bad);
        let mut bad=result.clone();bad["providers"][0]["returned"]=json!(0);reject(bad);
        let mut bad=result.clone();bad["observations"]=json!([]);reject(bad);
        let mut bad=result.clone();bad["observations"].as_array_mut().unwrap().push(result["observations"][0].clone());reject(bad);
        for observation in [json!({"mode":"attempt","network_requests":0}),json!({"mode":"network","network_requests":0}),json!({"mode":"cache","network_requests":0}),json!({"mode":"saved_failure","network_requests":0})]{let mut bad=result.clone();bad["observations"].as_array_mut().unwrap().push(observation);reject(bad);}
        let mut bad=result.clone();bad["ready_images"]=json!(1);reject(bad);
        let mut bad=result.clone();bad["candidates"]=json!([{"state":"rejected_metadata_conflict"}]);reject(bad);
        let mut bad=result.clone();bad["network_requests"]=json!(1);reject(bad);
        for (field,value) in [("route",json!("proxy")),("network_requests",json!(0.0)),("ready_images",json!(0.0)),("candidates",Value::Null),("providers",Value::Null),("observations",Value::Null)] {let mut bad=result.clone();bad[field]=value;reject(bad);}
        let mut corrupt=result.clone();corrupt["observations"][0]["outcome_member_sha256"]=json!("0".repeat(64));public_source::origin::stamp(&root,&session,"online_cover_result",&mut corrupt).unwrap();assert!(verified_cancelled_before_transport(&root,&session,&cache,&corrupt).is_err(),"typed proof corruption must expose the verification failure, never fall back to a new GET");
        let mut unsigned=result.clone();unsigned.as_object_mut().unwrap().remove("local_integrity");assert!(verified_cancelled_before_transport(&root,&session,&cache,&unsigned).is_err() || !matches!(verified_cancelled_before_transport(&root,&session,&cache,&unsigned),Ok(true)));
        assert_eq!(std::fs::read(session.join("online-result.json")).unwrap(),original);
    }
    use base64::Engine;
    struct Fixture {calls:Vec<String>,fail_first:bool}
    #[test] fn metadata_only_domestic_fallback_cache_cancel_and_tamper_keep_audio_unknown(){
        let root=std::env::temp_dir().join(format!("metadata-only-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));let out=root.join("first");std::fs::create_dir_all(&out).unwrap();let cache=root.join("cache");let cancel=root.join("cancel.json");
        let m=Metadata{title:Some("Song (A Remix)".into()),artists:vec!["Artist".into()],album:Some("Album".into()),duration_ms:Some(200000),..Default::default()};let mut t=Fixture{calls:vec![],fail_first:true};
        let v=search_metadata(&m,&out,&cache,&root,&cancel,Route::Direct,&mut t).unwrap();assert_eq!(v["status"],"review_required");assert_eq!(t.calls.len(),2);assert!(t.calls.iter().all(|u|!u.contains("photo_new")));assert_eq!(v["image_downloads"],0);assert_eq!(v["audio_read_attempts"],0);assert_eq!(v["verified_identifier"],false);assert_eq!(v["candidates"][0]["metadata_support"],"strong");assert!(verify_metadata(&root,&out,&v).is_ok());
        let mut changed=v.clone();changed["verified_identifier"]=json!(true);assert!(verify_metadata(&root,&out,&changed).is_err());
        let offline=root.join("offline");std::fs::create_dir(&offline).unwrap();let before=t.calls.len();let v2=search_metadata(&m,&offline,&cache,&root,&cancel,Route::Offline,&mut t).unwrap();assert_eq!(v2["status"],"review_required");assert_eq!(t.calls.len(),before);assert_eq!(v2["network_requests"],0);
        std::fs::write(&cancel,b"cancel").unwrap();let stopped=root.join("stopped");std::fs::create_dir(&stopped).unwrap();let v3=search_metadata(&m,&stopped,&cache,&root,&cancel,Route::Direct,&mut t).unwrap();assert_eq!(v3["status"],"cancelled");assert_eq!(t.calls.len(),before);
        let failed=root.join("failed");std::fs::create_dir(&failed).unwrap();let failure=save_metadata_failure(&root,&failed,&m,fault("identityUncertain","missing_title")).unwrap();assert_eq!(failure["network_requests"],0);assert_eq!(failure["status"],"unavailable");assert_eq!(failure["verified_identifier"],false);assert!(verify_metadata(&root,&failed,&failure).is_ok());assert!(save_metadata_failure(&root,&failed,&m,fault("timeout","test")).is_err());assert!(save_metadata_failure(&root,&root,&m,fault("timeout","test")).is_err());
    }
    impl Transport for Fixture {
        fn get(&mut self,url:&str,_:usize,_:&Path)->Result<Reply,Fault>{
            self.calls.push(url.into());
            if self.fail_first && url.contains("music.163.com"){return Err(fault("timeout","fixture_domestic_outage"));}
            let (body,content_type)=if url.contains("c.y.qq.com") {(serde_json::to_vec(&json!({"code":0,"data":{"song":{"list":[{"songid":1,"songname":"Song (A Remix)","singer":[{"name":"Artist"}],"albumname":"Album","albummid":"abc123","interval":200}]}}})).unwrap(),"application/json")}
            else if url.contains("photo_new") {(base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jc1sAAAAASUVORK5CYII=").unwrap(),"image/png")}
            else {panic!("unexpected request {url}")};
            Ok(Reply{status:200,content_type:content_type.into(),redirects:vec![],final_url:url.into(),redirect_evidence:vec![],body})
        }
    }
    #[test] fn domestic_failure_falls_back_once_and_offline_cache_needs_no_media(){
        let Some(base)=std::env::var_os("MIXTAPE_TEST_DATA_ROOT").filter(|v|!v.is_empty()).map(std::path::PathBuf::from) else {eprintln!("SKIPPED domestic_failure_falls_back_once_and_offline_cache_needs_no_media: MIXTAPE_TEST_DATA_ROOT is not set (owned scratch root; example: D:/mixtape-tests)");return;};
        let root=base.join("online-cover-core").join(format!("{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let out=root.join("first");std::fs::create_dir_all(&out).unwrap();
        let cache=root.join("cache");let cancel=root.join("cancel.json");
        let m=Metadata{title:Some("Song (A Remix)".into()),artists:vec!["Artist".into()],album:Some("Album".into()),duration_ms:Some(200000),..Default::default()};
        let mut t=Fixture{calls:vec![],fail_first:true};
        let v=search(&m,&out,&cache,&root,&cancel,Route::Direct,&mut t).unwrap();assert_eq!(v["ready_images"],1);assert_eq!(t.calls.len(),3);assert_eq!(v["audio_read_attempts"],0);
        let second=root.join("offline");std::fs::create_dir(&second).unwrap();let before=t.calls.len();
        let v2=search(&m,&second,&cache,&root,&cancel,Route::Offline,&mut t).unwrap();assert_eq!(v2["ready_images"],1);assert_eq!(t.calls.len(),before);assert_eq!(v2["network_requests"],0);
        assert!(verify_saved(&root,&second,&acq::hash(&std::fs::read(second.join("online-result.json")).unwrap())).is_err());
        std::fs::write(&cancel,b"cancel").unwrap();let third=root.join("cancelled");std::fs::create_dir(&third).unwrap();
        let v3=search(&m,&third,&cache,&root,&cancel,Route::Direct,&mut t).unwrap();assert_eq!(v3["status"],"cancelled");assert_eq!(t.calls.len(),before);
    }
    #[test] fn exact_versions_artist_album_and_duration_reject_false_matches(){
        let m=Metadata{title:Some("Song (A Remix)".into()),artists:vec!["Artist".into()],album:Some("Album".into()),duration_ms:Some(200000),..Default::default()};
        for (title,artist,album,duration) in [("Song","Artist","Album",200000),("Song (B Remix)","Artist","Album",200000),("Song (A Remix)","Other","Album",200000),("Song (A Remix)","Artist","Other",200000),("Song (A Remix)","Artist","Album",240000)] {assert_eq!(candidate(&m,"fixture","1".into(),title,vec![artist.into()],album,Some(duration),None)["metadata_support"],"conflict");}
        let c=candidate(&m,"fixture","1".into(),"Song (A Remix)",vec!["Artist".into()],"Album",Some(200001),None);assert_eq!(c["metadata_support"],"strong");assert_eq!(c["verified_identifier"],false);assert_eq!(c["automatic_apply"],false);
    }
    #[test] fn catalogue_allowlist_does_not_allow_audio_or_host_injection(){
        assert!(allowed_url("https://music.163.com/api/search/get/web?s=a%20b&type=1&offset=0&total=true&limit=8"));
        assert!(allowed_url("https://p2.music.126.net/abc_def/123.jpg"));
        for u in ["http://p2.music.126.net/a/123.jpg","https://p2.music.126.net.evil/a/123.jpg","https://p2.music.126.net/../secret.jpg","https://music.163.com/api/song/enhance/player/url?id=1","https://y.qq.com/music/photo_new/T002R500x500M000../a.jpg","https://music.163.com/api/song/detail/?id=1&ids=%5B2%5D"]{assert!(!allowed_url(u));}
    }
    #[test] fn plain_json_is_data_and_jsonp_html_or_script_is_rejected(){
        let mut r=Reply{status:200,content_type:"text/plain;charset=UTF-8".into(),redirects:vec![],final_url:String::new(),redirect_evidence:vec![],body:br#"{"code":200}"#.to_vec()};
        assert_eq!(parse_catalogue_json("https://music.163.com/api/search/get/web?s=x",&r).unwrap()["code"],200);
        assert!(parse_catalogue_json("https://musicbrainz.org/ws/2/recording?fmt=json",&r).is_err());
        r.content_type="application/x-javascript;charset=utf-8".into();assert!(parse_catalogue_json("https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w=x",&r).is_ok());
        for body in [b"callback({})".as_slice(),b"<html>login</html>",b"{}; alert(1)",b"[]"]{r.body=body.to_vec();assert!(parse_catalogue_json("https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w=x",&r).is_err());}
    }
    #[test] fn track_thumb_is_never_substituted_for_the_requested_album_cover(){
        let m=Metadata{title:Some("Yellow".into()),artists:vec!["Coldplay".into()],album:Some("Parachutes".into()),..Default::default()};
        let rows=audiodb(&json!({"track":[{"idTrack":"1","idAlbum":"2","strTrack":"Yellow","strArtist":"Coldplay","strAlbum":"Parachutes","strTrackThumb":"https://r2.theaudiodb.com/images/media/track/thumb/yellow-single.jpg"}]}),&m).unwrap();
        assert!(rows[0]["image_url"].is_null());
        let album=json!({"album":[{"idAlbum":"2","strArtist":"Coldplay","strAlbum":"Parachutes","strAlbumThumb":"https://r2.theaudiodb.com/images/media/album/thumb/parachutes.jpg"}]});
        assert!(audiodb_album(&album,&rows[0]).unwrap().contains("parachutes.jpg"));
        for (field,value) in [("idAlbum","3"),("strArtist","Other"),("strAlbum","Yellow")]{let mut wrong=album.clone();wrong["album"][0][field]=json!(value);assert!(audiodb_album(&wrong,&rows[0]).is_err());}
    }
    struct ImageFallbackFixture {
        calls: Vec<String>,
        usable_qq: bool,
        rate_limit_netease_image: bool,
    }
    impl Transport for ImageFallbackFixture {
        fn get(&mut self, url: &str, _: usize, _: &Path) -> Result<Reply, Fault> {
            self.calls.push(url.into());
            let (status, content_type, body) = if url.contains("/search/get/web?") {
                (200, "application/json", serde_json::to_vec(&json!({"code":200,"result":{"songs":(1..=8).map(|id|json!({"id":id,"name":"Song (A Remix)","artists":[{"name":"Artist"}],"album":{"name":"Album","picUrl":format!("https://p2.music.126.net/fixture/{id}.jpg")},"duration":200000})).collect::<Vec<_>>()}})).unwrap())
            } else if url.contains("client_search_cp?") {
                let count = if self.usable_qq {1} else {8};
                (200, "application/json", serde_json::to_vec(&json!({"code":0,"data":{"song":{"list":(1..=count).map(|id|json!({"songid":id,"songname":"Song (A Remix)","singer":[{"name":"Artist"}],"albumname":"Album","albummid":format!("fixture{id}"),"interval":200})).collect::<Vec<_>>()}}})).unwrap())
            } else if url.contains("/searchtrack.php?") {
                (200, "application/json", serde_json::to_vec(&json!({"track":(1..=8).map(|id|json!({"idTrack":id.to_string(),"idAlbum":id.to_string(),"strTrack":"Song (A Remix)","strArtist":"Artist","strAlbum":"Album","intDuration":"200000"})).collect::<Vec<_>>()})).unwrap())
            } else if let Some(id) = url.strip_prefix("https://www.theaudiodb.com/api/v1/json/123/album.php?m=") {
                (200, "application/json", serde_json::to_vec(&json!({"album":[{"idAlbum":id,"strArtist":"Artist","strAlbum":"Album","strAlbumThumb":format!("https://r2.theaudiodb.com/images/media/album/thumb/fixture{id}.jpg")}]})).unwrap())
            } else if url.contains("/photo_new/") && self.usable_qq {
                (200, "image/png", base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jc1sAAAAASUVORK5CYII=").unwrap())
            } else if url.ends_with(".jpg") {
                (if self.rate_limit_netease_image && url.contains("music.126.net") {429} else {200}, "image/jpeg", b"unusable cover image".to_vec())
            } else { panic!("unexpected fallback request {url}"); };
            Ok(Reply { status, content_type:content_type.into(), body, final_url:url.into(), redirects:vec![], redirect_evidence:vec![] })
        }
    }
    fn fallback_test_scope() -> (std::path::PathBuf, Metadata) {
        let root = std::env::temp_dir().join(format!("cover-image-fallback-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(root.join("first")).unwrap();
        (root, Metadata { title:Some("Song (A Remix)".into()), artists:vec!["Artist".into()], album:Some("Album".into()), duration_ms:Some(200000), ..Default::default() })
    }
    #[test]
    fn unusable_images_do_not_exhaust_later_provider_fallback() {
        for rate_limited in [false, true] {
            let (root, m) = fallback_test_scope();
            let mut t = ImageFallbackFixture { calls:vec![], usable_qq:true, rate_limit_netease_image:rate_limited };
            let v = search(&m,&root.join("first"),&root.join("cache"),&root,&root.join("cancel.json"),Route::Direct,&mut t).unwrap();
            assert_eq!(v["ready_images"],1,"a usable later provider must survive the first provider's broken images");
            assert_eq!(t.calls.iter().filter(|u|u.contains("music.126.net")).count(),if rate_limited {1} else {3});
            assert_eq!(t.calls.iter().filter(|u|u.contains("/photo_new/")).count(),1);
            assert_eq!(v["candidates"].as_array().unwrap().iter().filter(|c|c["state"]=="review_required").count(),1);
            assert_eq!(v["audio_read_attempts"],0);
            assert_eq!(v["automatic_apply"],false);
            assert_eq!(v["verified_identifier"],false);
            assert_eq!(v["image_candidate_attempts"],if rate_limited {2} else {4});
            assert!(verify_result(&root,&root.join("first"),&v).is_ok());
            let before = t.calls.len();
            std::fs::create_dir(root.join("offline")).unwrap();
            let reopened = search(&m,&root.join("offline"),&root.join("cache"),&root,&root.join("cancel.json"),Route::Offline,&mut t).unwrap();
            assert_eq!(reopened["ready_images"],1);
            assert_eq!(reopened["network_requests"],0);
            assert_eq!(t.calls.len(),before);
        }
    }
    #[test]
    fn failed_images_remain_bounded_independently_for_every_provider() {
        let (root, m) = fallback_test_scope();
        let mut t = ImageFallbackFixture { calls:vec![], usable_qq:false, rate_limit_netease_image:false };
        let v = search(&m,&root.join("first"),&root.join("cache"),&root,&root.join("cancel.json"),Route::Direct,&mut t).unwrap();
        assert_eq!(v["ready_images"],0);
        for host in ["music.126.net", "/photo_new/", "/album/thumb/"] {
            assert_eq!(t.calls.iter().filter(|u|u.contains(host)).count(),3,"each provider must have its own bounded opportunity");
        }
        assert_eq!(t.calls.iter().filter(|u|u.ends_with(".jpg")).count(),9);
        assert_eq!(v["candidates"].as_array().unwrap().iter().filter(|c|c["state"]=="candidate_download_bound").count(),15);
        assert_eq!(v["automatic_apply"],false);
        assert_eq!(v["image_candidate_attempts"],9);
        assert_eq!(v["image_candidate_limit_total"],9);
    }
}
