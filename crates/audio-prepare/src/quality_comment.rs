//! Lossy-source quality line -> one tool-owned block in `djmdContent.Commnt` (Q7).
//!
//! Trigger (plan §7.2): the source is lossy — an NCM-decoded MP3/AAC or an
//! output that is still lossy. A lossless container is out of scope on purpose:
//! "is this really lossless" is the authenticity question (Q21/D17), and this
//! module never decides it.
//!
//! Facts, both read-only:
//! - declared bitstream facts for MP3 come from the in-repo frame scanner
//!   (`crates/mp3-frames`, the same `FrameStats` the native checker prints);
//! - the bandwidth clue comes from `spectral::analyze`, the same bounded
//!   `ffmpeg` measurement the health scan persists (`band_start_hz` 14000,
//!   `band_width_hz` 1000). Coarser than the legacy 8192-point FFT, so the
//!   measured drop is reported as measured and its resolution is written into
//!   the plan; the tier bands stay the legacy ones.
//!
//! Marker contract, extracted from the legacy implementations before writing
//! this module (the plan requires the full set, not a guess):
//! - `[HUAIDJ_VOL] … [/HUAIDJ_VOL]` — `legacy:scripts/rekordbox_loudness_comment.py:90-111`
//!   (block merge: replace only the tool-owned block, keep user text and other
//!   tool blocks);
//! - `[HUAIDJ_STYLE] … [/HUAIDJ_STYLE]` — `legacy:scripts/rekordbox_write_style_comments.py:31-33,117-146`
//!   (same merge rule, case-insensitive regex);
//! - `[MIXTAPE] … [/MIXTAPE]` — the historical shape kept as a fixture in this
//!   repo, `apps/dj-tools/src/curation.rs:851`;
//! - `163 key(Don't modify):` — the platform marker a merge must never touch,
//!   seen in `legacy:scripts/rekordbox_vibe_comment.py:33`.
//!
//! Rules kept from the plan: anything outside our block is preserved byte for
//! byte; our block is replaced in place (idempotent, no duplicates); an
//! unterminated marker is never guessed at — a fresh block is appended; an
//! empty comment gets only the block; a comment with user text gets
//! `text + one space + block`.
//!
//! This subcommand never opens the database. It writes a reviewable plan
//! (`mixtape.quality-comment-plan.v1`) that the importer executes under the
//! user-present write gates, so "检测结论写进备注" stays a two-step, reviewable
//! operation.

use super::*;
use huaidj_comment_blocks::{
    canonical_verdict_phrase, merge as merge_blocks, source_label, NewBlock, StreamFacts,
    KNOWN_MARKERS, MARKER_HUAIDJ_QUALITY,
};
use huaidj_mp3_frames as mp3;

pub const REQUEST_SCHEMA: &str = "mixtape.quality-comment-request.v1";
pub const PLAN_SCHEMA: &str = "mixtape.quality-comment-plan.v1";
pub const USAGE: &str = "usage: audio quality-comment plan REQUEST REQUEST-SHA256 --out NEW_DIR [--ffmpeg ABS_FFMPEG FFMPEG-SHA256] --json";
/// The block is the product's shared one: `huaidj-comment-blocks` (Q20) owns the
/// marker, the merge rule and the wording table. This module only supplies an
/// independently measured verdict into that contract — a second marker or a
/// second merge implementation would be exactly the drift the audit fights.
pub const QUAL_OPEN: &str = MARKER_HUAIDJ_QUALITY.open;
pub const QUAL_CLOSE: &str = MARKER_HUAIDJ_QUALITY.close;
/// Platform marker inside rekordbox comments: preserved byte for byte (a legacy
/// residue in the shared registry, `huaidj-comment-blocks::LEGACY_RESIDUE`).
pub const PLATFORM_MARKER: &str = "163 key(Don't modify):";
/// Legacy tier bands: cutoff >= band -> tier (C3 findings §5.3, the thresholds
/// verified in the old `check_audio_quality.py:147-179`: 19.5k / 18k / 15.5k).
pub const TIER_BANDS: [(u32, u32); 4] = [(320, 19_500), (256, 18_000), (160, 15_500), (128, 0)];
/// Same four bands on the declared-bitrate side.
const BITRATE_TIER_FLOORS: [(u32, f64); 4] = [(320, 288.0), (256, 208.0), (160, 144.0), (128, 0.0)];

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Track {
    id: String,
    path: PathBuf,
    #[serde(default)]
    existing_comment: Option<String>,
    /// Optional already-persisted spectral facts (same shape the health scan
    /// writes). When absent and `--ffmpeg` is given, the clue is measured fresh.
    #[serde(default)]
    spectrum: Option<Value>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: String,
    tracks: Vec<Track>,
}

/// Declared bitstream facts (what the file says about itself).
#[derive(Debug, Clone, PartialEq)]
pub struct Declared {
    pub container: String,
    pub lossy: bool,
    pub bitrate_kbps: Option<f64>,
    pub bitrate_mode: Option<String>,
}

/// Bandwidth clue: a drop, a full band (with the share of energy the 14–22 kHz
/// region actually carries), or nothing measured.
#[derive(Debug, Clone, PartialEq)]
pub enum BandClue {
    FullBand { hf_share: f64 },
    Dropped(u32),
    NotMeasured(String),
}

/// Below this share of the measured energy the 14–22 kHz region carries almost
/// nothing. Measured on this library: the lowest lossless WAV sits at 3.07e-07
/// and the lowest clean 320 kbps CBR MP3 at 1.32e-06 (median 4.27e-04), so the
/// floor is set above both and never turns quiet lossless audio into an
/// accusation — an empty band is reported as "cannot tell", not as a transcode.
pub const HF_SHARE_FLOOR: f64 = 1e-5;

