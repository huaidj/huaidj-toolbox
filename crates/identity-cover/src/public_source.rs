//! Public identity and acquisition, shared by guided and desktop entrances.
use crate::Metadata;
use serde_json::{json, Value};
use unicode_normalization::UnicodeNormalization;
#[path = "public_acquisition.rs"]
pub mod acquisition;
#[path = "public_origin.rs"]
pub mod origin;
#[path = "public_transport.rs"]
pub mod transport;

pub fn validate_reply_chain(url: &str, reply: &transport::Reply) -> Result<(), transport::Fault> {
    use transport::fault;
    if !public_url_allowed(url) || reply.redirects.len() > 4 {
        return Err(fault("refusal", "redirect_chain"));
    }
    let mut current = url;
    let mut seen = std::collections::BTreeSet::from([url]);
    if !reply.redirect_evidence.is_empty() && reply.redirect_evidence.len()!=reply.redirects.len(){return Err(fault("cacheTamper","redirect_evidence_length"));}
    for (n,hop) in reply.redirects.iter().enumerate() {
        if let Some(e)=reply.redirect_evidence.get(n) {
            if e["from"]!=current || e["request_url"]!=hop.as_str() || e["policy"]!=REDIRECT_POLICY || !matches!(e["status"].as_u64(),Some(301|302|303|307|308)) || e["location"].as_str().and_then(|raw|normalize_redirect(current,raw)).as_deref()!=Some(hop.as_str()) {return Err(fault("cacheTamper","redirect_raw_resource_binding"));}
        }
        if !seen.insert(hop.as_str()) || !redirect_allowed(current, hop) {
            return Err(fault("cacheTamper", "redirect_release_binding"));
        }
        current = hop;
    }
    if reply.final_url != current || !public_url_allowed(current) {
        return Err(fault("cacheTamper", "final_url_binding"));
    }
    Ok(())
}

