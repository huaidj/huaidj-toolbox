//! Post-detection metadata backfill (Q18/D7): read-only suggestions plus a
//! reviewed new-copy apply. Suggestions reuse already-produced detection
//! evidence (scanner/health reports) and one bounded tag read; the apply path
//! reuses the protected native tag writer (`native::edit_file`) and only ever
//! writes a new owned copy.
//!
//! Hard rules:
//! - a suggestion is produced only for a field that is currently missing;
//! - duration comes from provided detection evidence (or the declared NCM
//!   header) and is **never** obtained by decoding again;
//! - artist/album are never guessed; a filename may only raise a low
//!   confidence *title* suggestion;
//! - tag bytes already present are never silently replaced; a non-UTF-8
//!   (U+FFFD-marked) tag blocks its field instead (B4-03);
//! - the source file and the library are never modified (`source_write:false`,
//!   `rb_write:false`, `mode:"new_output_only"`).
use super::*;
use huaidj_conversion_core::metadata;
use serde::Serialize;
use std::collections::BTreeSet;

const SCHEMA_REQUEST: &str = "mixtape.audio-backfill-request.v1";
const SCHEMA_REPORT: &str = "mixtape.audio-backfill-report.v1";
const SCHEMA_PLAN: &str = "mixtape.audio-backfill-plan.v1";
const SCHEMA_APPLY: &str = "mixtape.audio-backfill-apply-result.v1";
/// Same trusted conversion FFmpeg identity the protected edit path requires.
const TRUSTED_CONVERSION_FFMPEG_SHA: &str =
    "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3";