/// The share of measured energy that the 14–22 kHz bands carry.
pub fn hf_share(spectrum: &Value) -> Option<f64> {
    let bands = spectrum["relative_band_energy"].as_array()?;
    let mut sum = 0.0;
    for band in bands {
        sum += band.as_f64()?;
    }
    Some(sum)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Judgement {
    /// This module's measurement verdict (kept in the plan as evidence).
    pub verdict: &'static str,
    /// The same judgement in the shared (Q21) code vocabulary.
    pub code: &'static str,
    /// `None` when no comment is warranted (lossless container).
    pub line: Option<String>,
    pub declared_tier_kbps: Option<u32>,
    pub observed_tier_kbps: Option<u32>,
    pub notes: Vec<String>,
}

// ---- pure core -------------------------------------------------------------

/// Last ASCII-case-insensitive occurrence (the legacy regexes were IGNORECASE
/// and last-one-wins, as in `style-classifier::decision::parse_comment_block`).
fn find_ascii_ci(hay: &str, needle: &str) -> Option<usize> {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len())
        .rev()
        .find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// Append-or-update our block through the product's shared merge: user text and
/// every foreign block stay byte for byte, our own block is replaced in place
/// and duplicates of it are dropped (`huaidj-comment-blocks::merge`, Q20).
pub fn apply_quality_block(existing: &str, block: &str) -> String {
    let body = block.trim();
    let body = body.strip_prefix(QUAL_OPEN).unwrap_or(body);
    let body = body.strip_suffix(QUAL_CLOSE).unwrap_or(body);
    merge_blocks(existing, &[NewBlock::wrap(MARKER_HUAIDJ_QUALITY, body)])
}

/// Machine blocks found in a comment, in the shared registry's order.
pub fn blocks_present(comment: &str) -> Vec<String> {
    KNOWN_MARKERS
        .iter()
        .filter(|m| find_ascii_ci(comment, m.open).is_some())
        .map(|m| m.open.to_string())
        .collect()
}

/// Shared markers whose opening marker has no closing marker: an explicit note,
/// because a merge must not swallow the rest of the user's text on such a shape.
pub fn unterminated_blocks(comment: &str) -> Vec<String> {
    let mut out = Vec::new();
    for m in KNOWN_MARKERS {
        if let Some(at) = find_ascii_ci(comment, m.open) {
            if find_ascii_ci(&comment[at..], m.close).is_none() {
                out.push(m.open.to_string());
            }
        }
    }
    out
}

/// Cutoff -> tier with the legacy bands. `None` means "no drop measured at
/// all", which is the full band, not a missing measurement.
pub fn cutoff_tier_kbps(cutoff_hz: u32) -> u32 {
    TIER_BANDS
        .iter()
        .find(|(_, floor)| cutoff_hz >= *floor)
        .map(|(tier, _)| *tier)
        .unwrap_or(128)
}

/// Declared bitrate -> tier on the same four bands.
pub fn bitrate_tier_kbps(kbps: f64) -> u32 {
    BITRATE_TIER_FLOORS
        .iter()
        .find(|(_, floor)| kbps >= *floor)
        .map(|(tier, _)| *tier)
        .unwrap_or(128)
}

/// The shared renderer's source label input: the format name plus, for lossy
/// containers only, the declared bitrate.
fn stream_facts(declared: &Declared) -> StreamFacts {
    let kbps = declared.bitrate_kbps.filter(|k| *k > 0.0);
    StreamFacts {
        format_name: declared.container.clone(),
        codec_name: declared.container.clone(),
        bit_rate_bps: kbps.map(|k| (k * 1000.0).round() as u64),
        container_lossy: declared.lossy,
        codec_known_lossy: declared.lossy,
        ..Default::default()
    }
}

fn shared_head(declared: &Declared) -> String {
    let label = source_label(&stream_facts(declared));
    if label.is_empty() {
        "来源为有损格式".to_string()
    } else {
        format!("来源 {label}")
    }
}

/// The measurement verdict expressed in the shared (Q21) code vocabulary, so
/// the phrase table lives in exactly one place. An untiered lossy container is
/// only called a suspected transcode when a drop was actually measured.
pub fn shared_code(verdict: &str, measured_drop: bool) -> &'static str {
    match verdict {
        "lossy_consistent" => "no_anomaly_detected",
        "lossy_lower_tier_suspected" => "suspected_transcode",
        "lossy_untiered" if measured_drop => "suspected_transcode",
        _ => "undetermined",
    }
}

/// `来源 MP3 320kbps，检测未见异常` — head from the shared label, tail from the
/// shared phrase table.
fn line_for(declared: &Declared, verdict: &str, measured_drop: bool) -> String {
    let phrase =
        canonical_verdict_phrase(shared_code(verdict, measured_drop)).unwrap_or("还需要你听一下");
    format!("{}，{phrase}", shared_head(declared))
}

fn khz_text(cutoff_hz: u32) -> String {
    let value = f64::from(cutoff_hz) / 1000.0;
    if (value - value.round()).abs() < f64::EPSILON {
        format!("{}kHz", value.round() as i64)
    } else {
        format!("{value:.1}kHz")
    }
}

