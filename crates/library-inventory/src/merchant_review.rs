//! SHA-bound public merchant page observations. Private audio never leaves this process.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: String,
    observed_epoch: u64,
    territory: String,
    budget_limit_cny_cents: Option<u64>,
    pages: Vec<PageRef>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PageRef {
    object_ref: String,
    path: std::path::PathBuf,
    sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    schema: String,
    url: String,
    provider: String,
    title: String,
    artist: String,
    album: Option<String>,
    version: Option<String>,
    duration_seconds: Option<u64>,
    formats: Vec<String>,
    sample_rate: Option<u64>,
    bits: Option<u64>,
    amount: Option<String>,
    currency: Option<String>,
    price_kind: String,
    observed_epoch: u64,
    observation_source: String,
    tax_state: String,
    territory_eligibility: String,
}
pub fn review(i: &Inventory, q: &Value) -> Result<Value> {
    let q: Request = serde_json::from_value(q.clone()).map_err(|e| e.to_string())?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    require(
        q.schema == "mixtape.merchant-review-request.v1"
            && q.pages.len() <= 256
            && q.territory.len() == 2,
        "merchant_request",
    )?;
    require(
        q.observed_epoch <= now && now - q.observed_epoch <= 259200,
        "merchant_request_observation_stale_or_future",
    )?;
    let mut rows = vec![];
    let mut bound_pages = vec![];
    for r in &q.pages {
        require(r.path.is_absolute(), "merchant_page_absolute_path")?;
        let pin = ReadOnlyFile::open(&r.path)?;
        require(pin.fact()["sha256"] == r.sha256, "merchant_page_sha")?;
        let p: Page =
            serde_json::from_slice(&pin.raw_limit(1024 * 1024)?).map_err(|e| e.to_string())?;
        require(
            p.schema == "mixtape.public-merchant-page.v1"
                && p.observation_source == "official_public_product_page"
                && p.observed_epoch <= q.observed_epoch
                && q.observed_epoch - p.observed_epoch <= 259200,
            "merchant_page_source_or_freshness",
        )?;
        require(
            p.provider == "Bandcamp"
                && p.url.starts_with("https://")
                && p.url
                    .split('/')
                    .nth(2)
                    .is_some_and(|h| h.ends_with(".bandcamp.com") && !h.contains(['@', ':', '\\']))
                && p.url.contains("/track/")
                && !p.url.chars().any(|c| c.is_control() || c.is_whitespace()),
            "official_product_url_required",
        )?;
        let o = i
            .objects
            .iter()
            .find(|o| o.input.object_ref == r.object_ref)
            .ok_or("merchant_unknown_object")?;
        let title = identity_resolution(i, o, "title");
        let artist = identity_resolution(i, o, "artist");
        let versions = version_resolutions(i);
        let version = &versions[&o.input.object_ref];
        let text_match = title["value"]
            .as_str()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case(p.title.trim()))
            && artist["value"]
                .as_str()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(p.artist.trim()));
        let version_match = version["value"]
            .as_str()
            .zip(p.version.as_deref())
            .map(|(a, b)| a.trim().eq_ignore_ascii_case(b.trim()));
        let amount = match &p.amount {
            Some(a) => Some(huaidj_purchase_budget::decimal_micros(a)?),
            None => None,
        };
        require(
            amount.is_none_or(|a| a > 0),
            "unknown_price_must_not_be_zero",
        )?;
        let state = if !text_match || version_match == Some(false) {
            "identity_conflict"
        } else if version_match.is_none() {
            "recording_version_unknown"
        } else {
            "textual_recording_candidate_needs_review"
        };
        rows.push(json!({"object_ref":r.object_ref,"track_id":o.input.historical_track_id,"uuid":o.input.historical_uuid,"local_title":title,"local_artist":artist,"local_version":version,"local_album":o.input.library_protected.album,"product_url":p.url,"provider":p.provider,"page_title":p.title,"page_artist":p.artist,"page_album":p.album,"page_version":p.version,"page_duration_seconds":p.duration_seconds,"formats":p.formats,"sample_rate":p.sample_rate,"bits":p.bits,"price":{"amount":p.amount,"currency":p.currency,"kind":p.price_kind,"tax_state":p.tax_state,"observed_epoch":p.observed_epoch,"final_payable_total":null},"territory":q.territory,"territory_eligibility":p.territory_eligibility,"title_artist_match":text_match,"version_match":version_match,"recording_match_state":state,"acoustic_or_ISRC_match":"not_verified","evidence":{"path":r.path,"sha256":r.sha256}}));
        pin.check()?;
        bound_pages.push(pin);
    }
    for p in &bound_pages {
        p.check()?;
    }
    Ok(
        json!({"schema":"mixtape.merchant-review-result.v1","inventory_sha256":i.inventory_sha256,"status":"review_required","products":rows,"budget":{"limit_cny_cents":q.budget_limit_cny_cents,"complete_total_cny_cents":null,"within_budget":null,"reason":"correct_recording_version_tax_territory_and_fx_not_fully_verified"},"unknown_price_is_zero":false,"payment":false,"download":false,"private_audio_uploaded":false,"rb_write":false}),
    )
}