pub fn matching_key(s: &str) -> String {
    s.nfkc()
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
pub fn artist_credit(v: &Value) -> String {
    v["artist-credit"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| {
                    x["name"]
                        .as_str()
                        .or_else(|| x["artist"]["name"].as_str())
                        .unwrap_or("")
                        .to_string()
                        + x["joinphrase"].as_str().unwrap_or("")
                })
                .collect::<String>()
        })
        .unwrap_or_default()
}
fn artists_match(target: &Metadata, recording: &Value) -> bool {
    let raw = target.artists.join(" & ");
    if matching_key(&raw) == matching_key(&artist_credit(recording)) {
        return true;
    }
    let credits = recording["artist-credit"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["name"].as_str().or(c["artist"]["name"].as_str()))
        .map(matching_key)
        .collect::<Vec<_>>();
    // Only an explicitly plural provider credit supports separator matching.
    // Preserve raw metadata; this is matching support, never an identifier.
    if credits.len() < 2 {
        return false;
    }
    let mut actual = credits;
    actual.sort();
    let mut expected = raw
        .replace(" & ", "/")
        .split('/')
        .map(matching_key)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    expected.sort();
    expected.len() == actual.len() && expected == actual
}
fn version_parts(title: &str, explicit: Option<&str>) -> (String, String) {
    let normalized = matching_key(title);
    let markers = [
        "remix",
        "mix",
        "edit",
        "live",
        "remaster",
        "extended",
        "radio",
        "instrumental",
        "acappella",
        "a cappella",
        "version",
    ];
    let mut base = normalized.clone();
    let mut versions = Vec::new();
    for (open, close) in [('(', ')'), ('[', ']')] {
        while let Some(start) = base.find(open) {
            let Some(rel) = base[start..].find(close) else {
                break;
            };
            let end = start + rel;
            let part = &base[start + 1..end];
            if markers
                .iter()
                .any(|m| part.split(|c: char| !c.is_alphanumeric()).any(|x| x == *m))
            {
                versions.push(part.trim().to_owned());
                base.replace_range(start..=end, "");
            } else {
                break;
            }
        }
    }
    if let Some(v) = explicit.filter(|v| !v.trim().is_empty()) {
        let k = matching_key(v);
        if !versions.contains(&k) {
            versions.push(k);
        }
    }
    versions.sort();
    (matching_key(&base), versions.join(" | "))
}
fn album_matches_release(album:&str,release:&Value)->bool {
    let title=release["title"].as_str().unwrap_or("");
    if matching_key(album)==matching_key(title) {return true;}
    // Accept a catalog suffix only when this exact fetched release attests it.
    // Do not strip arbitrary brackets, edition names, or broaden prefix matching.
    let Some((base,catalog))=album.trim().strip_suffix(']').and_then(|a|a.rsplit_once(" [")) else {return false};
    !catalog.is_empty() && matching_key(base)==matching_key(title) && release["label-info"].as_array().into_iter().flatten().any(|l|l["catalog-number"].as_str().is_some_and(|n|matching_key(n)==matching_key(catalog)))
}
pub fn assess(target: &Metadata, recording: &Value, release: Option<&Value>) -> Value {
    let title = target.title.as_deref().unwrap_or("");
    let (base, version) = version_parts(title, target.version.as_deref());
    let (other_base, other_version) =
        version_parts(recording["title"].as_str().unwrap_or(""), None);
    let mut reasons = Vec::new();
    let mut wrong = false;
    for (conflict, reason) in [
        (base != other_base, "title_conflict"),
        (version != other_version, "version_conflict"),
        (!artists_match(target, recording), "artist_conflict"),
    ] {
        if conflict {
            wrong = true;
            reasons.push(reason);
        }
    }
    if base.is_empty() || target.artists.is_empty() {
        reasons.push("metadata_incomplete");
    }
    if let (Some(a), Some(b)) = (target.duration_ms, recording["length"].as_u64()) {
        if a.abs_diff(b) > 3000 {
            wrong = true;
            reasons.push("duration_conflict");
        }
    }
    if let Some(release) = release {
        let member = release["media"].as_array().is_some_and(|media| {
            media.iter().any(|m| {
                m["tracks"].as_array().is_some_and(|tracks| {
                    tracks
                        .iter()
                        .any(|t| t["recording"]["id"] == recording["id"])
                })
            })
        });
        if !member {
            wrong = true;
            reasons.push("recording_not_in_exact_release");
        }
        if let Some(album) = target.album.as_deref().filter(|a| !a.trim().is_empty()) {
            if !album_matches_release(album,release) {
                wrong = true;
                reasons.push("album_release_conflict");
            } else if matching_key(album)!=matching_key(release["title"].as_str().unwrap_or("")) {
                reasons.push("album_catalog_suffix_supported_by_exact_release");
            }
        }
    }
    reasons.push("exact_release_unproven");
    reasons.push("local_recording_identifier_unverified");
    json!({"state":if wrong{"wrong"}else{"identityUncertain"},"verified_identifier":false,"recording_name_support":!wrong,"release_identity_verified":false,"reasons":reasons,"matching_only":{"title":base,"version":version,"artist":matching_key(&target.artists.join(" & "))},"raw_target":target})
}
pub fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
pub fn public_url_allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let Some((host, path)) = rest.split_once('/') else {
        return false;
    };
    if url.chars().any(|c| c.is_control() || c == '\\')
        || host.contains(['@', ':'])
        || url.contains('#')
    {
        return false;
    }
    let host = host.to_ascii_lowercase();
    if crate::online_cover::allowed_url(url) { return true; }
    if host == "musicbrainz.org" {
        return path.starts_with("ws/2/recording?")
            || path.strip_prefix("ws/2/release?recording=").is_some_and(|p|p.split_once("&limit=100&offset=").is_some_and(|(id,tail)|uuid(id) && ["0&fmt=json","100&fmt=json","200&fmt=json","300&fmt=json","400&fmt=json"].contains(&tail)))
            || path
                .strip_prefix("ws/2/release/")
                .is_some_and(|p| uuid(p.split('?').next().unwrap_or("")));
    }
    if host == "coverartarchive.org" {
        return path
            .strip_prefix("release/")
            .is_some_and(|p| uuid(p.split('/').next().unwrap_or("")) && !p.contains(".."));
    }
    (host == "archive.org" || host.ends_with(".archive.org"))
        && (path.starts_with("download/mbid-") || path.starts_with("mbid-") || path.split_once('/').is_some_and(|(n,p)|!n.is_empty() && n.len()<=3 && n.bytes().all(|b|b.is_ascii_digit()) && p.starts_with("items/mbid-")))
        && !path.contains("..")
        && !path.contains(['?', '%'])
}
pub fn validate_windows_path(s: &str) -> Result<(), String> {
    if s.len() < 4
        || !s.as_bytes()[0].is_ascii_alphabetic()
        || s.as_bytes()[1] != b':'
        || !matches!(s.as_bytes()[2], b'\\' | b'/')
    {
        return Err("absolute_local_windows_path_required".into());
    }
    for part in s[3..].split(['\\', '/']) {
        if part.is_empty() {
            continue;
        }
        let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        if part == "."
            || part == ".."
            || part.ends_with(['.', ' '])
            || part.chars().any(|c| c < ' ' || "<>:\"|?*".contains(c))
            || ["CON", "PRN", "AUX", "NUL", "CLOCK$"].contains(&stem.as_str())
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.chars().count() == 4
                && stem
                    .chars()
                    .last()
                    .is_some_and(|c| matches!(c, '1'..='9' | '¹' | '²' | '³')))
        {
            return Err("windows_illegal_path_component".into());
        }
    }
    Ok(())
}
pub fn redirect_allowed(from: &str, to: &str) -> bool {
    resource(from).is_some_and(|r|resource(to)==Some(r))
}
pub const REDIRECT_POLICY: &str = "exact-resource-https-v2";
pub fn parser_hold_changed(url:&str,stage:&str)->bool {
    stage=="redirect_allowlist" && matches!(resource(url),Some(Resource::Index(_) | Resource::Image(_,_,_)))
}
/// Legacy CAA Location headers can name HTTP storage. Bind the exact resource
/// first, then request only its HTTPS form. No HTTP transport or arbitrary host.
pub fn normalize_redirect(from:&str, raw:&str)->Option<String> {
    let to=if let Some(rest)=raw.strip_prefix("http://"){format!("https://{rest}")}else{raw.to_owned()};
    redirect_allowed(from,&to).then_some(to)
}
#[derive(PartialEq,Eq)]
enum Resource { Index(String), Image(String,String,String), MusicBrainz(String) }
fn resource(url:&str)->Option<Resource> {
    if !public_url_allowed(url) {
        return None;
    }
    let Some((host, path)) = url
        .strip_prefix("https://")
        .and_then(|s| s.split_once('/'))
    else {
        return None;
    };
    if host == "musicbrainz.org" {
        return Some(Resource::MusicBrainz(url.into()));
    }
    // New catalogue resources only redirect to the identical HTTPS URL.
    // Do not broaden the existing CAA release/image redirect contract.
    if crate::online_cover::allowed_url(url) { return Some(Resource::MusicBrainz(url.into())); }
    let (id,file)=if host=="coverartarchive.org" {path.strip_prefix("release/")?.split_once('/')?}
    else {
        let p=path.strip_prefix("download/").or_else(||path.strip_prefix("mbid-").map(|_|path)).or_else(||{
            let (shard,rest)=path.split_once('/')?;
            (!shard.is_empty() && shard.len()<=3 && shard.bytes().all(|b|b.is_ascii_digit())).then(||rest.strip_prefix("items/")).flatten()
        })?;
        p.strip_prefix("mbid-")?.split_once('/')?
    };
    if !uuid(id){return None;}
    let id=id.to_ascii_lowercase();
    if file.is_empty() || file=="index.json" {return Some(Resource::Index(id));}
    let file=if host=="coverartarchive.org"{file}else{file.strip_prefix(&format!("mbid-{id}-"))?};
    let (stem,ext)=file.rsplit_once('.')?;
    if !["jpg","jpeg","png","webp"].contains(&ext){return None;}
    let (image,size)=stem.split_once("_thumb").or_else(||stem.split_once('-')).unwrap_or((stem,"original"));
    if image.is_empty() || !image.bytes().all(|b|b.is_ascii_digit()) || !["original","250","500","1200"].contains(&size){return None;}
    Some(Resource::Image(id,image.into(),size.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn official_index_redirect_upgrades_only_the_same_resource_to_https() {
        let from="https://coverartarchive.org/release/76df3287-6cda-33eb-8e9a-044b5e15ffdd/";
        let raw="http://archive.org/download/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd/index.json";
        let next=normalize_redirect(from,raw).unwrap();assert_eq!(next,raw.replacen("http://","https://",1));
        let cdn="https://ia800101.us.archive.org/13/items/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd/index.json";
        assert!(redirect_allowed(&next,cdn));
        for wrong in ["http://evil.example/download/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd/index.json","http://archive.org/download/mbid-c31a5e2b-0bf8-32e0-8aeb-ef4ba9973932/index.json","http://archive.org/download/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd-100.jpg"] {assert!(normalize_redirect(from,wrong).is_none());}
        assert!(parser_hold_changed(from,"redirect_allowlist"));assert!(!parser_hold_changed("https://musicbrainz.org/ws/2/recording?fmt=json","redirect_allowlist"));assert!(!parser_hold_changed(from,"public_json"));
    }
    #[test]
    fn image_redirect_binds_art_id_size_raw_location_and_final_resource() {
        let from="https://coverartarchive.org/release/76df3287-6cda-33eb-8e9a-044b5e15ffdd/100-500.jpg";
        let raw="http://archive.org/download/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd-100_thumb500.jpg";
        let next=normalize_redirect(from,raw).unwrap();
        let mut r=transport::Reply{status:200,content_type:"image/jpeg".into(),redirects:vec![next.clone()],final_url:next.clone(),redirect_evidence:vec![json!({"from":from,"location":raw,"request_url":next,"status":307,"policy":REDIRECT_POLICY})],body:vec![]};
        assert!(validate_reply_chain(from,&r).is_ok());
        for wrong in [raw.replace("100_thumb500","101_thumb500"),raw.replace("100_thumb500","100_thumb250"),raw.replace("100_thumb500.jpg","index.json")] {assert!(normalize_redirect(from,&wrong).is_none());}
        r.redirect_evidence[0]["location"]=json!(raw.replace("100_thumb500","101_thumb500"));assert!(validate_reply_chain(from,&r).is_err());
    }
    fn target() -> Metadata {
        Metadata {
            title: Some("Test Song (Radio Edit)".into()),
            artists: vec!["Beyoncé 中文 Ａ 😀".into()],
            album: Some("Single".into()),
            ..Default::default()
        }
    }
    fn recording(title: &str) -> Value {
        json!({"id":"c31a5e2b-0bf8-32e0-8aeb-ef4ba9973932","title":title,"artist-credit":[{"name":"Beyoncé 中文 Ａ 😀"}]})
    }
    #[test]
    fn unicode_matching_preserves_raw() {
        let raw = "Beyonce\u{301} 中文 Ａ 😀  space";
        assert_eq!(matching_key(raw), matching_key("Beyoncé 中文 A 😀 space"));
        let m = target();
        let saved = serde_json::to_vec(&m).unwrap();
        assert_eq!(
            serde_json::to_vec(&serde_json::from_slice::<Metadata>(&saved).unwrap()).unwrap(),
            saved
        );
    }
    #[test]
    fn wrong_versions_never_promote_title_match() {
        let a = assess(&target(), &recording("Test Song (Live)"), None);
        assert_eq!(a["state"], "wrong");
        assert!(a["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "version_conflict"));
    }
    #[test]
    fn recording_match_does_not_verify_release() {
        let a = assess(&target(), &recording("Test Song (Radio Edit)"), None);
        assert_eq!(a["state"], "identityUncertain");
        assert_eq!(a["verified_identifier"], false);
        assert!(a["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "exact_release_unproven"));
    }
    #[test]
    fn same_recording_wrong_album_is_not_correct() {
        let r = json!({"title":"Live Collection","media":[{"tracks":[{"recording":recording("Test Song (Radio Edit)")}]}]});
        assert_eq!(
            assess(&target(), &recording("Test Song (Radio Edit)"), Some(&r))["state"],
            "wrong"
        );
    }
    #[test]
    fn hostile_network_targets_rejected() {
        for url in [
            "http://musicbrainz.org/ws/2/recording",
            "https://musicbrainz.org.evil.test/ws/2/recording",
            "https://user:password@musicbrainz.org/ws/2/recording",
            "https://127.0.0.1/secret",
            "https://archive.org/anything",
            "file:///C:/private",
        ] {
            assert!(!public_url_allowed(url), "{url}");
        }
    }
    #[test]
    fn redirects_cannot_change_release_or_escape_to_other_provider_metadata() {
        let from =
            "https://coverartarchive.org/release/76df3287-6cda-33eb-8e9a-044b5e15ffdd/100-500.jpg";
        assert!(redirect_allowed(
            from,
            "https://archive.org/download/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd-100_thumb500.jpg"
        ));
        assert!(!redirect_allowed(
            from,
            "https://musicbrainz.org/ws/2/recording?fmt=json"
        ));
        assert!(!redirect_allowed(
            from,
            "https://archive.org/download/mbid-c31a5e2b-0bf8-32e0-8aeb-ef4ba9973932/cover.jpg"
        ));
        assert!(!redirect_allowed(from, "https://archive.org/download/mbid-c31a5e2b-0bf8-32e0-8aeb-ef4ba9973932/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd/cover.jpg"));
    }
    #[test]
    fn legal_unicode_and_illegal_windows_paths_separate() {
        assert!(validate_windows_path("C:\\中文 space\\Beyonce\u{301} Ａ 😀.mp3").is_ok());
        for p in [
            "C:\\CON.mp3",
            "C:\\bad?.mp3",
            "C:\\trailing.\\x.mp3",
            "C:\\a:stream",
            "C:\\..\\x",
            "relative.mp3",
            "\\\\server\\share\\x",
        ] {
            assert!(validate_windows_path(p).is_err(), "{p}");
        }
    }
}