/// The whole judgement, pure: declared facts + band clue -> verdict and the one
/// short, non-technical line a DJ reads in rekordbox. Never claims a master
/// authenticity; every wording is about what was measured. The measured detail
/// (cutoff Hz, band share, tiers) rides in [`Judgement::notes`] and in the plan,
/// never in the user-facing sentence.
pub fn judge(declared: &Declared, clue: &BandClue) -> Judgement {
    if !declared.lossy {
        return Judgement {
            verdict: "not_lossy_container",
            code: "not_a_lossy_source",
            line: None,
            declared_tier_kbps: None,
            observed_tier_kbps: None,
            notes: vec!["非有损容器的检测结论不在这里下（Q21/D17 负责真伪判定）。".into()],
        };
    }
    let declared_tier = declared.bitrate_kbps.map(bitrate_tier_kbps);
    let observed_tier = match clue {
        BandClue::Dropped(hz) => Some(cutoff_tier_kbps(*hz)),
        BandClue::FullBand { .. } => Some(320),
        BandClue::NotMeasured(_) => None,
    };
    let measured_drop = matches!(clue, BandClue::Dropped(_));
    let weak_high_band =
        matches!(clue, BandClue::FullBand { hf_share } if *hf_share < HF_SHARE_FLOOR);
    if weak_high_band {
        let verdict = "lossy_high_band_weak";
        return Judgement {
            verdict,
            code: shared_code(verdict, measured_drop),
            line: Some(line_for(declared, verdict, measured_drop)),
            declared_tier_kbps: declared_tier,
            observed_tier_kbps: None,
            notes: vec![
                "14–22 kHz 没有可用能量：这既可能是低码率转码，也可能是母带本身缺少高频，所以不下结论。"
                    .into(),
            ],
        };
    }
    let (verdict, note) = match (declared_tier, observed_tier) {
        (Some(tier), Some(observed)) if observed < tier => (
            "lossy_lower_tier_suspected",
            format!(
                "带宽线索低于声明码率档（声明 {tier} 档 / 实测 {}），只说明带宽，不断言母带来源。",
                khz_text(match clue {
                    BandClue::Dropped(hz) => *hz,
                    _ => 0,
                })
            ),
        ),
        (Some(tier), Some(observed)) => (
            "lossy_consistent",
            format!("声明码率档（{tier}）与实测带宽档（{observed}）一致。"),
        ),
        (Some(tier), None) => (
            "lossy_cutoff_unknown",
            format!("声明码率档 {tier}，本次没有可用的频谱测量；不发未见异常。"),
        ),
        (None, _) => (
            "lossy_untiered",
            match clue {
                BandClue::Dropped(hz) => {
                    format!("有损容器但无声明码率事实；实测频谱止于 {}。", khz_text(*hz))
                }
                _ => "有损容器但无声明码率事实，也没有可用的频谱测量。".to_string(),
            },
        ),
    };
    Judgement {
        verdict,
        code: shared_code(verdict, measured_drop),
        line: Some(line_for(declared, verdict, measured_drop)),
        declared_tier_kbps: declared_tier,
        observed_tier_kbps: observed_tier,
        notes: vec![note],
    }
}

/// Short prose for a container name in the plan, never rendered to the user.
fn container_of(head: &[u8]) -> Option<(&'static str, bool)> {
    // Returns (container, lossy_family).
    if head.len() < 4 {
        return None;
    }
    let starts = |s: &[u8]| head.starts_with(s);
    if starts(b"fLaC") {
        return Some(("flac", false));
    }
    if starts(b"RIFF") || starts(b"RF64") {
        return Some(("wav", false));
    }
    if starts(b"FORM") {
        return Some(("aiff", false));
    }
    if starts(b"MAC ") {
        return Some(("ape", false));
    }
    if starts(b"wvpk") {
        return Some(("wvpack", false));
    }
    if starts(b"ID3") || (head[0] == 0xFF && head[1] & 0xE0 == 0xE0 && (head[1] >> 1) & 0x03 != 0) {
        // MPEG audio sync: layer bits must not be the reserved value, otherwise
        // an ADTS AAC frame (0xFFF0/0xFFF1/0xFFF8/0xFFF9) would be read as MP3.
        return Some(("mp3", true));
    }
    if head[0] == 0xFF && head[1] & 0xF6 == 0xF0 {
        return Some(("aac", true));
    }
    if starts(b"OggS") {
        return Some(("ogg", true));
    }
    if head.len() >= 8 && &head[4..8] == b"ftyp" {
        // MP4 family: could be AAC (lossy) or ALAC (lossless) — not classified
        // here without a codec fact, so it is reported as unknown instead.
        return Some(("m4a", false));
    }
    if starts(b"CTENFDAM") {
        return Some(("ncm", false));
    }
    None
}

fn declared_from_mp3(stats: &mp3::FrameStats) -> Declared {
    let mode = stats.bitrate_mode.as_str();
    let kbps = if mode == "CBR" {
        f64::from(stats.mode_bitrate_kbps)
    } else {
        stats.average_bitrate_kbps
    };
    Declared {
        container: "mp3".into(),
        lossy: true,
        bitrate_kbps: (kbps > 0.0).then_some(kbps),
        bitrate_mode: Some(mode.to_string()),
    }
}

fn band_clue_from(spectrum: &Value) -> BandClue {
    match spectrum["state"].as_str() {
        Some("measured") => match spectrum["strong_bandwidth_drop_hz"].as_u64() {
            Some(hz) => BandClue::Dropped(hz as u32),
            // Without a band array the share is treated as healthy: a missing
            // number must never turn into an accusation.
            None => BandClue::FullBand {
                hf_share: hf_share(spectrum).unwrap_or(1.0),
            },
        },
        Some(other) => BandClue::NotMeasured(format!("spectrum_state={other}")),
        None => BandClue::NotMeasured("spectrum_state_missing".into()),
    }
}