const REQUEST_DOCUMENT_LIMIT: u64 = 32 * 1024 * 1024;
const RULE_IDS: [&str; 6] = [
    "suggest_only_missing_fields",
    "duration_from_existing_detection_evidence_never_redecoded",
    "no_artist_or_album_guessing",
    "filename_parse_low_confidence_title_only",
    "non_utf8_tags_not_silently_replaced",
    "suggest_is_read_only_no_source_or_library_write",
];

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct PathPin {
    path: PathBuf,
    sha256: String,
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CurrentValues {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    artist: Option<String>,
    #[serde(default)]
    album: Option<String>,
    #[serde(default)]
    genre: Option<String>,
    #[serde(default)]
    year: Option<String>,
    #[serde(default)]
    duration: Option<Value>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidencePin {
    path: PathBuf,
    sha256: String,
    #[serde(default)]
    item_ref: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackfillSource {
    path: PathBuf,
    sha256: String,
    #[serde(default)]
    current: CurrentValues,
    #[serde(default)]
    evidence: Vec<EvidencePin>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SuggestRequest {
    schema: String,
    sources: Vec<BackfillSource>,
    #[serde(default)]
    tools: Option<PathPin>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Accepted {
    field: String,
    proposed: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyPlan {
    schema: String,
    report: PathPin,
    source: PathPin,
    accepted: Vec<Accepted>,
    tools: PathPin,
    owned_workdir: PathBuf,
    output: PathBuf,
    #[serde(default)]
    cancel_marker: Option<PathBuf>,
}

#[derive(Clone)]
struct HeaderValues {
    title: Option<String>,
    artists: Vec<String>,
    album: Option<String>,
    duration_ms: Option<u64>,
    version: Option<String>,
    metadata_status: String,
}

#[derive(Clone)]
struct Detection {
    duration_ms: u64,
    basis: &'static str,
    confidence: &'static str,
    note: Option<String>,
    sample_rate_hz: Option<u64>,
    channels: Option<u64>,
    item_ref: String,
}

#[derive(Clone, Debug, Serialize)]
struct Suggestion {
    field: &'static str,
    current: Option<String>,
    proposed: String,
    basis: &'static str,
    confidence: &'static str,
    evidence_ref: Value,
    note: Option<String>,
}

fn trimmed(v: &Option<String>) -> Option<String> {
    v.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn current_duration_ms(current: &CurrentValues) -> Option<u64> {
    match &current.duration {
        Some(Value::Number(n)) => n.as_u64().filter(|d| *d > 0),
        Some(Value::String(s)) => s.trim().parse::<u64>().ok().filter(|d| *d > 0),
        _ => None,
    }
}

fn value_is_utf8_clean(value: &str) -> bool {
    !value.chars().any(|c| c == '\u{fffd}' || c == '\0')
}

fn valid_sha256(v: &str) -> bool {
    v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Bounded document read bound to one Lease; hash and size are re-checked.
fn bounded_document(lease: &Lease, limit: u64) -> Result<Vec<u8>> {
    if lease.fact["bytes"].as_u64().unwrap_or(u64::MAX) > limit {
        return Err("backfill_document_limit".into());
    }
    let mut f = lease.file.try_clone().map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    f.take(limit + 1)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() as u64 > limit || json!(hash(&raw)) != lease.fact["sha256"] {
        return Err("backfill_document_hash_or_limit".into());
    }
    Ok(raw)
}

fn pinned_document(path: &Path, sha: &str, limit: u64) -> Result<Value> {
    if !valid_sha256(sha) {
        return Err("backfill_document_sha_syntax".into());
    }
    let lease = Lease::open(path)?;
    if lease.fact["sha256"] != sha.to_lowercase() {
        return Err(format!("backfill_document_sha_mismatch: {}", path.display()));
    }
    let raw = bounded_document(&lease, limit)?;
    let value: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    lease.check()?;
    Ok(value)
}

fn path_key(p: &str) -> String {
    p.replace('\\', "/").to_lowercase()
}

fn read_ncm_header(lease: &Lease) -> Result<Option<HeaderValues>> {
    let mut file = lease.file.try_clone().map_err(|e| e.to_string())?;
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut magic = [0; 8];
    if file.read_exact(&mut magic).is_err() || &magic != b"CTENFDAM" {
        return Ok(None);
    }
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let facts = huaidj_identity_cover::inspect_ncm(&mut file, len)
        .map_err(|e| format!("backfill_ncm_header: {e}"))?;
    Ok(Some(HeaderValues {
        title: facts.metadata.title,
        artists: facts.metadata.artists,
        album: facts.metadata.album,
        duration_ms: facts.metadata.duration_ms,
        version: facts.metadata.version,
        metadata_status: facts.metadata_status,
    }))
}

/// Duration evidence extraction from one already-produced detection item.
/// Returns `(duration_ms, basis, confidence, note, rate, channels)`.
fn duration_from_scan_item(it: &Value) -> Option<(u64, &'static str, &'static str, Option<String>, Option<u64>, Option<u64>)> {
    if it["status"].as_str() != Some("success") {
        return None;
    }
    let pcm = &it["pcm_facts"];
    let rate = pcm["sample_rate_hz"].as_u64();
    let channels = pcm["channels"].as_u64();
    let frames = pcm["sample_frames"].as_u64();
    let pcm_done = it["pcm_integrity"].as_str() == Some("completed");
    if pcm_done {
        if let (Some(f), Some(r)) = (frames, rate) {
            if f > 0 && (1..=768_000).contains(&r) {
                let ms = f.checked_mul(1000).and_then(|v| v.checked_add(r / 2))? / r;
                if ms > 0 && ms <= 86_400_000 {
                    return Some((
                        ms,
                        "detection_measurement:full_pcm_sample_count",
                        "high",
                        Some("扫描器完整 PCM 实测（已完成的检测证据，本次未重新解码）".into()),
                        rate,
                        channels,
                    ));
                }
            }
        }
    }
    if let Some(secs) = it["decoded_seconds"].as_f64().filter(|s| *s > 0.0 && *s <= 86_400.0) {
        return Some((
            (secs * 1000.0).round() as u64,
            "detection_measurement:full_decode_elapsed",
            "high",
            Some("扫描器完整解码实测（已完成的检测证据，本次未重新解码）".into()),
            rate,
            channels,
        ));
    }
    if let Some(secs) = it["facts"]["declared_seconds"]
        .as_f64()
        .filter(|s| *s > 0.0 && *s <= 86_400.0)
    {
        let container = it["facts"]["container"].as_str().unwrap_or("");
        let lossy_estimate = matches!(container, "mp3" | "aac" | "m4a");
        return Some((
            (secs * 1000.0).round() as u64,
            "detection_declared:container_timeline",
            if lossy_estimate { "low" } else { "medium" },
            Some(if lossy_estimate {
                format!("容器声明时长可能来自位率估算（B4-05 基准问题，{container}），不是实测")
            } else {
                format!("容器声明时长（{container} 时间轴），本次未重新解码")
            }),
            rate,
            channels,
        ));
    }
    None
}

/// Locate the detection item bound to this source inside one evidence document.
fn detection_from_document(doc: &Value, want_ref: Option<&str>, path: &Path, sha: &str) -> Option<(Detection, &'static str)> {
    let schema = doc["schema"].as_str().unwrap_or("");
    let (items, kind) = match schema {
        "urn:mixtape:audio-check:report:1" => (doc["items"].as_array()?, "audio_check_report"),
        "mixtape.health-scan-result.v1" => (doc["items"].as_array()?, "health_scan_result"),
        _ => return None,
    };
    let want_key = path_key(&path.to_string_lossy());
    let want_sha = sha.to_lowercase();
    for item in items {
        // Health-scan items carry the raw scanner item under `scan`.
        let scan = if kind == "health_scan_result" { &item["scan"] } else { item };
        let item_path = scan["path"]
            .as_str()
            .or_else(|| item["fact"]["path"].as_str())
            .map(path_key);
        let item_sha = scan["observed_sha256"]
            .as_str()
            .or_else(|| item["fact"]["sha256"].as_str())
            .map(|s| s.to_lowercase());
        let ref_matches = want_ref.map_or(true, |r| {
            scan["input_id"].as_str() == Some(r) || item_path.as_deref() == Some(&path_key(r))
        });
        let path_matches = item_path.as_deref() == Some(want_key.as_str());
        let sha_matches = item_sha.as_deref() == Some(want_sha.as_str());
        let bound = if want_ref.is_some() {
            ref_matches && (path_matches || sha_matches)
        } else {
            path_matches || sha_matches
        };
        if !bound {
            continue;
        }
        if let Some((ms, basis, confidence, note, rate, channels)) = duration_from_scan_item(scan) {
            return Some((
                Detection {
                    duration_ms: ms,
                    basis,
                    confidence,
                    note,
                    sample_rate_hz: rate,
                    channels,
                    item_ref: scan["input_id"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| path.display().to_string()),
                },
                kind,
            ));
        }
    }
    None
}

/// The exact metadata-only argv family used by `metadata::read`; it selects no
/// output format that decodes audio and never re-encodes.
const TAG_READ_ARGV_FAMILY: &str = "ffmpeg -hide_banner -nostdin -loglevel error -i SRC -f ffmetadata -";

/// Strip a leading track-number prefix only; never split artist/title (that
/// would be guessing an artist), never derive a duration.
fn filename_title(path: &Path) -> Option<String> {
    let stem = match path.file_stem().and_then(|s| s.to_str()) {
        Some(s) if !s.is_empty() => s,
        _ => return None,
    };
    if !value_is_utf8_clean(stem) {
        return None;
    }
    let stripped = {
        let bytes = stem.as_bytes();
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if (1..=3).contains(&digits)
            && bytes
                .get(digits)
                .is_some_and(|b| matches!(b, b' ' | b'.' | b'_' | b'-'))
        {
            stem[digits..].trim_start_matches([' ', '.', '_', '-']).to_owned()
        } else {
            stem.to_owned()
        }
    };
    let text = stripped.trim();
    if text.is_empty()
        || !value_is_utf8_clean(text)
        || !text.chars().any(|c| c.is_alphanumeric())
    {
        return None;
    }
    Some(text.to_owned())
}

fn year_from_date(value: &str) -> Option<String> {
    let text = value.trim();
    let digits: String = text.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 4 {
        let year = digits[..4].parse::<u32>().ok()?;
        if (1900..=2100).contains(&year) {
            return Some(year.to_string());
        }
    }
    None
}

struct FieldInputs<'a> {
    current: &'a CurrentValues,
    /// `None` = tags unknown (read not run or failed); an empty map means the
    /// file was read and carries no tags.
    tags: Option<&'a BTreeMap<String, String>>,
    /// Fields whose existing tag value is non-UTF-8 marked (U+FFFD); blocked.
    non_utf8: &'a BTreeSet<String>,
    /// True when the tag read completed: only then is "missing" known, so only
    /// then may a filename raise a (low confidence) title suggestion.
    tags_known: bool,
    header: Option<&'a HeaderValues>,
    detection: Option<&'a Detection>,
    detection_ref: Option<Value>,
    filename: Option<String>,
    source_ref: Value,
    tag_ref: Value,
    header_ref: Value,
}

fn tag_value<'a>(inputs: &FieldInputs<'a>, key: &str) -> Option<&'a str> {
    inputs.tags.and_then(|tags| tags.get(key)).map(String::as_str)
}

/// Pure suggestion planner: no file or process access at all.
fn plan_fields<'a>(inputs: &FieldInputs<'a>) -> (Vec<Suggestion>, Vec<Value>, Vec<Value>) {
    let mut suggestions = Vec::new();
    let mut kept = Vec::new();
    let mut gaps = Vec::new();
    let mut propose = |field: &'static str,
                       proposed: String,
                       basis: &'static str,
                       confidence: &'static str,
                       evidence_ref: Value,
                       note: Option<String>| {
        suggestions.push(Suggestion {
            field,
            current: None,
            proposed,
            basis,
            confidence,
            evidence_ref,
            note,
        });
    };
    for field in ["title", "artist", "album", "genre", "year"] {
        let current = match field {
            "title" => trimmed(&inputs.current.title),
            "artist" => trimmed(&inputs.current.artist),
            "album" => trimmed(&inputs.current.album),
            "genre" => trimmed(&inputs.current.genre),
            _ => trimmed(&inputs.current.year),
        };
        if let Some(value) = current {
            kept.push(json!({"field":field,"value":value,"source":"current"}));
            continue;
        }
        if inputs.non_utf8.contains(field) {
            gaps.push(json!({"field":field,"reason":"existing_tag_non_utf8_not_replaced",
                "note":"文件已有该字段标签但不是有效 UTF-8（B4-03）；不静默替换、不猜测",
                "evidence_ref":inputs.tag_ref}));
            continue;
        }
        let tag_key = match field {
            "title" | "artist" | "album" | "genre" => Some(field),
            _ => Some("date"),
        };
        match field {
            "genre" => {
                if let Some(v) = tag_value(inputs, "genre") {
                    propose(field, v.to_owned(), "existing_tag", "high", inputs.tag_ref.clone(), None);
                } else {
                    gaps.push(json!({"field":field,"reason":"no_basis","note":"没有任何已读标签或来源声明可回填；不猜测"}));
                }
            }
            "year" => {
                if let Some(v) = tag_key.and_then(|k| tag_value(inputs, k)).and_then(year_from_date) {
                    propose(field, v, "existing_tag:derived_from_date", "medium", inputs.tag_ref.clone(),
                        Some("由已有 date 标签推导".into()));
                } else {
                    gaps.push(json!({"field":field,"reason":"no_basis","note":"没有 date 标签或来源声明；不从文件名猜测年份"}));
                }
            }
            "artist" => {
                if let Some(v) = tag_value(inputs, "artist") {
                    propose(field, v.to_owned(), "existing_tag", "high", inputs.tag_ref.clone(), None);
                } else if let Some(h) = inputs.header.filter(|h| !h.artists.is_empty()) {
                    propose(field, h.artists.join(" / "), "source_encrypted_header", "medium",
                        inputs.header_ref.clone(), Some("来源声明（NCM 头部），未与音频核对；来源声明不等于录音认证".into()));
                } else {
                    gaps.push(json!({"field":field,"reason":"no_basis","note":"不猜测艺术家；文件名解析不允许产生艺人"}));
                }
            }
            "title" => {
                if let Some(v) = tag_value(inputs, "title") {
                    propose(field, v.to_owned(), "existing_tag", "high", inputs.tag_ref.clone(), None);
                } else if let Some(h) = inputs.header.as_ref().and_then(|h| h.title.clone()) {
                    propose(field, h, "source_encrypted_header", "medium", inputs.header_ref.clone(),
                        Some("来源声明（NCM 头部），未与音频核对".into()));
                } else if inputs.tags_known {
                    if let Some(name) = inputs.filename.clone() {
                        propose(field, name, "filename_parse", "low", inputs.source_ref.clone(),
                            Some("仅文件名解析（建议级、低置信度）；只用于已确认缺失的字段，绝不回写已有标签".into()));
                    } else {
                        gaps.push(json!({"field":field,"reason":"no_basis","note":"标签无 title 且文件名不可解析"}));
                    }
                } else {
                    gaps.push(json!({"field":field,"reason":"tag_state_unknown",
                        "note":"标签读取未运行或失败：字段是否缺失未知，不从文件名回填（unknown 不等于 missing）"}));
                }
            }
            "album" => {
                if let Some(v) = tag_value(inputs, "album") {
                    propose(field, v.to_owned(), "existing_tag", "high", inputs.tag_ref.clone(), None);
                } else if let Some(h) = inputs.header.as_ref().and_then(|h| h.album.clone()) {
                    propose(field, h, "source_encrypted_header", "medium", inputs.header_ref.clone(),
                        Some("来源声明（NCM 头部）；不猜测专辑".into()));
                } else {
                    gaps.push(json!({"field":field,"reason":"no_basis","note":"不猜测专辑；文件名解析不允许产生专辑"}));
                }
            }
            _ => unreachable!(),
        }
    }
    // Duration: existing detection evidence first, then the declared NCM
    // header. A filename is never a duration basis.
    let current_duration = current_duration_ms(inputs.current);
    if let Some(duration) = current_duration {
        kept.push(json!({"field":"duration","value":duration,"source":"current","unit":"ms"}));
    } else if let Some(d) = inputs.detection {
        propose(
            "duration",
            d.duration_ms.to_string(),
            d.basis,
            d.confidence,
            inputs.detection_ref.clone().unwrap_or(Value::Null),
            d.note.clone(),
        );
    } else if let Some(h) = inputs.header.as_ref().and_then(|h| h.duration_ms) {
        propose("duration", h.to_string(), "source_encrypted_header:declared_duration", "medium",
            inputs.header_ref.clone(),
            Some("来源声明时长（NCM 头部声明，B4-05 基准：declared；未与解码实测比较）".into()));
    } else {
        gaps.push(json!({"field":"duration","reason":"no_detection_evidence",
            "note":"没有可引用的检测证据；按硬规则不为取时长重新解码，也不从文件名猜测（B4-05）"}));
    }
    (suggestions, kept, gaps)
}

/// Fields the B4-03 encoding evidence reports as undecodable. They are absent
/// from the returned tags, so they must never read as "missing" either.
fn undecodable_fields(encoding: &Value) -> BTreeSet<String> {
    encoding["undecodable_fields"]
        .as_array()
        .map(|xs| {
            xs.iter()
                .filter_map(|v| v.as_str())
                .filter(|k| matches!(*k, "title" | "artist" | "album" | "genre" | "date" | "year"))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn tag_status(tags: &Option<BTreeMap<String, String>>) -> (BTreeSet<String>, Vec<String>) {
    let mut non_utf8 = BTreeSet::new();
    let mut kept = Vec::new();
    if let Some(tags) = tags {
        for (key, value) in tags {
            if !value_is_utf8_clean(value) {
                non_utf8.insert(key.clone());
            } else if !key.starts_with("__") {
                kept.push(key.clone());
            }
        }
    }
    (non_utf8, kept)
}

fn source_report(
    source: &BackfillSource,
    fact: Value,
    tags_read: Option<Result<(BTreeMap<String, String>, Value)>>,
    ffmpeg: Option<&Path>,
    header: Option<HeaderValues>,
    header_ref: Option<Value>,
) -> Value {
    let mut encoding_evidence: Option<Value> = None;
    let (tags, tag_read) = match tags_read {
        None => (
            None,
            json!({"status":"not_run","reason":"request_has_no_tools_tag_reader","decodes_audio":false,
                "note":"未提供工具：标签状态保持 unknown（不产生标签建议）"}),
        ),
        Some(Ok((tags, encoding))) if encoding["read_status"].as_str() == Some("completed") => {
            let (mut non_utf8, fields) = tag_status(&Some(tags.clone()));
            non_utf8.extend(undecodable_fields(&encoding));
            encoding_evidence = Some(encoding.clone());
            let status = if non_utf8.is_empty() { "ok" } else { "invalid_utf8_marked" };
            (
                Some(tags),
                json!({"status":status,
                    "fields":fields,
                    "non_utf8_fields":non_utf8.iter().collect::<Vec<_>>(),
                    "tag_encoding":encoding,
                    "argv_family":TAG_READ_ARGV_FAMILY,
                    "decodes_audio":false,
                    "note":"非 UTF-8 标签不会被静默替换（B4-03）：读取器按代码页显式识别，无法识别的字段被移除并在此报告，对应字段只报阻塞不改写"}),
            )
        }
        Some(Ok((_tags, encoding))) => (
            None,
            json!({"status":"failed","reason":encoding["read_status"],
                "tag_encoding":encoding,"decodes_audio":false,
                "note":"读取未完成保持 unknown：不产生标签建议"}),
        ),
        Some(Err(reason)) => (
            None,
            json!({"status":"failed","reason":reason,"decodes_audio":false,
                "note":"读取失败保持 unknown：不产生标签建议"}),
        ),
    };
    // The block set is the union of both nets: bytes that arrived marked with
    // U+FFFD, and fields the reader itself removed as undecodable (B4-03).
    let (mut non_utf8, _fields) = tag_status(&tags);
    if let Some(encoding) = &encoding_evidence {
        non_utf8.extend(undecodable_fields(encoding));
    }
    let mut detections = Vec::new();
    let mut detection_evidence = Vec::new();
    for pin in &source.evidence {
        let doc = match pinned_document(&pin.path, &pin.sha256, REQUEST_DOCUMENT_LIMIT) {
            Ok(doc) => doc,
            Err(reason) => {
                detection_evidence.push(json!({"path":pin.path,"sha256":pin.sha256,"status":"rejected","reason":reason}));
                continue;
            }
        };
        match detection_from_document(&doc, pin.item_ref.as_deref(), &source.path, &source.sha256) {
            Some((detection, kind)) => {
                let item_ref = detection.item_ref.clone();
                detection_evidence.push(json!({"path":pin.path,"sha256":pin.sha256,"kind":kind,
                    "status":"used","item_ref":item_ref.clone()}));
                detections.push((detection, json!({"kind":kind,"path":pin.path,"sha256":pin.sha256,
                    "item_ref":item_ref})));
            }
            None => {
                detection_evidence.push(json!({"path":pin.path,"sha256":pin.sha256,
                    "status":"no_bound_completed_duration_evidence"}));
            }
        }
    }
    let preferred = detections
        .iter()
        .min_by_key(|(d, _)| match d.basis {
            "detection_measurement:full_pcm_sample_count" => 0,
            "detection_measurement:full_decode_elapsed" => 1,
            _ => 2,
        });
    let inputs = FieldInputs {
        current: &source.current,
        tags: tags.as_ref(),
        non_utf8: &non_utf8,
        tags_known: tags.is_some(),
        header: header.as_ref(),
        detection: preferred.map(|(d, _)| d),
        detection_ref: preferred.map(|(_, r)| r.clone()),
        filename: filename_title(&source.path),
        source_ref: json!({"kind":"source_file","path":fact["path"],"sha256":fact["sha256"]}),
        tag_ref: ffmpeg
            .map(|f| json!({"kind":"tag_read","tool":f,"argv_family":TAG_READ_ARGV_FAMILY}))
            .unwrap_or(Value::Null),
        header_ref: header_ref.clone().unwrap_or(Value::Null),
    };
    let (suggestions, kept, gaps) = plan_fields(&inputs);
    let detection = preferred.map(|(d, r)| {
        json!({"duration_ms":d.duration_ms,"basis":d.basis,"confidence":d.confidence,
            "sample_rate_hz":d.sample_rate_hz,"channels":d.channels,"evidence_ref":r,
            "note":d.note,"redecoded_here":false})
    });
    json!({
        "source": fact,
        "tag_read": tag_read,
        "header_metadata": header_ref.map(|r| json!({"evidence_ref":r,
            "metadata_status":header.as_ref().map(|h| h.metadata_status.clone()),
            "title":header.as_ref().and_then(|h| h.title.clone()),
            "artists":header.as_ref().map(|h| h.artists.clone()),
            "album":header.as_ref().and_then(|h| h.album.clone()),
            "version":header.as_ref().and_then(|h| h.version.clone()),
            "declared_duration_ms":header.as_ref().and_then(|h| h.duration_ms),
            "note":"仅读取加密包头；音频载荷未读、未解密"})),
        "detection": detection,
        "detection_evidence": detection_evidence,
        "suggestions": suggestions,
        "kept": kept,
        "gaps": gaps,
        "rules_applied": RULE_IDS,
    })
}

fn suggest_cli(args: &[String]) -> (i32, Value) {
    let invalid = |detail: &str| {
        (
            2,
            json!({"schema":SCHEMA_REPORT,"status":"invalid_request","error":detail,
                "source_write":false,"rb_write":false,"library_write":false}),
        )
    };
    if args.len() != 5 || args[4] != "--json" {
        return invalid("usage: audio backfill-suggest REQUEST SHA --json");
    }
    if args[2].is_empty() || !valid_sha256(&args[3]) {
        return invalid("backfill_request_reference_required");
    }
    let run = (|| -> Result<(i32, Value)> {
        let (request_pin, raw) = {
            let pin = Lease::open(Path::new(&args[2]))?;
            let raw = bounded_document(&pin, REQUEST_DOCUMENT_LIMIT)?;
            if json!(hash(&raw)) != args[3].to_lowercase() {
                return Err("backfill_request_sha_mismatch".into());
            }
            (pin, raw)
        };
        let request: SuggestRequest = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        if request.schema != SCHEMA_REQUEST || request.sources.is_empty() || request.sources.len() > 256 {
            return Err("invalid_backfill_request".into());
        }
        for source in &request.sources {
            if !valid_sha256(&source.sha256) {
                return Err("backfill_source_sha_syntax".into());
            }
        }
        let (ffmpeg_path, ffmpeg_lease) = match &request.tools {
            None => (None, None),
            Some(pin) => {
                let lease = Lease::open(&pin.path)?;
                if lease.fact["sha256"] != pin.sha256.to_lowercase() {
                    return Err("backfill_tools_sha_mismatch".into());
                }
                let tools: native_prepare::NativeTools =
                    serde_json::from_slice(&bounded_document(&lease, REQUEST_DOCUMENT_LIMIT)?)
                        .map_err(|e| e.to_string())?;
                if tools.schema != "mixtape.audio-prepare-tools.v2"
                    || tools.conversion_ffmpeg.sha256 != TRUSTED_CONVERSION_FFMPEG_SHA
                {
                    return Err("untrusted_backfill_tag_reader".into());
                }
                (Some(tools.conversion_ffmpeg.path), Some(lease))
            }
        };
        let mut sources = Vec::new();
        for source in &request.sources {
            huaidj_conversion_outcome::validate_local_path(&source.path)?;
            let lease = Lease::open(&source.path)?;
            if lease.fact["sha256"] != source.sha256.to_lowercase() {
                return Err(format!("backfill_source_sha_mismatch: {}", source.path.display()));
            }
            let header = read_ncm_header(&lease)?;
            let header_ref = header.as_ref().map(|_| {
                json!({"kind":"source_encrypted_header:ncm","path":lease.fact["path"],"sha256":lease.fact["sha256"],
                    "note":"头部读取；音频载荷未读取"})
            });
            let tags_read = match &ffmpeg_path {
                None => None,
                Some(ffmpeg) => Some(
                    metadata::read_with_encoding(ffmpeg, &source.path, false)
                        .map(|(tags, encoding)| {
                            (tags, serde_json::to_value(encoding).unwrap_or(Value::Null))
                        })
                        .map_err(|e| e.to_string()),
                ),
            };
            sources.push(source_report(
                source,
                lease.fact.clone(),
                tags_read,
                ffmpeg_path.as_deref(),
                header,
                header_ref,
            ));
            lease.check()?;
        }
        if let Some(lease) = &ffmpeg_lease {
            lease.check()?;
        }
        request_pin.check()?;
        let suggestions: usize = sources
            .iter()
            .map(|s| s["suggestions"].as_array().map_or(0, Vec::len))
            .sum();
        Ok((
            0,
            json!({
                "schema":SCHEMA_REPORT,
                "version":VERSION,
                "status":"completed",
                "request_sha256":hash(&raw),
                "suggestion_count":suggestions,
                "sources":sources,
                "decode_policy":{
                    "media_decodes_run":0,
                    "duration_source":"existing_detection_evidence_or_declared_header_only",
                    "tag_read_is_metadata_only":true,
                    "tag_read_argv_family":TAG_READ_ARGV_FAMILY,
                    "rule_zh":"时长只复用已产出的检测证据；无证据留空，绝不为取时长重新解码；标签仅缺失才建议",
                },
                "rules":RULE_IDS,
                "source_write":false,"rb_write":false,"library_write":false,
            }),
        ))
    })();
    match run {
        Ok(result) => result,
        Err(error) => (
            3,
            json!({"schema":SCHEMA_REPORT,"status":"failed","error":error,
                "source_write":false,"rb_write":false,"library_write":false}),
        ),
    }
}

/// Map reviewed fields to the shared edit-tag keys. Pure; no file access.
fn accepted_tags(source: &Value, accepted: &[Accepted]) -> Result<(BTreeMap<String, String>, Vec<Value>)> {
    if accepted.is_empty() || accepted.len() > 16 {
        return Err("backfill_nothing_accepted".into());
    }
    let suggestions = source["suggestions"].as_array().ok_or("backfill_report_source")?;
    let mut tags = BTreeMap::new();
    let mut reviewed = Vec::new();
    for item in accepted {
        let field = item.field.as_str();
        if field == "duration" {
            return Err("backfill_duration_is_display_only_not_writable".into());
        }
        if !matches!(field, "title" | "artist" | "album" | "genre" | "year") {
            return Err(format!("backfill_unknown_field: {field}"));
        }
        let matched = suggestions.iter().any(|s| {
            s["field"].as_str() == Some(field) && s["proposed"].as_str() == Some(item.proposed.as_str())
        });
        if !matched {
            return Err(format!("backfill_accept_not_in_reviewed_report: {field}"));
        }
        let key = if field == "year" { "date" } else { field };
        tags.insert(key.to_owned(), item.proposed.clone());
        reviewed.push(json!({"field":field,"proposed":item.proposed}));
    }
    Ok((tags, reviewed))
}

fn parse_plan(raw: &[u8]) -> Result<ApplyPlan> {
    let plan: ApplyPlan = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    if plan.schema != SCHEMA_PLAN
        || !valid_sha256(&plan.report.sha256)
        || !valid_sha256(&plan.source.sha256)
        || !valid_sha256(&plan.tools.sha256)
    {
        return Err("invalid_backfill_plan".into());
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    if plan.owned_workdir != cwd {
        return Err("backfill_workdir_binding".into());
    }
    validate_owned_output(&cwd, &plan.output)?;
    huaidj_conversion_outcome::validate_local_path(&plan.source.path)?;
    huaidj_conversion_outcome::validate_local_path(&plan.report.path)?;
    if plan.source.path.starts_with(&plan.output) {
        return Err("backfill_source_scope".into());
    }
    if let Some(m) = &plan.cancel_marker {
        if !m.starts_with(&cwd) || m.starts_with(&plan.output) {
            return Err("backfill_cancel_scope".into());
        }
        cancelled(Some(m))?;
    }
    if plan.accepted.iter().any(|a| a.proposed.is_empty() || a.proposed.len() > 4096 || a.proposed.contains('\0')) {
        return Err("backfill_accepted_value_scope".into());
    }
    Ok(plan)
}

fn apply_cli(args: &[String]) -> (i32, Value) {
    let invalid = |detail: &str| {
        (
            2,
            json!({"schema":SCHEMA_APPLY,"status":"invalid_request","error":detail,
                "source_write":false,"rb_write":false,"library_write":false}),
        )
    };
    if args.len() != 5 || args[4] != "--json" {
        return invalid("usage: audio backfill-apply PLAN SHA --json");
    }
    if !valid_sha256(&args[3]) {
        return invalid("backfill_plan_reference_required");
    }
    let mut created = None;
    let run = (|| -> Result<(i32, Value)> {
        let (plan_pin, raw) = {
            let pin = Lease::open(Path::new(&args[2]))?;
            let raw = bounded_document(&pin, REQUEST_DOCUMENT_LIMIT)?;
            if json!(hash(&raw)) != args[3].to_lowercase() {
                return Err("backfill_plan_sha_mismatch".into());
            }
            (pin, raw)
        };
        let plan = parse_plan(&raw)?;
        if plan.output.exists() {
            return Ok((
                4,
                json!({"schema":SCHEMA_APPLY,"status":"conflict","error":"output_exists",
                    "source_write":false,"rb_write":false,"library_write":false}),
            ));
        }
        // The reviewed report is the only source of accepted values.
        let report = pinned_document(&plan.report.path, &plan.report.sha256, REQUEST_DOCUMENT_LIMIT)?;
        if report["schema"] != SCHEMA_REPORT {
            return Err("backfill_report_contract".into());
        }
        let source = report["sources"]
            .as_array()
            .ok_or("backfill_report_sources")?
            .iter()
            .find(|s| {
                s["source"]["path"]
                    .as_str()
                    .is_some_and(|p| path_key(p) == path_key(&plan.source.path.to_string_lossy()))
                    && s["source"]["sha256"]
                        .as_str()
                        .is_some_and(|h| h.eq_ignore_ascii_case(&plan.source.sha256))
            })
            .ok_or("backfill_report_source_binding")?;
        let (tags, reviewed) = accepted_tags(source, &plan.accepted)?;
        let tools: native_prepare::NativeTools =
            serde_json::from_slice(&bounded_document(&Lease::open(&plan.tools.path)?, REQUEST_DOCUMENT_LIMIT)?)
                .map_err(|e| e.to_string())?;
        if tools.schema != "mixtape.audio-prepare-tools.v2"
            || tools.conversion_ffmpeg.sha256 != TRUSTED_CONVERSION_FFMPEG_SHA
        {
            return Err("untrusted_backfill_edit_tools".into());
        }
        let ffmpeg = tool(&tools.conversion_ffmpeg)?;
        let source_lease = Lease::open(&plan.source.path)?;
        if source_lease.fact["sha256"] != plan.source.sha256.to_lowercase() {
            return Err("backfill_source_cas_mismatch".into());
        }
        let _parent = pin_dirs(plan.output.parent().ok_or("backfill_parent")?)?;
        fs::create_dir(&plan.output).map_err(|e| e.to_string())?;
        created = Some(plan.output.clone());
        if cancelled(plan.cancel_marker.as_deref())? {
            let v = json!({"schema":SCHEMA_APPLY,"status":"cancelled","exit_code":5,
                "source_write":false,"rb_write":false,"library_write":false});
            save(&plan.output.join("backfill-result.json"), &v)?;
            return Ok((5, v));
        }
        let edited = match huaidj_conversion_core::native::edit_file(
            &plan.source.path,
            &plan.output.join("metadata-edit"),
            &tools.conversion_ffmpeg.path,
            &tags,
            None,
            plan.cancel_marker.clone(),
        ) {
            Ok(v) => v,
            Err(e) if cancelled(plan.cancel_marker.as_deref())? => {
                source_lease.check()?;
                let v = json!({"schema":SCHEMA_APPLY,"status":"cancelled","exit_code":5,
                    "detail":e.to_string(),"source_before":source_lease.fact,"source_after":source_lease.fact,
                    "owned_root":plan.output,"source_write":false,"rb_write":false,"library_write":false});
                save(&plan.output.join("backfill-result.json"), &v)?;
                return Ok((5, v));
            }
            Err(e) => return Err(e.to_string()),
        };
        source_lease.check()?;
        ffmpeg.check()?;
        plan_pin.check()?;
        let v = json!({
            "schema":SCHEMA_APPLY,
            "version":VERSION,
            "status":"completed",
            "exit_code":0,
            "mode":"new_output_only",
            "plan_sha256":hash(&raw),
            "report_sha256":plan.report.sha256.to_lowercase(),
            "source_before":source_lease.fact,
            "source_after":source_lease.fact,
            "accepted":reviewed,
            "edit":edited,
            "source_write":false,"rb_write":false,"library_write":false,
        });
        save(&plan.output.join("backfill-result.json"), &v)?;
        Ok((0, v))
    })();
    match run {
        Ok(result) => result,
        Err(error) => {
            let code = if created.is_some() { 3 } else { 2 };
            let v = json!({"schema":SCHEMA_APPLY,"status":if code==2{"invalid_request"}else{"failed"},
                "error":error,"exit_code":code,"owned_root":created,
                "source_write":false,"rb_write":false,"library_write":false});
            if let Some(p) = created {
                let _ = save(&p.join("backfill-error.json"), &v);
            }
            (code, v)
        }
    }
}

pub(super) fn cli(args: &[String]) -> (i32, Value) {
    match args.get(1).map(String::as_str) {
        Some("backfill-suggest") => suggest_cli(args),
        Some("backfill-apply") => apply_cli(args),
        _ => (2, json!({"status":"invalid_request","error":"unknown_backfill_command"})),
    }
}

#[cfg(test)]
mod tests;
