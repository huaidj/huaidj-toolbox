//! Bounded offline purchase planning. No I/O in evaluate; no network dependencies.
mod cli;
mod model;
mod money;
pub use cli::cli;
pub use model::*;
pub use money::decimal_micros;
use money::{allocate, cents, decimal, original_micros};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use unicode_normalization::UnicodeNormalization;

pub const VERSION: &str = "0.5.2-purchase.2";
pub const SCOPE: &str = "digital_required_costs_cny_reference";
pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn capabilities() -> Value {
    json!({"schema":"mixtape.purchase-capabilities.v1", "version":VERSION,
        "offline_only":true,"supported_schemas":["mixtape.purchase-budget.request.v1","mixtape.purchase-budget.report.v1"],
        "max_requirements":256,"max_quotes":256,"max_fx":256,"freshness_seconds":259200,
        "exact_max_requirements":16,"exact_max_products":128,"algorithms":["ExactKnownOptions","GreedyFeasible","ExplicitSelection"],
        "payment":false,"download":false,"online_search":"not_run","cancel_marker_supported":false,
        "scope":SCOPE,"max_request_bytes":4194304,
        "currency_minor_digits":{"CNY":2,"USD":2,"EUR":2,"GBP":2,"JPY":0,"KWD":3},
        "money_profile":"cldr48-six-currencies-v1","original_amount_rounding":"reject_non_integral_minor_unit",
        "fx_max_fraction_digits":6,"cny_rounding":"per_product_half_up_to_cent"})
}
fn ensure(ok: bool, msg: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(msg.into())
    }
}
fn norm(s: &str) -> String {
    s.nfkc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
fn text(s: &Option<String>) -> Option<String> {
    s.as_deref().map(norm).filter(|s| !s.is_empty())
}
fn code(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_alphabetic())
}
fn id(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 256
}
fn hash_ok(s: &Option<String>) -> bool {
    s.as_ref()
        .is_none_or(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn recent(e: Option<u64>, collected: Option<u64>, now: u64) -> bool {
    match (e, collected) {
        (Some(e), Some(c)) => {
            e <= c && c <= now && now.checked_sub(e).is_some_and(|age| age <= 259200)
        }
        _ => false,
    }
}
pub fn product_key(q: &Quote) -> String {
    // JSON tuple avoids delimiter collisions. Product identity and URL path/query remain case-sensitive.
    serde_json::to_string(&(
        norm(&q.provider),
        &q.product_identity,
        q.territory.to_ascii_uppercase(),
        q.format.to_ascii_uppercase(),
        &q.item_type,
    ))
    .expect("key")
}
fn product_url(q: &Quote) -> bool {
    let Some(rest) = q.product_url.strip_prefix("https://") else {
        return false;
    };
    let Some((host, path)) = rest.split_once('/') else {
        return false;
    };
    if host.contains(['@', ':', '\\', '?', '#'])
        || q.product_url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return false;
    }
    let h = host.to_ascii_lowercase();
    let domain = match norm(&q.provider).as_str() {
        "bandcamp" => "bandcamp.com",
        "beatport" => "beatport.com",
        "junodownload" => "junodownload.com",
        "qobuz" => "qobuz.com",
        "apple_music" | "apple music" => "music.apple.com",
        "itunes" => "itunes.apple.com",
        _ => return false,
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    (h == domain || h.ends_with(&format!(".{domain}")))
        && path
            .split('/')
            .collect::<Vec<_>>()
            .windows(2)
            .any(|w| matches!(w[0], "track" | "album" | "release" | "products") && !w[1].is_empty())
}
fn canonical_url(s: &str) -> String {
    if let Some(rest) = s.strip_prefix("https://") {
        if let Some((h, p)) = rest.split_once('/') {
            return format!("https://{}/{p}", h.to_ascii_lowercase());
        }
    }
    s.into()
}
fn match_recording(r: &Requirement, b: &Recording) -> &'static str {
    if let (Some(a), Some(c)) = (text(&r.version), text(&b.version)) {
        if a != c {
            return "conflict_version";
        }
    }
    if let (Some(a), Some(c)) = (text(&r.remixer), text(&b.remixer)) {
        if a != c {
            return "conflict_remixer";
        }
    }
    if let (Some(a), Some(c)) = (r.duration_seconds, b.duration_seconds) {
        if a > 0 && c > 0 && a.abs_diff(c) > 25 {
            return "conflict_duration";
        }
    }
    if let (Some(a), Some(c)) = (text(&r.isrc), text(&b.isrc)) {
        if a != c {
            return "conflict_isrc";
        }
    }
    if let (Some(a), Some(c)) = (text(&r.title), text(&b.title)) {
        if a != c {
            return "conflict_title";
        }
    }
    if let (Some(a), Some(c)) = (text(&r.artist), text(&b.artist)) {
        if a != c {
            return "conflict_artist";
        }
    }
    if text(&r.version).is_none()
        || text(&b.version).is_none()
        || text(&r.title).is_none()
        || text(&r.artist).is_none()
        || text(&b.title).is_none()
        || text(&b.artist).is_none()
        || text(&r.remixer) != text(&b.remixer)
    {
        return "pending_metadata";
    }
    if !matches!(
        b.match_confirmation.as_str(),
        "user_confirmed" | "adapter_verified"
    ) || b.match_note.trim().is_empty()
    {
        return "pending_confirmation";
    }
    "confirmed"
}
fn alias_evidence(a: &Requirement, b: &Requirement) -> bool {
    text(&a.title).is_some()
        && text(&a.artist).is_some()
        && text(&a.version).is_some()
        && text(&a.title) == text(&b.title)
        && text(&a.artist) == text(&b.artist)
        && text(&a.version) == text(&b.version)
        && text(&a.remixer) == text(&b.remixer)
        && !matches!((a.duration_seconds,b.duration_seconds),(Some(x),Some(y)) if x>0 && y>0 && x.abs_diff(y)>25)
        && !matches!((text(&a.isrc),text(&b.isrc)),(Some(x),Some(y)) if x!=y)
        && a.target_format.eq_ignore_ascii_case(&b.target_format)
}
fn root<'a>(id: &'a str, req: &'a BTreeMap<String, &Requirement>) -> Result<&'a str, String> {
    let mut x = id;
    let mut seen = BTreeSet::new();
    loop {
        ensure(seen.insert(x), "alias_cycle")?;
        let r = req.get(x).ok_or("unknown_alias_reference")?;
        match r.alias_of.as_deref() {
            Some(next) => x = next,
            None => return Ok(x),
        }
    }
}
fn validate(q: &Request) -> Result<(), String> {
    ensure(
        q.schema == "mixtape.purchase-budget.request.v1" && q.budget.scope == SCOPE,
        "schema_or_scope_invalid",
    )?;
    ensure(
        code(&q.territory, 2)
            && q.requirements.len() <= 256
            && q.quotes.len() <= 256
            && q.fx.len() <= 256,
        "territory_or_count_invalid",
    )?;
    let mut ids = BTreeSet::new();
    for r in &q.requirements {
        ensure(
            id(&r.id) && ids.insert(&r.id) && !r.target_format.trim().is_empty(),
            "requirement_id_or_format_invalid",
        )?;
        ensure(
            matches!(
                r.decision.as_str(),
                "needs_purchase"
                    | "keep_current"
                    | "defer"
                    | "covered_by_local"
                    | "purchased_waiting_download"
            ),
            "decision_invalid",
        )?;
    }
    let mut quotes = BTreeSet::new();
    for o in &q.quotes {
        ensure(
            id(&o.id)
                && quotes.insert(&o.id)
                && !o.provider.trim().is_empty()
                && !o.product_identity.trim().is_empty()
                && o.product_identity.len() <= 4096
                && code(&o.territory, 2)
                && code(&o.price.currency, 3)
                && o.recordings.len() <= 256,
            "quote_identity_invalid",
        )?;
        ensure(
            matches!(o.item_type.as_str(), "Track" | "Album" | "Bundle")
                && matches!(
                    o.state.as_str(),
                    "draft" | "user_confirmed" | "adapter_verified" | "revoked"
                ),
            "quote_enum_invalid",
        )?;
        ensure(
            matches!(
                o.price.kind.as_str(),
                "Fixed" | "MinimumRequired" | "SelectedRequired" | "Unknown"
            ) && matches!(
                o.source.method.as_str(),
                "user_confirmed" | "verified_adapter"
            ),
            "price_or_source_enum_invalid",
        )?;
        ensure(
            hash_ok(&o.source.evidence_sha256)
                && o.source.evidence_sha256.is_some() == o.source.snapshot_ref.is_some(),
            "snapshot_pair_invalid",
        )?;
        for f in [&o.price.tax, &o.price.format_fee, &o.price.mandatory_fee] {
            ensure(
                matches!(
                    f.status.as_str(),
                    "included" | "known_extra" | "not_applicable" | "unknown"
                ),
                "fee_enum_invalid",
            )?;
            ensure(
                f.status == "known_extra" || f.amount.is_none(),
                "fee_amount_without_extra",
            )?;
        }
        let mut bindings = BTreeSet::new();
        for b in &o.recordings {
            ensure(
                ids.contains(&b.requirement_id) && bindings.insert(&b.requirement_id),
                "recording_reference_invalid",
            )?;
            ensure(
                matches!(
                    b.match_confirmation.as_str(),
                    "pending" | "user_confirmed" | "adapter_verified"
                ),
                "match_enum_invalid",
            )?;
        }
    }
    let mut fx = BTreeMap::new();
    for f in &q.fx {
        ensure(
            code(&f.currency, 3) && hash_ok(&f.evidence_sha256),
            "fx_identity_invalid",
        )?;
        if let Some(old) = fx.insert(f.currency.to_ascii_uppercase(), f) {
            ensure(old == f, "conflicting_duplicate_fx")?;
        }
    }
    if let Some(keys) = &q.selected_product_keys {
        ensure(keys.len() <= 256, "selected_count_invalid")?;
        let all: BTreeSet<_> = q.quotes.iter().map(product_key).collect();
        ensure(
            keys.iter().all(|k| all.contains(k)),
            "selected_product_unknown",
        )?;
    }
    Ok(())
}
struct OptionCost<'a> {
    key: String,
    quote: &'a Quote,
    quote_ids: Vec<String>,
    covered: BTreeSet<String>,
    micros: u64,
    cny: Option<u64>,
    unknown: Vec<String>,
    fx: Value,
}
fn latest_signature(o: &Quote) -> Value {
    let mut v = serde_json::to_value(o).expect("quote");
    v.as_object_mut().unwrap().remove("id");
    v["provider"] = json!(norm(&o.provider));
    v["product_url"] = json!(canonical_url(&o.product_url));
    v["territory"] = json!(o.territory.to_ascii_uppercase());
    v["format"] = json!(o.format.to_ascii_uppercase());
    // Binding order does not change a complete snapshot's meaning.
    v["recordings"]
        .as_array_mut()
        .unwrap()
        .sort_by_key(|x| x["requirement_id"].as_str().unwrap().to_owned());
    v
}
fn qualify<'a>(
    o: &'a Quote,
    q: &Request,
    covered: BTreeSet<String>,
) -> Result<OptionCost<'a>, String> {
    ensure(
        matches!(o.state.as_str(), "user_confirmed" | "adapter_verified"),
        "draft_or_revoked",
    )?;
    ensure(product_url(o), "unsupported_provider_or_product_url")?;
    ensure(
        o.territory.eq_ignore_ascii_case(&q.territory),
        "territory_mismatch",
    )?;
    ensure(
        o.downloadable == Some(true)
            && o.purchasable == Some(true)
            && o.eligibility_verified == Some(true)
            && o.purchase_prerequisite == "None",
        "download_or_unconditional_eligibility_unverified",
    )?;
    ensure(
        o.price.shipping == "not_applicable",
        "shipping_outside_digital_scope",
    )?;
    ensure(
        !o.source.note.trim().is_empty() && !o.source.source_uri.trim().is_empty(),
        "source_missing",
    )?;
    ensure(
        recent(
            o.source.observed_epoch,
            o.source.collected_epoch,
            q.as_of_epoch,
        ) && matches!((o.updated_epoch,o.source.collected_epoch),(Some(u),Some(c)) if u>=c && u<=q.as_of_epoch),
        "quote_time_invalid_or_stale",
    )?;
    ensure(o.price.kind != "Unknown", "unknown_price_kind")?;
    let mut micros = original_micros(o.price.amount.as_deref().ok_or("price_unknown")?, &o.price.currency)?;
    let mut unknown = Vec::new();
    for (name, f) in [
        ("tax", &o.price.tax),
        ("format_fee", &o.price.format_fee),
        ("mandatory_fee", &o.price.mandatory_fee),
    ] {
        if f.status == "known_extra" {
            micros = micros
                .checked_add(original_micros(
                    f.amount.as_deref().ok_or("extra_amount_unknown")?,
                    &o.price.currency,
                )?)
                .ok_or("amount_overflow")?;
        }
        if f.status == "unknown" {
            unknown.push(name.into());
        }
    }
    let (cny, fx) = if o.price.currency.eq_ignore_ascii_case("CNY") {
        (
            Some(cents(micros, 1_000_000)?),
            json!({"currency":"CNY","rate_to_cny":"1","basis":"unit_identity"}),
        )
    } else {
        let f =
            q.fx.iter()
                .find(|f| f.currency.eq_ignore_ascii_case(&o.price.currency));
        match f {
            Some(f)
                if recent(f.rate_as_of_epoch, f.collected_epoch, q.as_of_epoch)
                    && !f.source.trim().is_empty()
                    && !f.source_uri.trim().is_empty() =>
            {
                match decimal_micros(&f.rate_to_cny) {
                    Ok(rate) if rate > 0 => {
                        (Some(cents(micros, rate)?), serde_json::to_value(f).unwrap())
                    }
                    _ => {
                        unknown.push("fx_invalid_or_zero".into());
                        (None, serde_json::to_value(f).unwrap())
                    }
                }
            }
            _ => {
                unknown.push("fx_missing_or_stale".into());
                (
                    None,
                    f.map(|f| serde_json::to_value(f).unwrap())
                        .unwrap_or(Value::Null),
                )
            }
        }
    };
    Ok(OptionCost {
        key: product_key(o),
        quote: o,
        quote_ids: vec![],
        covered,
        micros,
        cny,
        unknown,
        fx,
    })
}
fn exact(options: &[OptionCost<'_>], keys: &BTreeSet<String>) -> Vec<usize> {
    let keys: Vec<_> = keys.iter().collect();
    let masks: Vec<usize> = options
        .iter()
        .map(|o| {
            keys.iter().enumerate().fold(0, |m, (i, k)| {
                m | if o.covered.contains(*k) { 1 << i } else { 0 }
            })
        })
        .collect();
    let n = 1usize << keys.len();
    // u128 permits detection of aggregate u64 overflow rather than silently losing paths.
    let mut costs: Vec<Option<(usize, u128)>> = vec![None; n];
    let mut prev = vec![None; n];
    costs[0] = Some((0, 0));
    for mask in 0..n {
        if let Some(cost) = costs[mask] {
            for (i, o) in options.iter().enumerate() {
                let next = mask | masks[i];
                if next == mask {
                    continue;
                }
                let candidate = (
                    cost.0 + usize::from(o.cny.is_none()),
                    cost.1 + u128::from(o.cny.unwrap_or(0)),
                );
                if costs[next].is_none_or(|old| candidate < old) {
                    costs[next] = Some(candidate);
                    prev[next] = Some((mask, i));
                }
            }
        }
    }
    let mut at = n - 1;
    let mut selected = Vec::new();
    while at != 0 {
        let (before, i) = prev[at].expect("union cover is reachable");
        selected.push(i);
        at = before;
    }
    selected.reverse();
    selected
}
fn greedy(options: &[OptionCost<'_>], keys: &BTreeSet<String>) -> Vec<usize> {
    let mut remaining = keys.clone();
    let mut selected = Vec::new();
    while !remaining.is_empty() {
        let best = options
            .iter()
            .enumerate()
            .filter_map(|(i, o)| {
                let n = o.covered.intersection(&remaining).count();
                if n == 0 {
                    None
                } else {
                    Some((i, n))
                }
            })
            .min_by(|(a, an), (b, bn)| {
                let x = &options[*a];
                let y = &options[*b];
                x.cny
                    .is_none()
                    .cmp(&y.cny.is_none())
                    .then_with(|| {
                        (u128::from(x.cny.unwrap_or(0)) * (*bn as u128))
                            .cmp(&(u128::from(y.cny.unwrap_or(0)) * (*an as u128)))
                    })
                    .then_with(|| x.key.cmp(&y.key))
            });
        let Some((i, _)) = best else {
            break;
        };
        remaining = remaining.difference(&options[i].covered).cloned().collect();
        selected.push(i);
    }
    selected
}
/// Strict typed request -> deterministic report. SHA binds the canonical typed request;
/// CLI replaces it with SHA of the exact input bytes it consumed.
pub fn evaluate(q: Request) -> Result<Value, String> {
    validate(&q)?;
    let req: BTreeMap<_, _> = q.requirements.iter().map(|r| (r.id.clone(), r)).collect();
    let mut aliases: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in &q.requirements {
        aliases
            .entry(root(&r.id, &req)?.to_owned())
            .or_default()
            .push(r.id.clone());
    }
    let mut blocked = BTreeMap::new();
    let mut needed = BTreeSet::new();
    let mut requirements = Vec::new();
    for (k, members) in &mut aliases {
        members.sort();
        let r = req[k];
        let consistent = members
            .iter()
            .all(|id| req[id].decision == r.decision && alias_evidence(req[id], r));
        // A standalone requirement with incomplete metadata is still a purchase requirement, reviewed per quote.
        let consistent = members.len() == 1 || consistent;
        let evidence = members.iter().all(|id| {
            let r = req[id];
            r.decision == "needs_purchase"
                || r.decision_source
                    .as_ref()
                    .is_some_and(|s| !s.trim().is_empty())
        });
        let issue = if !consistent {
            Some("alias_metadata_or_decision_conflict")
        } else if !evidence {
            Some("decision_evidence_missing")
        } else {
            None
        };
        if let Some(issue) = issue {
            blocked.insert(k.clone(), issue.to_owned());
        }
        if r.decision == "needs_purchase" && issue.is_none() {
            needed.insert(k.clone());
        }
        requirements.push(json!({"id":k,"members":members,"aliases":members.iter().filter(|id|*id!=k).collect::<Vec<_>>(),
            "decision":r.decision,"decision_source":r.decision_source,"decision_evidence_ref":r.decision_evidence_ref,
            "status":if issue.is_some(){"review_required"}else if r.decision=="needs_purchase"{"needs_purchase"}else{"excluded_by_decision"},
            "issue":issue,"file_ready":"not_verified","candidate_links":[],"match_findings":[]}));
    }
    let mut groups: BTreeMap<String, Vec<&Quote>> = BTreeMap::new();
    for o in &q.quotes {
        groups.entry(product_key(o)).or_default().push(o);
    }
    let mut excluded = BTreeMap::new();
    let mut findings: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut candidates: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut options = Vec::new();
    // Inspect every candidate and retain historical findings, then qualify only the latest snapshot.
    for o in &q.quotes {
        for b in &o.recordings {
            let k = root(&b.requirement_id, &req)?.to_owned();
            candidates
                .entry(k.clone())
                .or_default()
                .insert(o.product_url.clone());
            let r = req[&b.requirement_id];
            let status = if !r.target_format.eq_ignore_ascii_case(&o.format) {
                "conflict_format"
            } else {
                match_recording(r, b)
            };
            findings
                .entry(k)
                .or_default()
                .push(json!({"quote_id":o.id,"requirement_id":b.requirement_id,"status":status}));
        }
    }
    for (key, mut history) in groups {
        history.sort_by(|a, b| a.id.cmp(&b.id));
        let stamps_valid=history.iter().all(|o|matches!((o.updated_epoch,o.source.collected_epoch),(Some(u),Some(c)) if u>=c && u<=q.as_of_epoch));
        if !stamps_valid {
            for o in history {
                excluded.insert(o.id.clone(), "revision_time_invalid".into());
            }
            continue;
        }
        let stamp = history.iter().map(|o| o.updated_epoch).max().unwrap();
        let latest: Vec<_> = history
            .iter()
            .copied()
            .filter(|o| o.updated_epoch == stamp)
            .collect();
        let o = latest[0];
        if latest
            .iter()
            .any(|p| latest_signature(p) != latest_signature(o))
        {
            for o in history {
                excluded.insert(o.id.clone(), "same_revision_conflict".into());
            }
            continue;
        }
        let mut cover = BTreeSet::new();
        let mut all_cover = BTreeSet::new();
        let mut bad = false;
        for b in &o.recordings {
            let k = root(&b.requirement_id, &req)?.to_owned();
            all_cover.insert(k.clone());
            let r = req[&b.requirement_id];
            if needed.contains(&k) {
                if match_recording(r, b) == "confirmed"
                    && r.target_format.eq_ignore_ascii_case(&o.format)
                {
                    cover.insert(k);
                } else {
                    bad = true;
                }
            }
        }
        let qualified = if o.item_type == "Track" && all_cover.len() != 1 {
            Err("track_coverage_invalid".into())
        } else if cover.is_empty() {
            Err("no_confirmed_requested_coverage".into())
        } else if bad {
            Err("recording_match_pending_or_conflict".into())
        } else {
            qualify(o, &q, cover)
        };
        match qualified {
            Ok(mut option) => {
                option.quote_ids = history.iter().map(|o| o.id.clone()).collect();
                for old in history {
                    if old.id != o.id {
                        excluded.insert(old.id.clone(), "historical_or_duplicate_snapshot".into());
                    }
                }
                options.push(option);
            }
            Err(reason) => {
                for old in history {
                    excluded.insert(
                        old.id.clone(),
                        if old.updated_epoch == stamp {
                            reason.clone()
                        } else {
                            "superseded_latest_unqualified".into()
                        },
                    );
                }
            }
        }
        let _ = key;
    }
    options.sort_by(|a, b| a.key.cmp(&b.key));
    let coverable: BTreeSet<_> = options
        .iter()
        .flat_map(|o| o.covered.iter().cloned())
        .collect();
    let (algorithm, selected) = if let Some(keys) = &q.selected_product_keys {
        let selected_keys: BTreeSet<_> = keys.iter().collect();
        (
            "ExplicitSelection",
            options
                .iter()
                .enumerate()
                .filter(|(_, o)| selected_keys.contains(&o.key))
                .map(|(i, _)| i)
                .collect(),
        )
    } else if coverable.len() <= 16 && options.len() <= 128 {
        ("ExactKnownOptions", exact(&options, &coverable))
    } else {
        ("GreedyFeasible", greedy(&options, &coverable))
    };
    let selection_basis = if options.iter().any(|o| !o.unknown.is_empty()) {
        "known_components"
    } else {
        "complete_scoped_costs"
    };
    let mut remaining = needed.clone();
    let mut plans = Vec::new();
    let mut unknown_costs = Vec::new();
    let mut original: BTreeMap<String, u64> = BTreeMap::new();
    let mut known = 0u64;
    let mut known_items = 0usize;
    let mut redundant = Vec::new();
    if let Some(keys) = &q.selected_product_keys {
        let mut seen = BTreeSet::new();
        for key in keys {
            if !seen.insert(key) {
                redundant.push(key.clone());
            }
        }
        redundant.sort();
    }
    let mut allocated = BTreeMap::new();
    for i in selected {
        let o = &options[i];
        let fresh: BTreeSet<_> = o.covered.intersection(&remaining).cloned().collect();
        if fresh.is_empty() {
            redundant.push(o.key.clone());
            continue;
        }
        remaining = remaining.difference(&fresh).cloned().collect();
        let cur = o.quote.price.currency.to_ascii_uppercase();
        let subtotal = original.entry(cur).or_default();
        *subtotal = subtotal
            .checked_add(o.micros)
            .ok_or("original_total_overflow")?;
        let allocation = if let Some(c) = o.cny {
            known = known.checked_add(c).ok_or("plan_total_overflow")?;
            known_items += 1;
            let a = allocate(c, &fresh);
            allocated.extend(a.clone());
            Some(a)
        } else {
            None
        };
        for component in &o.unknown {
            unknown_costs.push(json!({"product_key":o.key,"component":component}));
        }
        plans.push(json!({"product_key":o.key,"selected_quote_id":o.quote.id,"quote_ids":o.quote_ids,"covered":o.covered,
            "allocated_requirement_ids":fresh,"original_amount":decimal(o.micros),"currency":o.quote.price.currency.to_ascii_uppercase(),
            "price":o.quote.price,"source":o.quote.source,"product_url":o.quote.product_url,
            "evidence_basis":if o.quote.source.method=="user_confirmed"{"user_attested"}else{"adapter_supplied_not_reverified"},
            "fx":o.fx,"total_cny_cents":o.cny,"allocation_cny_cents":allocation,
            "positive_original_rounded_to_zero_cny":o.micros>0 && o.cny==Some(0)}));
    }
    let mut unknown_ids = remaining;
    unknown_ids.extend(blocked.keys().cloned());
    let no_purchase = needed.is_empty() && blocked.is_empty();
    let known_total = if known_items > 0 || no_purchase {
        Some(known)
    } else {
        None
    };
    let complete = if unknown_ids.is_empty() && unknown_costs.is_empty() {
        known_total
    } else {
        None
    };
    let review = !unknown_ids.is_empty() || !unknown_costs.is_empty();
    let classification = match q.budget.limit_cny_cents {
        None => "no_limit",
        Some(limit) if known_total.is_some_and(|k| k > limit) => "exceeds_budget",
        Some(_) if complete.is_none() => "indeterminate",
        Some(_) => "within_budget",
    };
    for r in &mut requirements {
        let k = r["id"].as_str().unwrap().to_owned();
        r["candidate_links"] = json!(candidates.remove(&k).unwrap_or_default());
        let mut f = findings.remove(&k).unwrap_or_default();
        f.sort_by_key(|v| {
            (
                v["quote_id"].as_str().unwrap().to_owned(),
                v["requirement_id"].as_str().unwrap().to_owned(),
            )
        });
        r["match_findings"] = json!(f);
        r["exclusion_reasons"] = json!(f
            .iter()
            .filter_map(|v| excluded.get(v["quote_id"].as_str().unwrap()))
            .collect::<BTreeSet<_>>());
        r["allocation_cny_cents"] = json!(allocated.get(&k));
        if needed.contains(&k) {
            r["status"] = json!(if unknown_ids.contains(&k) {
                "unknown_quote"
            } else if complete.is_none() {
                "covered_reference_incomplete"
            } else {
                "covered"
            });
        }
    }
    Ok(
        json!({"schema":"mixtape.purchase-budget.report.v1","status":if review{"review_required"}else{"completed"},
        "exit_code":if review{4}else{0},"scope":SCOPE,"as_of_epoch":q.as_of_epoch,
        "request_sha256":hash(&serde_json::to_vec(&q).unwrap()),"tool_version":VERSION,"algorithm":algorithm,
        "selection_basis":selection_basis,"optimality_claim":if algorithm=="ExactKnownOptions"{"provided_qualified_options_only"}else{"no_optimality_claim"},
        "requirements":requirements,"plans":plans,"excluded_quotes":excluded,"redundant_product_keys":redundant,
        "totals":{"original_currency_subtotals":if original.is_empty()&&!no_purchase{Value::Null}else{json!(original.iter().map(|(c,n)|(c.clone(),decimal(*n))).collect::<BTreeMap<_,_>>())},
            "known_subtotal_cny_cents":known_total,"complete_total_cny_cents":complete,"unknown_requirement_ids":unknown_ids,"unknown_cost_components":unknown_costs},
        "budget_classification":classification,"budget_limit_cny_cents":q.budget.limit_cny_cents,
        "exceeds_by_cny_cents":q.budget.limit_cny_cents.and_then(|l|known_total.and_then(|n|n.checked_sub(l))).filter(|n|*n>0),
        "unknowns":{"requirements":unknown_ids,"cost_components":unknown_costs,"decision_or_alias":blocked},
        "warnings":["Offline user/adapter evidence is not live shop verification","Reference FX differs from bank settlement; no worldwide lowest-price claim"],
        "scope_exclusions":["subscription_or_membership","conditional_upgrade","model_or_api_fees","bank_fx_or_fees","physical_goods","unallocated_cart_adjustments"],
        "no_additional_purchase_needed":no_purchase,"no_payment_performed":true,"online_search":"not_run",
        "evidence_assurance":"offline_supplied_not_live_verified","side_effects":[]}),
    )
}