/// One plan item, built from already-acquired facts (kept separate from I/O so
/// the merge and the wording are unit-testable without media).
#[allow(clippy::too_many_arguments)]
fn plan_item(
    id: &str,
    path: &Path,
    before_comment: &str,
    comment_known: bool,
    declared: &Declared,
    clue: &BandClue,
    spectrum: Option<&Value>,
    declared_facts: Option<&Value>,
) -> Value {
    let judgement = judge(declared, clue);
    let block = judgement
        .line
        .as_ref()
        .map(|line| format!("{QUAL_OPEN}{line}{QUAL_CLOSE}"));
    let after = block
        .as_ref()
        .map(|b| apply_quality_block(before_comment, b))
        .unwrap_or_else(|| before_comment.to_string());
    let changed = judgement.line.is_some() && after != before_comment;
    let mut item = json!({
        "id": id,
        "path": path,
        "container": declared.container,
        "lossy_family": declared.lossy,
        "declared": {
            "source": declared_facts.is_some().then_some("mp3_frame_scan"),
            "bitrate_kbps": declared.bitrate_kbps,
            "bitrate_mode": declared.bitrate_mode,
            "facts": declared_facts,
        },
        "band_clue": {
            "kind": match clue { BandClue::FullBand { .. } => "full_band", BandClue::Dropped(_) => "dropped", BandClue::NotMeasured(_) => "not_measured" },
            "reason": match clue { BandClue::NotMeasured(r) => Some(r.clone()), _ => None },
            "strong_bandwidth_drop_hz": match clue { BandClue::Dropped(hz) => Some(*hz), _ => None },
            "hf_share": match clue { BandClue::FullBand { hf_share } => Some(*hf_share), _ => None },
            "hf_share_floor": HF_SHARE_FLOOR,
            "observed_tier_kbps": judgement.observed_tier_kbps,
            "spectrum": spectrum,
        },
        "declared_tier_kbps": judgement.declared_tier_kbps,
        "verdict": judgement.verdict,
        "verdict_code": judgement.code,
        "line": judgement.line,
        "block": block,
        "existing_comment_known": comment_known,
        "foreign_blocks_present": blocks_present(before_comment),
        "unterminated_blocks": unterminated_blocks(before_comment),
        "commnt_before": comment_known.then_some(before_comment),
        "commnt_after": judgement.line.is_some().then_some(after),
        "changed": changed,
        "notes": judgement.notes,
    });
    item["source_write"] = json!(false);
    item
}

fn refused(id: &str, path: &Path, reason: &str) -> Value {
    json!({
        "id": id,
        "path": path,
        "container": Value::Null,
        "lossy_family": false,
        "verdict": "refused",
        "line": Value::Null,
        "block": Value::Null,
        "changed": false,
        "reason": reason,
    })
}

// ---- CLI ------------------------------------------------------------------

pub fn capabilities() -> Value {
    json!({
        "schema": "mixtape.quality-comment-capabilities.v1",
        "version": VERSION,
        "command": USAGE,
        "plan_schema": PLAN_SCHEMA,
        "request_schema": REQUEST_SCHEMA,
        "target": {"table": "djmdContent", "column": "Commnt"},
        "block": [QUAL_OPEN, QUAL_CLOSE],
        "block_owner": "huaidj-comment-blocks (Q20)",
        "verdict_codes": {"lossy_consistent": "no_anomaly_detected", "lossy_lower_tier_suspected": "suspected_transcode", "lossy_high_band_weak": "undetermined", "lossy_cutoff_unknown": "undetermined", "lossy_untiered": "undetermined", "not_lossy_container": "not_a_lossy_source"},
        "foreign_blocks_preserved": KNOWN_MARKERS.iter().map(|m| json!({"open": m.open, "close": m.close, "owner": m.owner})).collect::<Vec<_>>(),
        "platform_marker_preserved": PLATFORM_MARKER,
        "tier_bands": TIER_BANDS.iter().map(|(tier, floor)| json!({"tier_kbps": tier, "cutoff_hz_at_least": floor})).collect::<Vec<_>>(),
        "verdicts": ["not_lossy_container", "lossy_consistent", "lossy_lower_tier_suspected", "lossy_cutoff_unknown", "lossy_high_band_weak", "lossy_untiered", "refused"],
        "facts": {"declared": "huaidj-mp3-frames FrameStats (full frame scan, user-independent)", "bandwidth": "spectral::analyze hann_2048_fft_128 first 60 seconds, band_start_hz 14000, band_width_hz 1000"},
        "merge": "user text and every foreign block preserved byte for byte; only [HUAIDJ_QUAL] is replaced in place; unterminated marker appends a fresh block",
        "auto_write": false,
        "source_write": false,
        "database_write": false,
        "exits": {"0": "completed", "2": "invalid_request", "3": "io_or_dependency_failure", "4": "output_exists"},
        "notes": [
            "只处理有损源；无损容器的真伪判定属 Q21（D17）。",
            "频谱是线索：带宽过滤、源采样率、母带处理与有损编码都能解释截止频率，本命令不宣判母带真伪。",
            "写库是入库器（D1）在用户在场时的第二步；本命令只产出可审阅计划。"
        ],
    })
}

