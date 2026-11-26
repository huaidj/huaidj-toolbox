// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! `HuaiDJEvidence <request.json> <evidence.json> [evidence-full.json] [flags]`
//! or `HuaiDJEvidence check-ids <evidence-request.json> <style-request.json>` (read-only
//! id-space alignment bridge; Q24/M9).
//!
//! Writes the consumer document (`mixtape.style-evidence.v1`, directly usable as
//! the 4th argument of `HuaiDJStyle`) and, optionally, this component's own full
//! record. Prints the online disclosure before the first request and a JSON
//! summary on stdout; errors go to stderr as one JSON object, exit code 2.
use huaidj_online_evidence::{collect, disclosure, now_unix, save_new, Options, Request, EVIDENCE_SCHEMA, PROVENANCE_SCHEMA, REQUEST_SCHEMA};
use serde_json::json;
use std::path::PathBuf;

const USAGE: &str = "usage: HuaiDJEvidence <request.json> <evidence.json> [evidence-full.json] [--online] [--cache <dir>] [--no-probe] [--require-discogs-token] [--forward-musicbrainz-tags-as <discogs|bandcamp|beatport>]\n       HuaiDJEvidence check-ids <evidence-request.json> <style-request.json>   (read-only id-space alignment check; exit 2 when the two documents do not line up)";

struct Args {
    request: PathBuf,
    evidence: PathBuf,
    full: Option<PathBuf>,
    cache: Option<PathBuf>,
    approve_online: bool,
    probe: bool,
    require_discogs_token: bool,
    forward_musicbrainz_tags_as: Option<String>,
}

fn value(raw: &[String], index: &mut usize, name: &str) -> Result<String, String> {
    *index += 1;
    raw.get(*index).cloned().ok_or_else(|| format!("missing_value_for_{name}"))
}

fn parse_args() -> Result<Args, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut positional: Vec<String> = Vec::new();
    let mut cache = None;
    let mut approve_online = false;
    let mut probe = true;
    let mut require_discogs_token = false;
    let mut forward = None;
    let mut index = 0;
    while index < raw.len() {
        let arg = raw[index].clone();
        match arg.as_str() {
            "--cache" => cache = Some(PathBuf::from(value(&raw, &mut index, "--cache")?)),
            "--online" => approve_online = true,
            "--no-probe" => probe = false,
            "--require-discogs-token" => require_discogs_token = true,
            "--forward-musicbrainz-tags-as" => forward = Some(value(&raw, &mut index, "--forward-musicbrainz-tags-as")?),
            "--help" | "-h" => return Err("usage".into()),
            other if other.starts_with("--") => return Err(format!("unknown_flag:{other}")),
            other => positional.push(other.to_string()),
        }
        index += 1;
    }
    if positional.len() < 2 || positional.len() > 3 {
        return Err("usage".into());
    }
    Ok(Args {
        request: PathBuf::from(&positional[0]),
        evidence: PathBuf::from(&positional[1]),
        full: positional.get(2).map(PathBuf::from),
        cache,
        approve_online,
        probe,
        require_discogs_token,
        forward_musicbrainz_tags_as: forward,
    })
}

fn run() -> anyhow::Result<serde_json::Value> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.first().map(String::as_str) == Some("check-ids") {
        return check_ids(&raw[1..]);
    }
    let args = parse_args().map_err(|error| if error == "usage" { anyhow::anyhow!(USAGE) } else { anyhow::anyhow!("{error}\n{USAGE}") })?;
    let input = huaidj_audio_prepare::ReadOnlyFile::open(&args.request).map_err(anyhow::Error::msg)?;
    let request: Request = serde_json::from_slice(&input.raw_limit(4 * 1024 * 1024).map_err(anyhow::Error::msg)?)?;
    anyhow::ensure!(request.schema == REQUEST_SCHEMA, "request_schema");
    for output in [Some(&args.evidence), args.full.as_ref()].into_iter().flatten() {
        anyhow::ensure!(!output.exists(), "output_exists: {}", output.display());
        huaidj_identity_cover::source_index::local_absolute(output).map_err(anyhow::Error::msg)?;
    }
    let mut options = Options::from_request(&request, args.cache.clone(), args.approve_online);
    options.probe_blocked_sites = args.probe && request.probe_blocked_sites.unwrap_or(true);
    options.discogs_require_token = options.discogs_require_token || args.require_discogs_token;
    options.forward_musicbrainz_tags_as = args.forward_musicbrainz_tags_as.clone().or(options.forward_musicbrainz_tags_as);
    // Plan §09 O2: purpose, data and recipient are stated before anything is sent.
    let disclosure = disclosure(&request, &options);
    println!("{}", json!({"phase": "online_disclosure", "disclosure": disclosure, "generated_unix": now_unix()}));
    let started = now_unix();
    let bundle = collect(&request, &options, &|item| println!("{item}"))?;
    save_new(&args.evidence, &bundle.consumer)?;
    if let Some(full) = &args.full {
        save_new(full, &bundle.provenance)?;
    }
    Ok(json!({
        "status": "ok",
        "evidence": args.evidence,
        "evidence_schema": EVIDENCE_SCHEMA,
        "full": args.full,
        "full_schema": PROVENANCE_SCHEMA,
        "online_approved": options.approve_online,
        "processed_count": bundle.consumer["tracks"].as_array().map(Vec::len).unwrap_or(0),
        "totals": bundle.provenance["totals"],
        "sites": bundle.provenance["sites"],
        "started_unix": started,
        "finished_unix": now_unix(),
        "formal_library_write": false,
        "audio_uploaded": false,
    }))
}

/// Q24/M9 read-only bridge: verify both request documents share one id space before the
/// online run. `HuaiDJStyle` joins the evidence document to its own inputs by `id` string
/// equality, so a mismatch would silently leave tracks without online evidence.
fn check_ids(rest: &[String]) -> anyhow::Result<serde_json::Value> {
    anyhow::ensure!(rest.len() == 2, "{USAGE}");
    let evidence_pin = huaidj_audio_prepare::ReadOnlyFile::open(std::path::Path::new(&rest[0]))
        .map_err(anyhow::Error::msg)?;
    let evidence: Request = serde_json::from_slice(
        &evidence_pin
            .raw_limit(4 * 1024 * 1024)
            .map_err(anyhow::Error::msg)?,
    )?;
    anyhow::ensure!(evidence.schema == REQUEST_SCHEMA, "evidence_request_schema");
    let style_pin = huaidj_audio_prepare::ReadOnlyFile::open(std::path::Path::new(&rest[1]))
        .map_err(anyhow::Error::msg)?;
    let style: huaidj_style_classifier::Request = serde_json::from_slice(
        &style_pin
            .raw_limit(4 * 1024 * 1024)
            .map_err(anyhow::Error::msg)?,
    )?;
    anyhow::ensure!(
        style.schema == "mixtape.style-request.v1",
        "style_request_schema"
    );
    let report = huaidj_online_evidence::bridge::check_id_alignment(&evidence, &style);
    evidence_pin.check().map_err(anyhow::Error::msg)?;
    style_pin.check().map_err(anyhow::Error::msg)?;
    if report["aligned"] != json!(true) {
        println!("{report}");
        anyhow::bail!(
            "id_alignment_not_matched: see stdout report (only_in_evidence_request / only_in_style_request / duplicate_evidence_ids)"
        );
    }
    Ok(report)
}

fn main() {
    match run() {
        Ok(summary) => println!("{summary}"),
        Err(error) => {
            eprintln!("{}", json!({"status": "ERROR", "error": format!("{error:#}")}));
            std::process::exit(2);
        }
    }
}