/// Whole-file SHA-256 without loading the file into memory. `bytes()` refuses
/// documents over 8 MiB by design, and a real track is far larger than that.
fn file_sha256(path: &Path) -> Result<(String, u64)> {
    let mut f = read_lease(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((format!("{:x}", hasher.finalize()), total))
}

/// Read-only evidence for one source: re-hashed after the run, so
/// `sources_unchanged` is a measurement and not an assertion.
fn source_evidence(id: &str, path: &Path, bytes_before: u64, sha_before: &str) -> Result<Value> {
    let (sha_after, bytes_after) = file_sha256(path)?;
    Ok(json!({
        "id": id,
        "path": path,
        "bytes_before": bytes_before,
        "sha256_before": sha_before,
        "bytes_after": bytes_after,
        "sha256_after": sha_after,
        "unchanged": sha_before == sha_after && bytes_before == bytes_after,
    }))
}

fn plan(args: &[String]) -> Result<(i32, Value)> {
    // audio quality-comment plan REQ SHA --out DIR [--ffmpeg FF FF_SHA] --json
    let ffmpeg = match args.len() {
        8 => None,
        11 if args[7] == "--ffmpeg" => Some((Path::new(&args[8]), args[9].clone())),
        _ => return Ok((2, rejected(USAGE))),
    };
    if args[0] != "audio" || args[1] != "quality-comment" || args[2] != "plan" || args[5] != "--out"
    {
        return Ok((2, rejected(USAGE)));
    }
    let raw = bytes(Path::new(&args[3]))?;
    if hash(&raw) != args[4] {
        return Ok((2, rejected("request_sha256_mismatch")));
    }
    let request: Request = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(e) => return Ok((2, rejected(&format!("invalid_request_json:{e}")))),
    };
    if request.schema != REQUEST_SCHEMA {
        return Ok((2, rejected("request_schema")));
    }
    if request.tracks.is_empty() || request.tracks.len() > 10_000 {
        return Ok((2, rejected("request_track_count")));
    }
    let mut ids = std::collections::BTreeSet::new();
    for t in &request.tracks {
        if t.id.trim().is_empty() || !ids.insert(t.id.clone()) {
            return Ok((2, rejected("request_duplicate_or_empty_id")));
        }
        if t.path.as_os_str().is_empty() {
            return Ok((2, rejected("request_track_path")));
        }
    }
    let out = local_absolute(Path::new(&args[6]))?;
    if out.exists() {
        return Ok((
            4,
            json!({"schema":PLAN_SCHEMA,"status":"conflict","error":"output_exists","source_write":false,"database_write":false}),
        ));
    }
    let ffmpeg_pin = match &ffmpeg {
        Some((path, expected)) => {
            let p = local_absolute(path)?;
            no_links(&p)?;
            let (observed, _) = file_sha256(&p)?;
            if &observed != expected {
                return Ok((
                    3,
                    json!({"schema":PLAN_SCHEMA,"status":"failed","error":"ffmpeg_pin_mismatch","observed_sha256":observed,"source_write":false,"database_write":false}),
                ));
            }
            Some(json!({"path": p, "sha256": observed}))
        }
        None => None,
    };
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    let mut sources: Vec<Value> = Vec::new();
    for (index, t) in request.tracks.iter().enumerate() {
        no_links(&t.path)?;
        let path = local_absolute(&t.path)?;
        let head = {
            let mut f = read_lease(&path)?;
            let mut head = [0u8; 12];
            let n = f.read(&mut head).map_err(|e| e.to_string())?;
            head[..n].to_vec()
        };
        let (sha_before, bytes_before) = file_sha256(&path)?;
        let Some((container, lossy)) = container_of(&head) else {
            sources.push(source_evidence(&t.id, &path, bytes_before, &sha_before)?);
            items.push(refused(&t.id, &path, "unrecognised_container_signature"));
            continue;
        };
        let (declared, declared_facts) = if container == "mp3" {
            let mut f = read_lease(&path)?;
            let size = f.metadata().map_err(|e| e.to_string())?.len();
            match mp3::analyze(&mut f, size, mp3::ScanPolicy::default(), || false) {
                Ok(stats) => {
                    let facts = serde_json::to_value(&stats).map_err(|e| e.to_string())?;
                    (declared_from_mp3(&stats), Some(facts))
                }
                Err(e) => {
                    sources.push(source_evidence(&t.id, &path, bytes_before, &sha_before)?);
                    items.push(refused(
                        &t.id,
                        &path,
                        &format!("mp3_frame_scan:{}", e.detail),
                    ));
                    continue;
                }
            }
        } else {
            (
                Declared {
                    container: container.into(),
                    lossy,
                    bitrate_kbps: None,
                    bitrate_mode: None,
                },
                None,
            )
        };
        let mut spectrum = t.spectrum.clone();
        if spectrum.is_none() {
            if let Some((ffmpeg_path, _)) = &ffmpeg {
                let work = out.join(format!("spectrum-{index:05}"));
                fs::create_dir(&work).map_err(|e| e.to_string())?;
                spectrum = Some(spectral::analyze(ffmpeg_path, &path, &work, None)?);
            }
        }
        let clue = match &spectrum {
            Some(s) => band_clue_from(s),
            None => BandClue::NotMeasured("spectrum_not_measured".into()),
        };
        let before = t.existing_comment.clone().unwrap_or_default();
        let known = t.existing_comment.is_some();
        let mut item = plan_item(
            &t.id,
            &path,
            &before,
            known,
            &declared,
            &clue,
            spectrum.as_ref(),
            declared_facts.as_ref(),
        );
        let (sha_after, _) = file_sha256(&path)?;
        item["sha256_before"] = json!(sha_before);
        item["sha256_after"] = json!(sha_after);
        item["unchanged"] = json!(sha_before == sha_after);
        sources.push(source_evidence(&t.id, &path, bytes_before, &sha_before)?);
        items.push(item);
    }
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for item in &items {
        if let Some(v) = item["verdict"].as_str() {
            *counts.entry(v.to_string()).or_default() += 1;
        }
    }
    let sources_unchanged = sources
        .iter()
        .all(|s| s["unchanged"].as_bool().unwrap_or(false));
    let plan = json!({
        "schema": PLAN_SCHEMA,
        "version": VERSION,
        "status": "completed",
        "exit_code": 0,
        "target": {"table": "djmdContent", "column": "Commnt", "block": [QUAL_OPEN, QUAL_CLOSE]},
        "foreign_blocks_preserved": KNOWN_MARKERS.iter().map(|m| json!(m.open)).collect::<Vec<_>>(),
        "platform_marker_preserved": PLATFORM_MARKER,
        "ffmpeg_pin": ffmpeg_pin,
        "auto_write": false,
        "source_write": false,
        "database_write": false,
        "requires_user_acceptance": true,
        "items": items,
        "sources": sources,
        "counts": counts,
        "sources_unchanged": sources_unchanged,
        "summary_zh": "已生成备注写入计划（只读检测）：计划交入库器在用户核对后执行，本命令未写文件、未写数据库。",
    });
    write_plan(&out, &plan)?;
    Ok((0, plan))
}

fn rejected(detail: &str) -> Value {
    json!({
        "schema": PLAN_SCHEMA,
        "status": "rejected",
        "error": detail,
        "source_write": false,
        "database_write": false,
        "rb_write": false,
    })
}

/// Plan documents are written through a temporary name and renamed inside the
/// fresh output directory (B2-M4 keeps non-atomic result documents on the defect
/// list; a new writer must not add another one).
fn write_plan(out: &Path, plan: &Value) -> Result<()> {
    let tmp = out.join("quality-comment-plan.json.tmp");
    let final_path = out.join("quality-comment-plan.json");
    let body = serde_json::to_vec_pretty(plan).map_err(|e| e.to_string())?;
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    f.write_all(&body).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    fs::rename(&tmp, &final_path).map_err(|e| e.to_string())
}

pub fn cli(args: &[String]) -> (i32, Value) {
    if args.last().map(String::as_str) != Some("--json") {
        return (2, rejected("json_required"));
    }
    if args.starts_with(&[
        "audio".into(),
        "quality-comment".into(),
        "capabilities".into(),
    ]) {
        return (0, capabilities());
    }
    match plan(args) {
        Ok(v) => v,
        Err(e) => (
            3,
            json!({"schema":PLAN_SCHEMA,"status":"failed","error":e,"source_write":false,"database_write":false}),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mp3_declared(kbps: u32, mode: &str) -> Declared {
        Declared {
            container: "mp3".into(),
            lossy: true,
            bitrate_kbps: Some(f64::from(kbps)),
            bitrate_mode: Some(mode.into()),
        }
    }

    fn line(declared: &Declared, clue: &BandClue) -> String {
        judge(declared, clue).line.unwrap_or_default()
    }

    /// A measured band with healthy 14–22 kHz energy.
    fn full_band() -> BandClue {
        BandClue::FullBand { hf_share: 4.27e-4 }
    }

    // ---- marker contract ---------------------------------------------------

    #[test]
    fn empty_comment_gets_only_the_block() {
        let block = format!("{QUAL_OPEN}来源 MP3 320kbps，检测未见异常{QUAL_CLOSE}");
        assert_eq!(apply_quality_block("", &block), block);
        assert_eq!(apply_quality_block("   ", &block), block);
    }

    #[test]
    fn user_text_is_preserved_with_one_space() {
        let block = format!("{QUAL_OPEN}来源 MP3 320kbps，检测未见异常{QUAL_CLOSE}");
        assert_eq!(
            apply_quality_block("现场录音   ", &block),
            format!("现场录音 {block}")
        );
    }

    #[test]
    fn historical_mixtape_block_and_user_text_survive_byte_for_byte() {
        // The repo's own historical shape (curation.rs:851) plus a legacy VOL
        // block and the platform marker.
        let existing = "manual [MIXTAPE]+1.2dB[/MIXTAPE]\n163 key(Don't modify):abc+/=";
        let block = format!("{QUAL_OPEN}来源 MP3 320kbps，检测未见异常{QUAL_CLOSE}");
        let merged = apply_quality_block(existing, &block);
        assert!(
            merged.starts_with(existing),
            "user text and platform marker kept"
        );
        assert_eq!(merged, format!("{existing} {block}"));
        let seen = blocks_present(&merged);
        assert!(seen.contains(&"[MIXTAPE]".to_string()));
        assert!(seen.contains(&QUAL_OPEN.to_string()));
        // The platform marker is not a block (shared registry: legacy residue)
        // and is preserved as user text instead.
        assert!(merged.contains(PLATFORM_MARKER));
        assert!(!seen.contains(&PLATFORM_MARKER.to_string()));
    }

    #[test]
    fn legacy_vol_and_style_blocks_are_never_rewritten() {
        let existing = "用户的原文 [HUAIDJ_STYLE] Techno 0.912 [/HUAIDJ_STYLE] [HUAIDJ_VOL]\nVOL +1.2dB\n[/HUAIDJ_VOL]";
        let block = format!("{QUAL_OPEN}来源 MP3 320kbps，检测未见异常{QUAL_CLOSE}");
        let merged = apply_quality_block(existing, &block);
        for keep in [
            "用户的原文",
            "[HUAIDJ_STYLE] Techno 0.912 [/HUAIDJ_STYLE]",
            "[HUAIDJ_VOL]\nVOL +1.2dB\n[/HUAIDJ_VOL]",
        ] {
            assert!(merged.contains(keep), "lost {keep}");
        }
        assert!(merged.ends_with(&block));
    }

    #[test]
    fn our_block_is_replaced_in_place_and_the_merge_is_idempotent() {
        let first = format!("{QUAL_OPEN}来源 MP3 320kbps，未测频谱{QUAL_CLOSE}");
        let second = format!("{QUAL_OPEN}来源 MP3 320kbps，检测未见异常{QUAL_CLOSE}");
        let existing = format!("用户原文 {first} 尾注");
        let merged = apply_quality_block(&existing, &second);
        assert_eq!(merged, format!("用户原文 {second} 尾注"));
        assert_eq!(apply_quality_block(&merged, &second), merged);
        // Case-insensitive marker, as the legacy regexes were.
        let lower = format!("用户原文 {}尾注", first.to_ascii_lowercase());
        assert_eq!(
            apply_quality_block(&lower, &second),
            format!("用户原文 {second}尾注")
        );
    }

    #[test]
    fn unterminated_marker_appends_a_fresh_block_and_keeps_the_text() {
        let broken = format!("用户原文 {QUAL_OPEN}半截");
        let block = format!("{QUAL_OPEN}来源 MP3 320kbps，检测未见异常{QUAL_CLOSE}");
        // The broken marker is reported before any merge, and the merge never
        // rewrites the text that follows it.
        assert_eq!(unterminated_blocks(&broken), vec![QUAL_OPEN.to_string()]);
        let merged = apply_quality_block(&broken, &block);
        assert_eq!(merged, format!("{broken} {block}"));
        assert_eq!(unterminated_blocks(&merged), Vec::<String>::new());
        assert!(blocks_present(&merged).contains(&QUAL_OPEN.to_string()));
    }

    // ---- judgement --------------------------------------------------------

    #[test]
    fn cutoff_is_mapped_with_the_legacy_bands() {
        assert_eq!(cutoff_tier_kbps(20_000), 320);
        assert_eq!(cutoff_tier_kbps(19_500), 320);
        assert_eq!(cutoff_tier_kbps(19_000), 256);
        assert_eq!(cutoff_tier_kbps(18_000), 256);
        assert_eq!(cutoff_tier_kbps(16_000), 160);
        assert_eq!(cutoff_tier_kbps(15_500), 160);
        assert_eq!(cutoff_tier_kbps(15_000), 128);
        assert_eq!(bitrate_tier_kbps(319.99), 320);
        assert_eq!(bitrate_tier_kbps(256.0), 256);
        assert_eq!(bitrate_tier_kbps(192.0), 160);
        assert_eq!(bitrate_tier_kbps(128.0), 128);
    }

    #[test]
    fn declared_320_with_a_full_band_is_reported_as_no_anomaly() {
        let d = mp3_declared(320, "CBR");
        let j = judge(&d, &full_band());
        assert_eq!(j.verdict, "lossy_consistent");
        assert_eq!(j.line.unwrap(), "来源 MP3 320kbps，检测未见异常");
    }

    #[test]
    fn declared_320_with_a_16k_drop_is_suspected_lower_tier_not_a_verdict() {
        let d = mp3_declared(320, "CBR");
        let j = judge(&d, &BandClue::Dropped(16_000));
        assert_eq!(j.verdict, "lossy_lower_tier_suspected");
        assert_eq!(j.code, "suspected_transcode");
        assert_eq!(j.declared_tier_kbps, Some(320));
        assert_eq!(j.observed_tier_kbps, Some(160));
        let text = j.line.unwrap();
        // Wording comes from the shared table (Q20); the measured cutoff stays
        // in the note instead of the user-facing sentence.
        assert_eq!(text, "来源 MP3 320kbps，疑似由较低码率转码得到");
        assert!(
            !text.contains("假") && !text.contains("真"),
            "no authenticity claim"
        );
        assert!(j.notes.join(" ").contains("16kHz"), "measured detail kept");
    }

    #[test]
    fn declared_128_with_a_16k_drop_is_consistent() {
        let d = mp3_declared(128, "CBR");
        assert_eq!(
            line(&d, &BandClue::Dropped(16_000)),
            "来源 MP3 128kbps，检测未见异常"
        );
    }

    #[test]
    fn vbr_uses_the_shared_source_label() {
        let d = Declared {
            container: "mp3".into(),
            lossy: true,
            bitrate_kbps: Some(245.4),
            bitrate_mode: Some("VBR".into()),
        };
        // One wording table: the shared label carries the average, and the VBR
        // mode itself stays in the plan facts instead of the sentence.
        assert_eq!(
            line(&d, &BandClue::Dropped(19_000)),
            "来源 MP3 245kbps，检测未见异常"
        );
    }

    #[test]
    fn no_measurement_never_says_no_anomaly() {
        let d = mp3_declared(320, "CBR");
        let j = judge(&d, &BandClue::NotMeasured("spectrum_not_measured".into()));
        assert_eq!(j.verdict, "lossy_cutoff_unknown");
        assert_eq!(j.code, "undetermined");
        assert_eq!(j.line.unwrap(), "来源 MP3 320kbps，还需要你听一下");
    }

    #[test]
    fn untiered_lossy_container_still_gets_an_honest_line() {
        let d = Declared {
            container: "aac".into(),
            lossy: true,
            bitrate_kbps: None,
            bitrate_mode: None,
        };
        assert_eq!(
            line(&d, &BandClue::Dropped(16_000)),
            "来源 AAC，疑似由较低码率转码得到"
        );
        assert_eq!(
            line(&d, &BandClue::NotMeasured("spectrum_not_measured".into())),
            "来源 AAC，还需要你听一下"
        );
    }

    #[test]
    fn a_dead_high_band_never_becomes_an_anomaly_claim_or_a_transcode_verdict() {
        // The measured library minimum for a lossless WAV is 3.07e-07 and for a
        // clean 320 kbps CBR MP3 1.32e-06: an empty 14–22 kHz band is reported
        // as "cannot tell", never as "no anomaly" and never as "transcoded".
        let d = mp3_declared(320, "CBR");
        for share in [3.07e-7, 1.32e-6, 9.9e-6] {
            let j = judge(&d, &BandClue::FullBand { hf_share: share });
            assert_eq!(j.verdict, "lossy_high_band_weak");
            assert_eq!(j.code, "undetermined");
            let text = j.line.unwrap();
            assert_eq!(text, "来源 MP3 320kbps，还需要你听一下");
            assert!(!text.contains("未见异常") && !text.contains("转码"));
        }
        // A healthy share keeps the plain verdict.
        let healthy = judge(&d, &BandClue::FullBand { hf_share: 4.27e-4 });
        assert_eq!(healthy.verdict, "lossy_consistent");
    }

    #[test]
    fn lossless_containers_get_no_comment() {
        let d = Declared {
            container: "wav".into(),
            lossy: false,
            bitrate_kbps: None,
            bitrate_mode: None,
        };
        let j = judge(&d, &BandClue::Dropped(16_000));
        assert_eq!(j.verdict, "not_lossy_container");
        assert!(j.line.is_none());
    }

    #[test]
    fn container_signatures_are_read_from_the_bytes() {
        assert_eq!(
            container_of(b"ID3\x04\x00\x00\x00\x00\x00\x00"),
            Some(("mp3", true))
        );
        assert_eq!(container_of(&[0xFF, 0xFB, 0x90, 0x00]), Some(("mp3", true)));
        assert_eq!(container_of(b"fLaC\x00\x00\x00\x22"), Some(("flac", false)));
        assert_eq!(container_of(b"RIFF\x00\x00\x00\x00"), Some(("wav", false)));
        assert_eq!(container_of(b"OggS\x00\x02\x00\x00"), Some(("ogg", true)));
        assert_eq!(
            container_of(b"\x00\x00\x00\x20ftypM4A "),
            Some(("m4a", false))
        );
        assert_eq!(container_of(b"XXXX"), None);
    }

    // ---- plan items -------------------------------------------------------

    #[test]
    fn plan_item_shows_before_and_after_and_keeps_the_user_text() {
        let d = mp3_declared(320, "CBR");
        let item = plan_item(
            "D-000",
            Path::new("D:/DJLibrary/_坏DJ导入/Downtempo-97/000 X.mp3"),
            "用户原文",
            true,
            &d,
            &BandClue::Dropped(16_000),
            None,
            None,
        );
        assert_eq!(item["verdict"], "lossy_lower_tier_suspected");
        assert_eq!(item["verdict_code"], "suspected_transcode");
        assert_eq!(item["commnt_before"], "用户原文");
        assert_eq!(
            item["commnt_after"],
            format!("用户原文 {QUAL_OPEN}来源 MP3 320kbps，疑似由较低码率转码得到{QUAL_CLOSE}")
        );
        assert_eq!(item["changed"], true);
        assert_eq!(item["source_write"], false);
    }

    #[test]
    fn plan_item_without_a_known_comment_does_not_invent_a_before_value() {
        let d = mp3_declared(320, "CBR");
        let item = plan_item(
            "D-000",
            Path::new("D:/x.mp3"),
            "",
            false,
            &d,
            &full_band(),
            None,
            None,
        );
        assert_eq!(item["existing_comment_known"], false);
        assert!(item["commnt_before"].is_null());
        assert_eq!(
            item["commnt_after"],
            format!("{QUAL_OPEN}来源 MP3 320kbps，检测未见异常{QUAL_CLOSE}")
        );
    }

    #[test]
    fn plan_item_for_a_lossless_container_changes_nothing() {
        let d = Declared {
            container: "wav".into(),
            lossy: false,
            bitrate_kbps: None,
            bitrate_mode: None,
        };
        let item = plan_item(
            "D-001",
            Path::new("D:/x.wav"),
            "",
            true,
            &d,
            &BandClue::Dropped(15_000),
            None,
            None,
        );
        assert_eq!(item["verdict"], "not_lossy_container");
        assert_eq!(item["changed"], false);
        assert!(item["commnt_after"].is_null());
    }

    #[test]
    fn spectrum_facts_shape_decides_the_clue() {
        assert_eq!(
            band_clue_from(&json!({"state":"measured","strong_bandwidth_drop_hz":15_000})),
            BandClue::Dropped(15_000)
        );
        assert_eq!(
            band_clue_from(&json!({"state":"measured","strong_bandwidth_drop_hz":null})),
            BandClue::FullBand { hf_share: 1.0 }
        );
        assert_eq!(
            band_clue_from(&json!({"state":"silent"})),
            BandClue::NotMeasured("spectrum_state=silent".into())
        );
        assert_eq!(
            band_clue_from(&json!({})),
            BandClue::NotMeasured("spectrum_state_missing".into())
        );
    }

    #[test]
    fn request_contract_refuses_unknown_fields_and_bad_schema() {
        let ok: std::result::Result<Request, _> = serde_json::from_str(
            r#"{"schema":"mixtape.quality-comment-request.v1","tracks":[{"id":"a","path":"D:\\a.mp3"}]}"#,
        );
        assert!(ok.is_ok());
        let unknown: std::result::Result<Request, _> =
            serde_json::from_str(r#"{"schema":"x","tracks":[],"extra":1}"#);
        assert!(unknown.is_err());
        let missing_path: std::result::Result<Request, _> =
            serde_json::from_str(r#"{"schema":"x","tracks":[{"id":"a"}]}"#);
        assert!(missing_path.is_err());
    }

    #[test]
    fn the_documented_arg_shapes_are_accepted_and_only_external_failures_follow() {
        // A wrong shape must be rejected by usage; a right shape must reach the
        // request read. This is the regression for the length/offset contract.
        let base = |extra: Vec<String>| {
            let mut args: Vec<String> = vec![
                "audio".into(),
                "quality-comment".into(),
                "plan".into(),
                "D:/nonexistent/q7-request.json".into(),
                "00".repeat(32),
                "--out".into(),
                "D:/nonexistent/q7-out".into(),
            ];
            args.extend(extra);
            args.push("--json".into());
            args
        };
        let (code, value) = cli(&base(vec![]));
        assert_eq!(code, 3, "request read failure must be exit 3, not usage");
        assert_ne!(value["error"].as_str().unwrap_or_default(), USAGE);
        let (code, value) = cli(&base(vec![
            "--ffmpeg".into(),
            "D:/nonexistent/ffmpeg.exe".into(),
            "11".repeat(32),
        ]));
        assert_eq!(code, 3);
        assert_ne!(value["error"].as_str().unwrap_or_default(), USAGE);
        let mut wrong = base(vec![]);
        wrong.pop();
        wrong.push("--json-typo".into());
        assert_eq!(cli(&wrong).0, 2);
    }

    #[test]
    fn capabilities_publish_the_whole_marker_contract() {
        let c = capabilities();
        assert_eq!(c["block"][0], QUAL_OPEN);
        assert_eq!(QUAL_OPEN, "[HUAIDJ_QUALITY]");
        let foreign = c["foreign_blocks_preserved"].as_array().unwrap();
        // The shared registry: [MIXTAPE], [HUAIDJ_STYLE], [HUAIDJ_VOL], [HUAIDJ_QUALITY].
        assert_eq!(foreign.len(), 4);
        assert_eq!(c["database_write"], false);
        assert_eq!(c["auto_write"], false);
        assert_eq!(c["target"]["column"], "Commnt");
    }
}
