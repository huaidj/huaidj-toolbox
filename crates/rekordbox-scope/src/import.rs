//! Rekordbox library **insert** path: new `djmdContent` rows plus one new
//! `djmdPlaylist` with its `djmdSongPlaylist` placements, isolated first.
//!
//! This is the first writer in this crate that adds rows instead of updating a
//! single `ImagePath`. It follows the same discipline as `pilot`/`rehearsal`:
//! every step writes JSON evidence, every input is bound by SHA-256, values come
//! from measurements or from rows rekordbox itself wrote, an owned clone is the
//! first target, and the real-library entry point is switched off by a source
//! constant.
//!
//! Row rules (every one of them is recorded in the plan document under `rules`,
//! with the observation that produced it under `observed`):
//! * `djmdContent.ID`/`djmdPlaylist.ID` are non-monotonic decimal text (observed
//!   6..9 and 7..10 digits); new values come from a SHA-256 stream and are
//!   collision-checked against the live table.
//! * `UUID` is lowercase RFC-4122 shaped. The artwork directory is
//!   `UUID[0..3]/UUID[3..]`, matching all 1075 existing `/PIONEER/Artwork/` rows
//!   and the on-disk layout.
//! * `rb_local_usn` is one global change counter across tables: new rows start
//!   at `MAX(rb_local_usn)+1` observed over the whole database.
//! * `Analysed=0` and `BPM=NULL` so rekordbox analyses the new track itself.
//!   `Rating`, `ColorID`, `Commnt`, `KeyID` stay NULL and are never guessed.
//! * `Length` is floor(seconds), `BitRate` is kbps from the measured stream,
//!   `FileType` is 11 for WAV and 1 for MP3. MP3 has no bits-per-sample, so the
//!   library's own constant `BitDepth=16` (3763/3763 MP3 rows) is used.
//! * `contentFile` is **not** written: all 18889 rows describe associated files
//!   (ANLZ analysis data, artwork) whose `Path`/`rb_local_path` must exist on
//!   disk, every one of the 5289 content rows already has >=3 of them, and a
//!   freshly imported, not yet analysed track has none. Inventing rows that
//!   point at files that do not exist would be worse than omitting them, so the
//!   decision is recorded as a warning for the 1-3 track reference experiment.
use crate::closed;
use crate::rehearsal;
use crate::{open, save, save_owned, sha, values};
use anyhow::{anyhow, bail, ensure, Context, Result};
use huaidj_audio_prepare::{declared_owned_dirs, validate_owned_output, ReadOnlyFile};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Release policy. Changing this constant changes the product's write surface
/// and needs its own review: it is deliberately **not** a request field, an
/// environment variable or a CLI flag.
pub(crate) const IMPORT_PUBLICATION_ENABLED: bool = false;
/// Rows per plan. The library holds 5289 content rows; a bounded batch keeps the
/// plan and its readback reviewable.
const IMPORT_BATCH_LIMIT: usize = 1000;
/// Artwork edge lengths measured from the library's own files:
/// artwork.jpg 800x800, artwork_m.jpg 240x240, artwork_s.jpg 80x80.
const ARTWORK_SIZES: [(&str, u32); 3] = [
    ("artwork.jpg", 800),
    ("artwork_m.jpg", 240),
    ("artwork_s.jpg", 80),
];
/// Observed `djmdContent.ContentLink` constant (5289/5289 rows).
const CONTENT_LINK: i64 = 787982;
/// New rows are written as "not analysed yet" so rekordbox performs the
/// analysis itself (the library's analysed rows all hold 105).
const ANALYSED_NOT_YET: i64 = 0;
/// Observed `HotCueAutoLoad` constant (1353/1353 WAV rows).
const HOT_CUE_AUTO_LOAD: &str = "on";
/// Default parent of a new root-level playlist: the literal used by all 10
/// top-level `djmdPlaylist` rows (0 rows use NULL).
const DEFAULT_PARENT: &str = "root";
/// Same-recording tolerance for the library dedup match (title + artist +
/// duration), as specified for the 144-track import.
const DEDUP_DURATION_TOLERANCE_S: i64 = 3;
/// Default policy for a source track whose recording is already in the library.
const REUSE_EXISTING_ENTRY: &str = "reuse_in_playlist";
/// File type ids measured in the library: 1=MP3, 3=MP4, 5=FLAC, 11=WAV.
fn file_type_of(extension: &str) -> Option<i64> {
    match extension {
        "wav" => Some(11),
        "mp3" => Some(1),
        "flac" => Some(5),
        "mp4" | "m4a" => Some(3),
        _ => None,
    }
}
fn library_bits_for(file_type: i64, measured: Option<u32>) -> (u32, &'static str) {
    match measured {
        Some(bits) => (bits, "measured_stream"),
        None if file_type == 1 => (16, "library_constant_mp3_16"),
        None => (16, "library_constant_default_16"),
    }
}

pub(crate) fn require_policy() -> Result<()> {
    ensure!(IMPORT_PUBLICATION_ENABLED, "import_publication_policy_off");
    Ok(())
}
pub(crate) fn status() -> Value {
    json!({"schema":"mixtape.library-import-policy.v1","status":"implemented_policy_off",
        "adapter_implemented":true,
        "import_publication_enabled":IMPORT_PUBLICATION_ENABLED,
        "input_flags_grant_authority":false,
        "preview":"library database import-plan REQUEST SHA --json (read-only plan, no database write)",
        "isolated":"library database import-rehearsal REQUEST SHA --json (owned clone only)",
        "production":"library database import-apply REQUEST SHA --json (policy off in this build)",
        "original_library_write":false,"rb_UI_accepted":false,
        "required":["rekordbox fully exited including the resident agent",
            "complete master.db plus affected share/ backup with isolated restore validation",
            "single writer lock",
            "whole-database CAS with approved-additions-only comparison",
            "independent reopen field-by-field readback",
            "1-3 track controlled sample accepted in the real rekordbox UI before any batch"]})
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImportRequest {
    schema: String,
    owned_workdir: PathBuf,
    output: PathBuf,
    database: PathBuf,
    database_sha256: String,
    playlist_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    /// `reuse_in_playlist` (default): a source track whose recording is already
    /// in the library keeps that existing `djmdContent.ID` and only gains a
    /// playlist placement, so the playlist length always equals the source
    /// length. `reject_duplicates`: refuse such a track instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    existing_entry_policy: Option<String>,
    tracks: Vec<TrackRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tools: Option<Tools>,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Tools {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ffmpeg: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ffmpeg_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ffprobe: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ffprobe_sha256: Option<String>,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct TrackRequest {
    ordinal: u64,
    audio: PathBuf,
    audio_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    artwork: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    artwork_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    genre: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sample_rate: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bit_depth: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_type: Option<i64>,
}

fn digest(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}
fn stream(seed: &str, n: u64) -> Vec<u8> {
    Sha256::digest(format!("{seed}|{n}").as_bytes()).to_vec()
}
fn decimal(bytes: &[u8], min: u64, max: u64) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&bytes[..8]);
    min + u64::from_be_bytes(raw) % (max - min)
}
fn uuid_like(bytes: &[u8]) -> String {
    let hex: String = bytes[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-4{}-a{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}
fn unique_id(c: &Connection, table: &str, seed: &str, min: u64, max: u64) -> Result<String> {
    for n in 0..4096u64 {
        let id = decimal(&stream(seed, n), min, max).to_string();
        if c.query_row(
            &format!("SELECT count(*) FROM \"{table}\" WHERE ID=?1"),
            [&id],
            |r| r.get::<_, i64>(0),
        )? == 0
        {
            return Ok(id);
        }
    }
    bail!("import_id_space_exhausted")
}
fn unique_uuid(c: &Connection, table: &str, seed: &str) -> Result<String> {
    for n in 0..4096u64 {
        let uuid = uuid_like(&stream(seed, n ^ 0x5eed));
        if c.query_row(
            &format!("SELECT count(*) FROM \"{table}\" WHERE UUID=?1"),
            [&uuid],
            |r| r.get::<_, i64>(0),
        )? == 0
        {
            return Ok(uuid);
        }
    }
    bail!("import_uuid_space_exhausted")
}
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}
/// `YYYY-MM-DD HH:MM:SS.mmm +00:00` plus the plain date: the two shapes the
/// library itself stores.
fn utc_now() -> (String, String) {
    let (secs, millis) = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_millis()),
        Err(_) => (0, 0),
    };
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let date = format!("{y:04}-{m:02}-{d:02}");
    (
        format!(
            "{date} {:02}:{:02}:{:02}.{millis:03} +00:00",
            rem / 3600,
            (rem % 3600) / 60,
            rem % 60
        ),
        date,
    )
}
fn normalize_name(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}
/// Title key for matching. Library and source spell a trailing qualifier
/// differently (`worry - Slowed` inside the library vs `worry (Slowed)` in the
/// import tags, with the library's own file name using the parenthesised form),
/// so a trailing `- X`, `(X)` or `[X]` becomes `base#x`. A title without a
/// qualifier keeps its own key and therefore never matches one that has a
/// different qualifier.
fn title_key(value: &str) -> String {
    let text = normalize_name(value);
    for (open, close) in [('(', ')'), ('[', ']')] {
        if text.ends_with(close) {
            if let Some(at) = text.rfind(open) {
                let (base, tail) = (&text[..at], &text[at + 1..text.len() - 1]);
                if !base.trim().is_empty() && !tail.trim().is_empty() {
                    return format!("{}#{}", normalize_name(base), normalize_name(tail));
                }
            }
        }
    }
    if let Some(at) = text.rfind(" - ") {
        let (base, tail) = (&text[..at], &text[at + 3..]);
        if !base.trim().is_empty() && !tail.trim().is_empty() {
            return format!("{}#{}", normalize_name(base), normalize_name(tail));
        }
    }
    format!("{text}#")
}

/// Artist key for matching and reuse. Library and source spell collaborations
/// differently (`COIDO, TRAKA`, `TRAKA, COIDO`, `COIDO / TRAKA`), so the key
/// unifies separators and compares the *set* of credited artists. Used only for
/// `djmdArtist` lookups and for the same-recording match; every other name
/// comparison keeps the plain whitespace/case normalisation.
fn artist_key(value: &str) -> String {
    let unified = value.replace(['/', ';', '&', '+', '、', '·'], ",");
    let mut parts = unified
        .split(',')
        .map(normalize_name)
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>();
    parts.sort();
    parts.dedup();
    parts.join(",")
}
fn slash_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}
fn table_exists(c: &Connection, table: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |r| r.get::<_, i64>(0),
    )? > 0)
}
fn columns(c: &Connection, table: &str) -> Result<Vec<String>> {
    let mut out = vec![];
    let mut stmt = c.prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        out.push(r.get::<_, String>(1)?);
    }
    ensure!(!out.is_empty(), "import_table_missing");
    Ok(out)
}
fn scalar_i64(c: &Connection, sql: &str) -> Result<i64> {
    Ok(c.query_row(sql, [], |r| r.get::<_, i64>(0))?)
}
fn one(c: &Connection, sql: &str) -> Result<Option<Value>> {
    Ok(values(c, sql)?.into_iter().next())
}
/// One global change counter: new rows continue the observed maximum.
fn global_usn_max(c: &Connection) -> Result<i64> {
    let mut max = 0i64;
    for name in values(
        c,
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
    )? {
        let name = name["name"].as_str().context("table_name")?.to_owned();
        let has: i64 = c.query_row(
            "SELECT count(*) FROM pragma_table_info(?1) WHERE name='rb_local_usn'",
            [&name],
            |r| r.get(0),
        )?;
        if has == 0 {
            continue;
        }
        let found: Option<i64> =
            c.query_row(&format!("SELECT max(rb_local_usn) FROM \"{name}\""), [], |r| r.get(0))?;
        if let Some(found) = found {
            max = max.max(found);
        }
    }
    Ok(max)
}
/// Facts about the database the plan is built against. Every rule the writer
/// uses is recorded here with the row that produced it.
fn observe(c: &Connection) -> Result<Value> {
    let mut out = Map::new();
    if table_exists(c, "djmdProperty")? {
        out.insert("property".into(), json!(values(c, "SELECT * FROM djmdProperty")?));
    }
    if table_exists(c, "djmdDevice")? {
        out.insert("device".into(), json!(values(c, "SELECT * FROM djmdDevice")?));
    }
    out.insert(
        "content_link".into(),
        json!(values(c, "SELECT ContentLink,count(*) n FROM djmdContent WHERE ContentLink IS NOT NULL GROUP BY 1 ORDER BY n DESC LIMIT 3")?),
    );
    out.insert(
        "hot_cue_auto_load".into(),
        json!(values(c, "SELECT HotCueAutoLoad,count(*) n FROM djmdContent WHERE HotCueAutoLoad IS NOT NULL GROUP BY 1 ORDER BY n DESC LIMIT 3")?),
    );
    out.insert(
        "file_type_dims".into(),
        json!(values(c, "SELECT FileType,BitDepth,SampleRate,count(*) n FROM djmdContent GROUP BY 1,2,3 ORDER BY n DESC LIMIT 12")?),
    );
    out.insert(
        "content_id_range".into(),
        json!(values(c, "SELECT min(CAST(ID AS INTEGER)) mn,max(CAST(ID AS INTEGER)) mx,min(length(ID)) mnl,max(length(ID)) mxl,count(*) n FROM djmdContent")?),
    );
    out.insert(
        "playlist_id_range".into(),
        json!(values(c, "SELECT min(CAST(ID AS INTEGER)) mn,max(CAST(ID AS INTEGER)) mx,min(length(ID)) mnl,max(length(ID)) mxl,count(*) n FROM djmdPlaylist")?),
    );
    out.insert(
        "playlist_seq".into(),
        json!(values(c, "SELECT (SELECT max(Seq) FROM djmdPlaylist) global_max,(SELECT max(Seq) FROM djmdPlaylist WHERE ParentID='root') root_max,(SELECT count(*) FROM djmdPlaylist WHERE ParentID IS NULL) parent_null,(SELECT count(*) FROM djmdPlaylist WHERE ParentID='root') root_rows")?),
    );
    out.insert(
        "artwork_rule".into(),
        json!(values(c, "SELECT count(*) image_path_rows, sum(CASE WHEN ImagePath LIKE '/PIONEER/Artwork/%' THEN 1 ELSE 0 END) pioneer_prefix FROM djmdContent WHERE ImagePath IS NOT NULL")?),
    );
    out.insert("rb_local_usn_global_max".into(), json!(global_usn_max(c)?));
    if table_exists(c, "djmdMixerParam")? {
        let template = one(
            c,
            "SELECT ID,ContentID,GainHigh,GainLow,PeakHigh,PeakLow FROM djmdMixerParam \
             WHERE PeakHigh IS (SELECT PeakHigh FROM djmdMixerParam GROUP BY PeakHigh,PeakLow ORDER BY count(*) DESC LIMIT 1) \
             AND PeakLow IS (SELECT PeakLow FROM djmdMixerParam GROUP BY PeakHigh,PeakLow ORDER BY count(*) DESC LIMIT 1) LIMIT 1",
        )?;
        out.insert(
            "mixer_param".into(),
            json!({"rows":scalar_i64(c,"SELECT count(*) FROM djmdMixerParam")?,
                "distinct_content":scalar_i64(c,"SELECT count(DISTINCT ContentID) FROM djmdMixerParam")?,
                "content_rows":scalar_i64(c,"SELECT count(*) FROM djmdContent")?,
                "content_covered":scalar_i64(c,"SELECT count(*) FROM djmdContent x WHERE EXISTS(SELECT 1 FROM djmdMixerParam m WHERE m.ContentID=x.ID)")?,
                "content_multi_row":scalar_i64(c,"SELECT count(*) FROM (SELECT ContentID FROM djmdMixerParam GROUP BY ContentID HAVING count(*)>1)")?,
                "peak_mode":one(c,"SELECT PeakHigh,PeakLow,count(*) n FROM djmdMixerParam GROUP BY 1,2 ORDER BY n DESC LIMIT 1")?,
                "template_row":template}),
        );
    }
    if table_exists(c, "contentFile")? {
        out.insert(
            "content_file".into(),
            json!({"rows":scalar_i64(c,"SELECT count(*) FROM contentFile")?,
                "distinct_content":scalar_i64(c,"SELECT count(DISTINCT ContentID) FROM contentFile")?,
                "content_rows":scalar_i64(c,"SELECT count(*) FROM djmdContent")?,
                "content_covered":scalar_i64(c,"SELECT count(*) FROM djmdContent x WHERE EXISTS(SELECT 1 FROM contentFile f WHERE f.ContentID=x.ID)")?,
                "newest_200_covered":scalar_i64(c,"SELECT count(*) FROM (SELECT ID FROM djmdContent ORDER BY created_at DESC LIMIT 200) n WHERE EXISTS(SELECT 1 FROM contentFile f WHERE f.ContentID=n.ID)")?,
                "per_content":values(c,"SELECT c,count(*) n FROM (SELECT ContentID,count(*) c FROM contentFile GROUP BY ContentID) GROUP BY c ORDER BY n DESC LIMIT 6")?,
                "sample":values(c,"SELECT ID,ContentID,Path,rb_local_path FROM contentFile ORDER BY created_at DESC LIMIT 2")?}),
        );
    }
    Ok(Value::Object(out))
}

/// Read-only measurement of one file. WAV is parsed natively (exact PCM frame
/// count); anything else uses the request's pinned ffprobe.
fn measure(ffprobe: Option<&Path>, audio: &Path) -> Result<Value> {
    let size = fs::metadata(audio)?.len();
    let mut head = [0u8; 12];
    let read = File::open(audio)?.read(&mut head)?;
    let extension = audio
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .context("import_audio_extension")?;
    let file_type = file_type_of(&extension).context("import_unsupported_audio_format")?;
    if read >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        ensure!(file_type == 11, "import_declared_extension_mismatch");
        let (rate, channels, bits, frames) = wav_facts(audio)?;
        let duration_ms = frames
            .checked_mul(1000)
            .and_then(|v| v.checked_add(rate / 2))
            .context("import_duration_overflow")?
            / rate;
        let bit_rate = rate
            .checked_mul(bits)
            .and_then(|v| v.checked_mul(channels))
            .context("import_bitrate_overflow")?
            / 1000;
        return Ok(json!({"format":"wav","file_type":file_type,"file_size":size,
            "sample_rate":rate,"channels":channels,"bit_depth":bits,
            "bit_depth_source":"measured_stream","duration_ms":duration_ms,
            "length_s":duration_ms/1000,"bit_rate_kbps":bit_rate,
            "measurement":"native_riff_pcm_header"}));
    }
    let probe = ffprobe.context("import_ffprobe_required_for_non_wav")?;
    let document = huaidj_conversion_core::native::probe_file(probe, audio)?;
    let stream = document["streams"]
        .as_array()
        .context("probe_streams")?
        .iter()
        .find(|s| s["codec_type"] == "audio")
        .context("probe_audio_stream")?;
    let rate = stream["sample_rate"]
        .as_str()
        .unwrap_or("0")
        .parse::<u64>()
        .context("probe_sample_rate")?;
    ensure!((8000..=768_000).contains(&rate), "probe_sample_rate");
    let channels = stream["channels"].as_u64().unwrap_or(0);
    ensure!((1..=32).contains(&channels), "probe_channels");
    let bits = stream["bits_per_raw_sample"]
        .as_u64()
        .or_else(|| stream["bits_per_sample"].as_u64())
        .filter(|v| *v > 0);
    let seconds = document["format"]["duration"]
        .as_str()
        .context("probe_duration")?
        .parse::<f64>()
        .context("probe_duration")?;
    ensure!(seconds > 0.0 && seconds < 86_400.0, "probe_duration");
    let duration_ms = (seconds * 1000.0).round() as u64;
    let bit_rate = document["format"]["bit_rate"]
        .as_str()
        .and_then(|v| v.parse::<u64>().ok())
        .or_else(|| stream["bit_rate"].as_str().and_then(|v| v.parse().ok()))
        .map(|bps| bps / 1000);
    Ok(json!({"format":extension,"file_type":file_type,"file_size":size,
        "sample_rate":rate,"channels":channels,"bit_depth":bits,
        "bit_depth_source":if bits.is_some(){"measured_stream"}else{"library_constant_mp3_16"},
        "duration_ms":duration_ms,"length_s":duration_ms/1000,"bit_rate_kbps":bit_rate,
        "measurement":"pinned_ffprobe"}))
}
fn wav_facts(path: &Path) -> Result<(u64, u64, u64, u64)> {
    let mut raw = vec![];
    File::open(path)?.read_to_end(&mut raw)?;
    ensure!(raw.len() >= 44, "wav_truncated");
    let mut at = 12usize;
    let mut fmt = None;
    let mut data = None;
    while at + 8 <= raw.len() {
        let id = raw[at..at + 4].to_vec();
        let size = u32::from_le_bytes(raw[at + 4..at + 8].try_into()?) as usize;
        let body = at + 8;
        ensure!(body + size <= raw.len(), "wav_chunk_bounds");
        if id == b"fmt ".to_vec() {
            ensure!(size >= 16, "wav_fmt_short");
            let kind = u16::from_le_bytes(raw[body..body + 2].try_into()?);
            let channels = u16::from_le_bytes(raw[body + 2..body + 4].try_into()?) as u64;
            let rate = u32::from_le_bytes(raw[body + 4..body + 8].try_into()?) as u64;
            let align = u16::from_le_bytes(raw[body + 12..body + 14].try_into()?) as u64;
            let bits = u16::from_le_bytes(raw[body + 14..body + 16].try_into()?) as u64;
            // 1 = WAVE_FORMAT_PCM, 0xFFFE = WAVE_FORMAT_EXTENSIBLE with a PCM
            // sub-format GUID, which real 24-bit converters emit.
            match kind {
                1 => {}
                0xfffe if size >= 40 => {
                    let sub = &raw[body + 24..body + 26];
                    ensure!(sub == [1, 0], "wav_not_pcm");
                }
                _ => bail!("wav_not_pcm"),
            }
            ensure!(
                (1..=32).contains(&channels)
                    && (8000..=768_000).contains(&rate)
                    && (8..=64).contains(&bits)
                    && align > 0,
                "wav_format_bounds"
            );
            fmt = Some((rate, channels, bits, align));
        } else if id == b"data".to_vec() {
            data = Some(size as u64);
        }
        at = body + size + (size % 2);
    }
    let (rate, channels, bits, align) = fmt.context("wav_fmt_missing")?;
    let bytes = data.context("wav_data_missing")?;
    Ok((rate, channels, bits, bytes / align))
}
/// Tags of one file, read with the pinned ffprobe; `TAG:` prefixes are dropped
/// so MP3 and RIFF spellings compare equal.
fn tags_of(ffprobe: Option<&Path>, audio: &Path) -> Result<Value> {
    let Some(probe) = ffprobe else {
        return Ok(Value::Null);
    };
    let document = huaidj_conversion_core::native::probe_file(probe, audio)?;
    let mut out = Map::new();
    let merge = |source: &Value, out: &mut Map<String, Value>| {
        if let Some(map) = source.as_object() {
            for (k, v) in map {
                let key = k.rsplit(':').next().unwrap_or(k).to_lowercase();
                if !matches!(key.as_str(), "encoder" | "duration" | "language")
                    && !out.contains_key(&key)
                    && v.is_string()
                {
                    out.insert(key, v.clone());
                }
            }
        }
    };
    merge(&document["format"]["tags"], &mut out);
    if let Some(streams) = document["streams"].as_array() {
        for s in streams.iter().filter(|s| s["codec_type"] == "audio") {
            merge(&s["tags"], &mut out);
        }
    }
    Ok(Value::Object(out))
}
fn tag(tags: &Value, name: &str) -> Option<String> {
    tags.get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}
/// Named lookup table (artist/album/genre) loaded once and extended as rows are
/// created, so a later track reuses a row created for an earlier one.
struct Named {
    table: String,
    fields: Vec<String>,
    rows: Vec<Value>,
    key: fn(&str) -> String,
}
impl Named {
    fn load(c: &Connection, table: &str) -> Result<Self> {
        Ok(Self {
            table: table.into(),
            fields: columns(c, table)?,
            rows: values(c, &format!("SELECT * FROM \"{table}\""))?,
            key: if table == "djmdArtist" { artist_key } else { normalize_name },
        })
    }
    fn resolve(
        &mut self,
        c: &Connection,
        name: &str,
        seed: &str,
        usn: &mut i64,
        stamp: &str,
        extra: &[(&str, Value)],
    ) -> Result<(bool, Value)> {
        let wanted = (self.key)(name);
        if let Some(row) = self.rows.iter().find(|r| {
            (self.key)(r["Name"].as_str().unwrap_or("")) == wanted
                && r["rb_local_deleted"].as_i64().unwrap_or(0) == 0
        }) {
            return Ok((false, row.clone()));
        }
        let mut row = Map::new();
        for field in &self.fields {
            let value = match field.as_str() {
                "ID" => json!(unique_id(
                    c,
                    &self.table,
                    // The seed must include the resolved name: two different
                    // names in one plan must never share a generated identity.
                    &format!("{seed}|{}|{}|id", self.table, (self.key)(name)),
                    1_000_000,
                    268_243_199
                )?),
                "Name" => json!(name),
                "UUID" => json!(unique_uuid(
                    c,
                    &self.table,
                    &format!("{seed}|{}|{}|uuid", self.table, (self.key)(name))
                )?),
                "rb_data_status" | "rb_local_data_status" | "rb_local_deleted" | "rb_local_synced" => {
                    json!(0)
                }
                "rb_local_usn" => {
                    *usn += 1;
                    json!(*usn)
                }
                "created_at" | "updated_at" => json!(stamp),
                other => match extra.iter().find(|(k, _)| *k == other) {
                    Some((_, value)) => value.clone(),
                    None => match other {
                        "SearchStr" | "AlbumArtistID" | "ImagePath" | "Compilation" | "usn" => {
                            Value::Null
                        }
                        _ => bail!("import_unexpected_column"),
                    },
                },
            };
            row.insert(field.clone(), value);
        }
        let row = Value::Object(row);
        self.rows.push(row.clone());
        Ok((true, row))
    }
}
/// Statement plus DDL-ordered parameters for a complete row. `row` must cover
/// every column of the table, which is also what makes the independent reopen
/// comparison meaningful.
fn row_sql(fields: &[String], table: &str, row: &Value) -> Result<(String, Vec<rusqlite::types::Value>)> {
    use rusqlite::types::Value as S;
    let map = row.as_object().context("import_row_object")?;
    ensure!(
        map.len() == fields.len() && fields.iter().all(|c| map.contains_key(c)),
        "import_row_must_cover_every_column"
    );
    let mut names = vec![];
    let mut params = vec![];
    for field in fields {
        names.push(format!("\"{field}\""));
        params.push(match &map[field] {
            Value::Null => S::Null,
            Value::Bool(b) => S::Integer(*b as i64),
            Value::Number(n) => match n.as_i64() {
                Some(i) => S::Integer(i),
                None => S::Real(n.as_f64().context("import_number")?),
            },
            Value::String(s) => S::Text(s.clone()),
            other => bail!("import_row_value:{other}"),
        });
    }
    let placeholders = (1..=fields.len()).map(|n| format!("?{n}")).collect::<Vec<_>>().join(",");
    Ok((
        format!("INSERT INTO \"{table}\" ({}) VALUES ({placeholders})", names.join(",")),
        params,
    ))
}
/// SOF frame header digits of a JPEG, so the three rendered sizes are proven
/// without a second external tool.
fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut at = 2usize;
    while at + 4 <= bytes.len() {
        if bytes[at] != 0xff {
            at += 1;
            continue;
        }
        let marker = bytes[at + 1];
        if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            let height = u16::from_be_bytes(bytes.get(at + 5..at + 7)?.try_into().ok()?) as u32;
            let width = u16::from_be_bytes(bytes.get(at + 7..at + 9)?.try_into().ok()?) as u32;
            return Some((width, height));
        }
        let length = u16::from_be_bytes(bytes.get(at + 2..at + 4)?.try_into().ok()?) as usize;
        at += 2 + length;
    }
    None
}
/// Render the three library sizes into `dir` and report hashes and pixel sizes.
fn render_assets(ffmpeg: &Path, source: &Path, dir: &Path) -> Result<Vec<Value>> {
    fs::create_dir_all(dir)?;
    let mut assets = vec![];
    for (name, edge) in ARTWORK_SIZES {
        let file = dir.join(name);
        ensure!(!file.exists(), "import_artwork_would_overwrite");
        let status = huaidj_conversion_core::subprocess::background(ffmpeg)
            .args(["-hide_banner", "-nostdin", "-v", "error", "-xerror", "-i"])
            .arg(source)
            .args([
                "-vf",
                &format!("scale={edge}:{edge}:force_original_aspect_ratio=decrease"),
                "-frames:v",
                "1",
                "-n",
            ])
            .arg(&file)
            .status()?;
        ensure!(status.success(), "artwork_render_failed");
        let bytes = fs::read(&file)?;
        let (width, height) = jpeg_dimensions(&bytes).context("artwork_not_jpeg")?;
        assets.push(json!({"name":name,"edge":edge,"path":file,"sha256":digest(&bytes),
            "bytes":bytes.len(),"width":width,"height":height}));
    }
    Ok(assets)
}
/// State of every table with the approved new rows removed. Equal before and
/// after means nothing but the approved insertions changed.
fn protected_state(c: &Connection, added: &BTreeMap<String, BTreeSet<String>>) -> Result<Value> {
    let schema = values(
        c,
        "SELECT type,name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    let mut tables = Map::new();
    for entry in schema {
        let name = entry["name"].as_str().context("table_name")?.to_owned();
        let fields = columns(c, &name)?;
        let has_id = fields.iter().any(|c| c == "ID");
        let excluded = added.get(&name);
        let mut hashes = vec![];
        for row in values(c, &format!("SELECT * FROM {}", crate::quoted(&name)))? {
            if has_id {
                let id = row["ID"].as_str().unwrap_or_default();
                if excluded.is_some_and(|e| e.contains(id)) {
                    continue;
                }
            }
            hashes.push(digest(&serde_json::to_vec(&row)?));
        }
        hashes.sort();
        tables.insert(
            name,
            json!({"rows":hashes.len(),"sha256":digest(&serde_json::to_vec(&hashes)?)}),
        );
    }
    Ok(Value::Object(tables))
}
fn artwork_path(uuid: &str) -> (String, String) {
    (uuid[..3].to_owned(), uuid[3..].to_owned())
}
fn utc_or_fail() -> (String, String) {
    utc_now()
}

/// Build the complete plan against a readable database.
fn build_plan(q: &ImportRequest, c: &Connection, source_sha: &str, mode: &str) -> Result<Value> {
    ensure!(
        !q.playlist_name.trim().is_empty()
            && q.playlist_name.chars().count() <= 200
            && !q.playlist_name.chars().any(char::is_control),
        "import_playlist_name"
    );
    ensure!(!q.tracks.is_empty(), "import_tracks_empty");
    ensure!(
        q.tracks.len() <= IMPORT_BATCH_LIMIT,
        "import_batch_limit_exceeded"
    );
    let mut ordinals = BTreeSet::new();
    let mut paths = BTreeSet::new();
    for t in &q.tracks {
        ensure!(ordinals.insert(t.ordinal), "import_ordinal_duplicate");
        ensure!(
            paths.insert(normalize_name(&slash_path(&t.audio))),
            "import_request_path_duplicate"
        );
        ensure!(t.audio.is_absolute(), "import_audio_absolute");
    }
    let observed = observe(c)?;
    let property = observed["property"]
        .as_array()
        .and_then(|v| v.first())
        .cloned()
        .context("import_property_row_required")?;
    let device = observed["device"]
        .as_array()
        .and_then(|v| v.first())
        .cloned()
        .context("import_device_row_required")?;
    let device_id = property["DeviceID"].as_str().context("import_property_device_id")?;
    let master_db_id = property["DBID"].as_str().context("import_property_db_id")?;
    ensure!(
        device["ID"].as_str() == Some(device_id) && device["MasterDBID"].as_str() == Some(master_db_id),
        "import_device_property_mismatch"
    );
    let usn_base = observed["rb_local_usn_global_max"]
        .as_i64()
        .context("import_usn_observation")?;
    let (stamp, today) = utc_or_fail();
    let seed = digest(&serde_json::to_vec(q)?);
    let mut usn = usn_base;

    // Playlist name collision policy: an active row with the same normalised
    // name is a hard reject; the operator renames instead of merging blindly.
    let wanted = normalize_name(&q.playlist_name);
    let collisions: Vec<Value> = values(c, "SELECT * FROM djmdPlaylist")?
        .into_iter()
        .filter(|r| {
            normalize_name(r["Name"].as_str().unwrap_or("")) == wanted
                && r["rb_local_deleted"].as_i64().unwrap_or(0) == 0
        })
        .collect();
    ensure!(collisions.is_empty(), "import_playlist_name_conflict");
    let parent = q.parent.clone().unwrap_or_else(|| DEFAULT_PARENT.to_owned());
    if parent != DEFAULT_PARENT {
        let rows = values(
            c,
            &format!("SELECT * FROM djmdPlaylist WHERE ID={}", crate::quoted(&parent)),
        )?;
        ensure!(
            rows.len() == 1
                && rows[0]["Attribute"].as_i64() == Some(1)
                && rows[0]["rb_local_deleted"].as_i64().unwrap_or(0) == 0,
            "import_parent_folder_required"
        );
    }
    let parent_seq = scalar_i64(
        c,
        &format!(
            "SELECT coalesce(max(Seq),0) FROM djmdPlaylist WHERE ParentID IS {}",
            crate::quoted(&parent)
        ),
    )?;

    // Library-side re-import protection on the same normalisation the read side
    // uses (case-insensitive, slash-agnostic).
    let existing_policy = q
        .existing_entry_policy
        .clone()
        .unwrap_or_else(|| REUSE_EXISTING_ENTRY.to_owned());
    ensure!(
        matches!(existing_policy.as_str(), "reuse_in_playlist" | "reject_duplicates"),
        "import_existing_entry_policy"
    );
    let artist_names: BTreeMap<String, String> = values(c, "SELECT ID,Name FROM djmdArtist")?
        .into_iter()
        .filter_map(|r| {
            Some((
                r["ID"].as_str()?.to_owned(),
                r["Name"].as_str().unwrap_or("").to_owned(),
            ))
        })
        .collect();
    // Active library rows a source track can be matched against: the exact path,
    // or title + artist + duration within the tolerance.
    let existing: Vec<Value> = values(c, "SELECT * FROM djmdContent ORDER BY ID")?
        .into_iter()
        .filter(|r| r["rb_local_deleted"].as_i64().unwrap_or(0) == 0)
        .collect();

    let ffprobe = q.tools.as_ref().and_then(|t| t.ffprobe.as_deref());
    if let (Some(tools), Some(path)) = (&q.tools, ffprobe) {
        let expected = tools.ffprobe_sha256.as_deref().context("import_ffprobe_sha")?;
        ensure!(sha(path)? == expected.to_lowercase(), "import_ffprobe_untracked");
    }
    if q.tracks.iter().any(|t| t.artwork.is_some()) {
        let tools = q.tools.as_ref().context("import_artwork_requires_tools")?;
        let ffmpeg = tools.ffmpeg.as_deref().context("import_artwork_requires_ffmpeg")?;
        let expected = tools.ffmpeg_sha256.as_deref().context("import_ffmpeg_sha")?;
        ensure!(sha(ffmpeg)? == expected.to_lowercase(), "import_ffmpeg_untracked");
    }
    let content_fields = columns(c, "djmdContent")?;
    let mut artists = Named::load(c, "djmdArtist")?;
    let mut albums = Named::load(c, "djmdAlbum")?;
    let mut genres = Named::load(c, "djmdGenre")?;

    let mut tracks = vec![];
    let mut holds: Vec<Value> = vec![];
    let mut warnings: Vec<Value> = vec![];
    let mut created = json!({"artist":0,"album":0,"genre":0,"artist_reused":0,"album_reused":0,"genre_reused":0});
    let mut ordered = q.tracks.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|t| t.ordinal);
    for t in ordered {
        ensure!(t.audio.is_file(), "import_audio_missing");
        let audio_pin = ReadOnlyFile::open(&t.audio).map_err(|e| anyhow!(e))?;
        ensure!(
            audio_pin.fact()["sha256"] == t.audio_sha256.to_lowercase(),
            "import_audio_CAS"
        );
        let measured = measure(ffprobe, &t.audio)?;
        if let Some(file_type) = t.file_type {
            ensure!(
                measured["file_type"].as_i64() == Some(file_type),
                "import_file_type_declared_difference"
            );
        }
        if let Some(rate) = t.sample_rate {
            ensure!(
                measured["sample_rate"].as_u64() == Some(rate),
                "import_sample_rate_declared_difference"
            );
        }
        if let Some(bits) = t.bit_depth.filter(|b| *b > 0) {
            ensure!(
                measured["bit_depth"].as_u64() == Some(bits),
                "import_bit_depth_declared_difference"
            );
        }
        if let Some(duration) = t.duration_ms {
            let actual = measured["duration_ms"].as_u64().context("duration")?;
            ensure!(
                actual.abs_diff(duration) <= 1,
                "import_duration_declared_difference"
            );
        }
        let tags = tags_of(ffprobe, &t.audio)?;
        for (name, declared) in [
            ("title", t.title.as_deref()),
            ("artist", t.artist.as_deref()),
            ("album", t.album.as_deref()),
            ("genre", t.genre.as_deref()),
        ] {
            if let (Some(declared), Some(found)) = (declared, tag(&tags, name)) {
                ensure!(
                    normalize_name(declared) == normalize_name(&found),
                    "import_declared_tag_difference"
                );
            }
        }
        let title = t
            .title
            .as_deref()
            .map(str::to_owned)
            .or_else(|| tag(&tags, "title"))
            .or_else(|| t.audio.file_stem().map(|v| v.to_string_lossy().into_owned()))
            .context("import_title_required")?;
        let artist_name = t
            .artist
            .clone()
            .or_else(|| tag(&tags, "artist"))
            .filter(|v| !v.trim().is_empty());
        let album_name = t
            .album
            .clone()
            .or_else(|| tag(&tags, "album"))
            .filter(|v| !v.trim().is_empty());
        let genre_name = t
            .genre
            .clone()
            .or_else(|| tag(&tags, "genre"))
            .filter(|v| !v.trim().is_empty());
        let path = slash_path(&t.audio);
        let path_key = normalize_name(&path);
        let length_s = measured["length_s"].as_i64().context("length_s")?;
        // Titles and artist credits are compared with their normalising keys:
        // see `title_key` (trailing qualifier spelling) and `artist_key` (credit
        // set and separator style).
        let track_title_key = title_key(&title);
        let track_artist_key = artist_key(artist_name.as_deref().unwrap_or(""));
        let mut path_matches: Vec<&Value> = existing
            .iter()
            .filter(|r| {
                r["FolderPath"]
                    .as_str()
                    .is_some_and(|p| normalize_name(&slash_path(Path::new(p))) == path_key)
            })
            .collect();
        path_matches.sort_by_key(|r| r["ID"].as_str().unwrap_or("").to_owned());
        let mut identity_matches: Vec<&Value> = existing
            .iter()
            .filter(|r| {
                title_key(r["Title"].as_str().unwrap_or("")) == track_title_key
                    && artist_key(
                        artist_names
                            .get(r["ArtistID"].as_str().unwrap_or(""))
                            .map(String::as_str)
                            .unwrap_or(""),
                    ) == track_artist_key
                    && r["Length"]
                        .as_i64()
                        .is_some_and(|l| (l - length_s).abs() <= DEDUP_DURATION_TOLERANCE_S)
            })
            .collect();
        identity_matches.sort_by_key(|r| r["ID"].as_str().unwrap_or("").to_owned());
        if existing_policy == "reject_duplicates" {
            ensure!(
                path_matches.is_empty(),
                "import_path_already_active_in_library"
            );
            ensure!(identity_matches.is_empty(), "import_existing_track_conflict");
        }
        let matched = if !path_matches.is_empty() {
            Some(("library_path", path_matches.clone()))
        } else if !identity_matches.is_empty() {
            Some(("title_artist_duration", identity_matches.clone()))
        } else {
            None
        };
        if let Some((basis, matches)) = matched {
            let chosen = matches[0];
            let id = chosen["ID"].as_str().context("library_entry_id")?;
            tracks.push(json!({
                "ordinal":t.ordinal,"audio":t.audio,"audio_sha256":t.audio_sha256,
                "measured":measured,"tags":tags,"title":title,"file_fact":audio_pin.fact(),
                "entry":{"mode":"reuse","basis":basis,"content_id":id,
                    "matched_count":matches.len(),
                    "matched_ids":matches.iter().map(|r| r["ID"].clone()).collect::<Vec<_>>(),
                    "match":{"title":track_title_key,
                        "title_library":title_key(chosen["Title"].as_str().unwrap_or("")),
                        "artist":track_artist_key,
                        "artist_library":artist_key(artist_names.get(chosen["ArtistID"].as_str().unwrap_or("")).map(String::as_str).unwrap_or("")),
                        "length_s":length_s,
                        "library_length_s":chosen["Length"],
                        "delta_s":chosen["Length"].as_i64().map(|l| (l-length_s).abs())},
                    "duplicate_content_row_created":false},
                "content_row":chosen,
                "artist":Value::Null,"album":Value::Null,"genre":Value::Null,
                "artwork":Value::Null,"mixer_row":Value::Null}));
            warnings.push(json!({"track":t.ordinal,"warning":"existing_library_entry_reused",
                "basis":basis,"content_id":id,"matched_count":matches.len(),
                "note":"same path or same title+artist+duration; the existing row keeps its own artwork, analysis and manual fields"}));
            warnings.push(json!({"track":t.ordinal,"warning":"rekordbox_UI_acceptance_not_verified"}));
            continue;
        }
        let content_id = unique_id(
            c,
            "djmdContent",
            &format!("{seed}|content|{}", t.ordinal),
            1_000_000,
            268_243_199,
        )?;
        let uuid = unique_uuid(c, "djmdContent", &format!("{seed}|content|{}", t.ordinal))?;
        let artist = match &artist_name {
            Some(name) => {
                let (is_new, row) = artists.resolve(
                    c,
                    name,
                    &format!("{seed}|artist"),
                    &mut usn,
                    &stamp,
                    &[],
                )?;
                if is_new {
                    created["artist"] = json!(created["artist"].as_i64().unwrap_or(0) + 1);
                } else {
                    created["artist_reused"] = json!(created["artist_reused"].as_i64().unwrap_or(0) + 1);
                }
                Some(json!({"created":is_new,"row":row}))
            }
            None => None,
        };
        let album = match &album_name {
            Some(name) => {
                let extra: Vec<(&str, Value)> = match &artist {
                    Some(a) => vec![("AlbumArtistID", a["row"]["ID"].clone())],
                    None => vec![],
                };
                let (is_new, row) = albums.resolve(
                    c,
                    name,
                    &format!("{seed}|album"),
                    &mut usn,
                    &stamp,
                    &extra,
                )?;
                if is_new {
                    created["album"] = json!(created["album"].as_i64().unwrap_or(0) + 1);
                } else {
                    created["album_reused"] = json!(created["album_reused"].as_i64().unwrap_or(0) + 1);
                }
                Some(json!({"created":is_new,"row":row}))
            }
            None => None,
        };
        let genre = match &genre_name {
            Some(name) => {
                let (is_new, row) = genres.resolve(
                    c,
                    name,
                    &format!("{seed}|genre"),
                    &mut usn,
                    &stamp,
                    &[],
                )?;
                if is_new {
                    created["genre"] = json!(created["genre"].as_i64().unwrap_or(0) + 1);
                } else {
                    created["genre_reused"] = json!(created["genre_reused"].as_i64().unwrap_or(0) + 1);
                }
                Some(json!({"created":is_new,"row":row}))
            }
            None => None,
        };
        let (bit_depth, bit_depth_source) = library_bits_for(
            measured["file_type"].as_i64().context("file_type")?,
            measured["bit_depth"].as_u64().map(|v| v as u32),
        );
        let ffmpeg = q.tools.as_ref().and_then(|t| t.ffmpeg.clone());
        let artwork = match (&t.artwork, ffmpeg) {
            (Some(source), Some(_)) => {
                let image_pin = ReadOnlyFile::open(source).map_err(|e| anyhow!(e))?;
                ensure!(
                    image_pin.fact()["sha256"]
                        == t.artwork_sha256.as_deref().unwrap_or_default().to_lowercase(),
                    "import_artwork_CAS"
                );
                let (prefix, rest) = artwork_path(&uuid);
                Some(json!({"source":source,"source_sha256":t.artwork_sha256,
                    "relative_dir":format!("PIONEER/Artwork/{prefix}/{rest}"),
                    "image_path":format!("/PIONEER/Artwork/{prefix}/{rest}/artwork.jpg"),
                    "prefix":prefix,"rest":rest}))
            }
            (Some(_), None) => bail!("import_artwork_requires_ffmpeg"),
            (None, _) => None,
        };
        let mut row = Map::new();
        for field in &content_fields {
            let value = match field.as_str() {
                "ID" => json!(content_id),
                "FolderPath" => json!(path),
                "FileNameL" => json!(t.audio.file_name().context("file_name")?.to_string_lossy()),
                "Title" => json!(title),
                "ArtistID" => artist.as_ref().map(|a| a["row"]["ID"].clone()).unwrap_or(Value::Null),
                "AlbumID" => album.as_ref().map(|a| a["row"]["ID"].clone()).unwrap_or(Value::Null),
                "GenreID" => genre.as_ref().map(|a| a["row"]["ID"].clone()).unwrap_or(Value::Null),
                "Length" => json!(measured["length_s"]),
                "BitRate" => json!(measured["bit_rate_kbps"]),
                "BitDepth" => json!(bit_depth),
                "FileType" => json!(measured["file_type"]),
                "SampleRate" => json!(measured["sample_rate"]),
                "FileSize" => json!(measured["file_size"]),
                "ContentLink" => json!(CONTENT_LINK),
                "HotCueAutoLoad" => json!(HOT_CUE_AUTO_LOAD),
                "Analysed" => json!(ANALYSED_NOT_YET),
                "DeviceID" => json!(device_id),
                "MasterDBID" => json!(master_db_id),
                "MasterSongID" => json!(content_id),
                "ImagePath" => artwork
                    .as_ref()
                    .map(|a| a["image_path"].clone())
                    .unwrap_or(Value::Null),
                "StockDate" | "DateCreated" => json!(today),
                "rb_file_id" => json!(decimal(
                    &stream(&format!("{seed}|file|{}", t.ordinal), 7),
                    1_000_000_000,
                    100_000_000_000_000_000
                )
                .to_string()),
                "UUID" => json!(uuid),
                "rb_data_status" | "rb_local_data_status" | "rb_local_deleted" | "rb_local_synced" => {
                    json!(0)
                }
                "usn" => Value::Null,
                "rb_local_usn" => {
                    usn += 1;
                    json!(usn)
                }
                "created_at" | "updated_at" => json!(stamp),
                other => match other {
                    "FileNameS" | "BPM" | "TrackNo" | "Commnt" | "Rating" | "ReleaseYear"
                    | "RemixerID" | "LabelID" | "OrgArtistID" | "KeyID" | "ColorID"
                    | "DJPlayCount" | "AnalysisDataPath" | "SearchStr" | "DiscNo" | "ComposerID"
                    | "Subtitle" | "DisableQuantize" | "ReleaseDate" | "Tag" | "ModifiedByRBM"
                    | "DeliveryControl" | "DeliveryComment" | "CueUpdated" | "AnalysisUpdated"
                    | "TrackInfoUpdated" | "Lyricist" | "ISRC" | "SamplerTrackInfo"
                    | "SamplerPlayOffset" | "SamplerGain" | "VideoAssociate" | "LyricStatus"
                    | "ServiceID" | "OrgFolderPath" | "Reserved1" | "Reserved2" | "Reserved3"
                    | "Reserved4" | "ExtInfo" | "rb_LocalFolderPath" | "SrcID" | "SrcTitle"
                    | "SrcArtistName" | "SrcAlbumName" | "SrcLength" => Value::Null,
                    _ => bail!("import_unexpected_column"),
                },
            };
            row.insert(field.clone(), value);
        }
        tracks.push(json!({
            "ordinal":t.ordinal,"audio":t.audio,"audio_sha256":t.audio_sha256,
            "measured":measured,"tags":tags,"title":title,"file_fact":audio_pin.fact(),
            "bit_depth_source":bit_depth_source,
            "entry":{"mode":"create","basis":"new_row","content_id":content_id,
                "matched_count":0,"matched_ids":[],
                "duplicate_content_row_created":false},
            "content_row":Value::Object(row),
            "artist":artist,"album":album,"genre":genre,"artwork":artwork,
            "mixer_row":Value::Null}));
        warnings.push(json!({"track":t.ordinal,"warning":"rekordbox_UI_acceptance_not_verified"}));
    }
    // Mixer parameter: one row per content row, only when the library itself is
    // strictly 1:1. The four values are rekordbox-computed; the plan copies the
    // library's own most common row and rekordbox recomputes them on analysis.
    let mixer_required = observed["mixer_param"]["content_rows"].as_i64().is_some()
        && observed["mixer_param"]["content_rows"].as_i64()
            == observed["mixer_param"]["rows"].as_i64()
        && observed["mixer_param"]["content_covered"].as_i64()
            == observed["mixer_param"]["content_rows"].as_i64()
        && observed["mixer_param"]["content_multi_row"].as_i64() == Some(0);
    let mixer_fields = if table_exists(c, "djmdMixerParam")? {
        columns(c, "djmdMixerParam")?
    } else {
        vec![]
    };
    let mixer_template = observed["mixer_param"]["template_row"].clone();
    if mixer_required {
        for entry in &mut tracks {
            if entry["entry"]["mode"] != "create" {
                continue;
            }
            let content_id = entry["content_row"]["ID"].clone();
            let mut mixer = Map::new();
            for field in &mixer_fields {
                let value = match field.as_str() {
                    "ID" => json!(unique_uuid(
                        c,
                        "djmdMixerParam",
                        &format!("{seed}|mixer|{}", content_id.as_str().unwrap_or_default())
                    )?),
                    "ContentID" => content_id.clone(),
                    "GainHigh" | "GainLow" | "PeakHigh" | "PeakLow" => {
                        if mixer_template.is_null() {
                            Value::Null
                        } else {
                            mixer_template.get(field).cloned().unwrap_or(Value::Null)
                        }
                    }
                    "UUID" => json!(unique_uuid(
                        c,
                        "djmdMixerParam",
                        &format!("{seed}|mixer-uuid|{}", content_id.as_str().unwrap_or_default())
                    )?),
                    "rb_data_status" | "rb_local_data_status" | "rb_local_deleted"
                    | "rb_local_synced" => json!(0),
                    "usn" => Value::Null,
                    "rb_local_usn" => {
                        usn += 1;
                        json!(usn)
                    }
                    "created_at" | "updated_at" => json!(stamp),
                    _ => bail!("import_unexpected_column"),
                };
                mixer.insert(field.clone(), value);
            }
            entry["mixer_row"] = Value::Object(mixer);
        }
    } else {
        holds.push(json!({"hold":"mixer_param_relation_not_one_to_one_in_this_library"}));
    }
    // contentFile: rows describe associated files that must exist on disk.
    let content_rows = observed["content_file"]["content_rows"].as_i64().unwrap_or(-1);
    let content_covered = observed["content_file"]["content_covered"].as_i64().unwrap_or(-1);
    let content_file_rows = observed["content_file"]["rows"].as_i64().unwrap_or(-1);
    let content_file_policy = if content_file_rows == 0 || content_rows == 0 {
        "no_rows_in_this_library_no_rows_written"
    } else if content_covered == content_rows {
        "skip_new_rows_associated_files_only"
    } else {
        "unknown_hold"
    };
    if content_file_policy == "unknown_hold" {
        bail!("import_content_file_relation_unknown");
    }
    if content_file_policy == "skip_new_rows_associated_files_only" {
        warnings.push(json!({"warning":"content_file_reference_experiment_pending",
            "observation":{"rows":content_file_rows,"content_rows":content_rows,
                "content_covered":content_covered,
                "sample":observed["content_file"]["sample"]},
            "reason":"all existing rows describe ANLZ/artwork files that exist on disk; a new track has none until rekordbox analyses it"}));
    }
    let playlist_id = unique_id(c, "djmdPlaylist", &format!("{seed}|playlist"), 1_000_000, 4_000_000_000)?;
    let playlist_uuid = unique_uuid(c, "djmdPlaylist", &format!("{seed}|playlist"))?;
    let mut playlist = Map::new();
    for field in columns(c, "djmdPlaylist")? {
        let value = match field.as_str() {
            "ID" => json!(playlist_id),
            "Seq" => json!(parent_seq + 1),
            "Name" => json!(q.playlist_name),
            "Attribute" => json!(0),
            "ParentID" => json!(parent),
            "SmartList" | "ImagePath" => Value::Null,
            "UUID" => json!(playlist_uuid),
            "rb_data_status" | "rb_local_data_status" | "rb_local_deleted" | "rb_local_synced" => {
                json!(0)
            }
            "usn" => Value::Null,
            "rb_local_usn" => {
                usn += 1;
                json!(usn)
            }
            "created_at" | "updated_at" => json!(stamp),
            _ => bail!("import_unexpected_column"),
        };
        playlist.insert(field.clone(), value);
    }
    let placement_fields = columns(c, "djmdSongPlaylist")?;
    let mut placements = vec![];
    for (index, entry) in tracks.iter().enumerate() {
        let content_id = entry["content_row"]["ID"].clone();
        let mut row = Map::new();
        for field in &placement_fields {
            let value = match field.as_str() {
                "ID" => json!(unique_uuid(
                    c,
                    "djmdSongPlaylist",
                    &format!("{seed}|placement|{}", content_id.as_str().unwrap_or_default())
                )?),
                "PlaylistID" => json!(playlist_id),
                "ContentID" => content_id.clone(),
                "TrackNo" => json!(index as i64 + 1),
                "UUID" => json!(unique_uuid(
                    c,
                    "djmdSongPlaylist",
                    &format!("{seed}|placement-uuid|{}", content_id.as_str().unwrap_or_default())
                )?),
                "rb_data_status" | "rb_local_data_status" | "rb_local_deleted"
                | "rb_local_synced" => json!(0),
                "usn" => Value::Null,
                "rb_local_usn" => {
                    usn += 1;
                    json!(usn)
                }
                "created_at" | "updated_at" => json!(stamp),
                _ => bail!("import_unexpected_column"),
            };
            row.insert(field.clone(), value);
        }
        placements.push(json!({"ordinal":entry["ordinal"],"TrackNo":index as i64+1,
            "row":Value::Object(row)}));
    }
    let content_created = tracks
        .iter()
        .filter(|t| t["entry"]["mode"] == "create")
        .count();
    let content_reused = tracks.len() - content_created;
    let mixer_rows = if mixer_required { content_created as i64 } else { 0 };
    let rows_total = content_created as i64 + 1 + placements.len() as i64 + mixer_rows;
    let rules = json!({
        "file_type":{"1":"mp3","3":"mp4","5":"flac","11":"wav"},
        "mp3_bit_depth":16,"bit_depth_source":"measured_stream_else_library_constant",
        "content_link":CONTENT_LINK,"hot_cue_auto_load":HOT_CUE_AUTO_LOAD,
        "analysed":ANALYSED_NOT_YET,"bpm":null,"rating":null,"color_id":null,"commnt":null,
        "key_id":null,"track_no_base":1,"playlist_attribute":0,
        "parent_id_value":parent,"parent_id_basis":"library_observed_literal_root",
        "folder_path_separator":"forward_slash","length_unit":"floor_seconds",
        "bit_rate_unit":"kilobits_per_second_from_measured_stream",
        "image_path_rule":"/PIONEER/Artwork/<UUID[0..3]>/<UUID[3..]>/artwork.jpg",
        "artwork_edges":{"artwork.jpg":800,"artwork_m.jpg":240,"artwork_s.jpg":80},
        "existing_entry_policy":existing_policy,
        "existing_entry_match":"library_path_then_title_artist_duration",
        "title_match_key":"base#trailing_qualifier_normalised",
        "artist_match_key":"credit_set_normalised",
        "existing_entry_tolerance_s":DEDUP_DURATION_TOLERANCE_S,
        "content_file_policy":content_file_policy,"content_file_rows_written":0,
        "mixer_param_policy":if mixer_required {"insert_one_row_per_content_from_observed_template"} else {"hold"},
        "rb_local_usn":"global_max_plus_sequence","usn":null,
        "device_id":device_id,"master_db_id":master_db_id,
        "created_at_format":"YYYY-MM-DD HH:MM:SS.mmm +00:00"});
    let sidecars = crate::sidecars(&q.database)?;
    if !sidecars.is_empty() {
        warnings.push(json!({"warning":"source_sidecars_present_plan_reads_main_file_only",
            "sidecars":sidecars.clone(),
            "note":"a committed but not yet checkpointed WAL is not visible to an immutable read; use a closed export snapshot for the rehearsal"}));
    }
    Ok(json!({
        "schema":"mixtape.rekordbox-import-plan.v1","status":"preview_only_no_write","mode":mode,
        "database":q.database,"database_sha256":source_sha,
        "source_sidecars":sidecars,
        "library_fingerprint_before":protected_state(c,&BTreeMap::new())?,
        "observed":observed,"rules":rules,
        "playlist":{"action":"create","row":Value::Object(playlist)},
        "tracks":tracks,"placements":placements,
        "counts":{"content":tracks.len(),"content_created":content_created,
            "content_reused":content_reused,"playlist":1,"placement":placements.len(),
            "mixer_param":mixer_rows,"content_file":0,
            "rows_total":rows_total,"usn_base":usn_base,"usn_after":usn},
        "created_named_rows":created,
        "holds":holds,"warnings":warnings,
        "rb_write":false,"production_write":false,"original_library_write":false}))
}

/// Structural guard: every new row a plan inserts must have a unique identity
/// inside that plan. A generated clash would otherwise surface as a late
/// SQLite UNIQUE failure in the middle of the transaction.
fn ensure_unique_new_ids(plan: &Value) -> Result<()> {
    let mut seen = BTreeSet::new();
    let mut check = |table: &str, row: &Value| -> Result<()> {
        let id = row["ID"].as_str().context("plan_new_row_id")?;
        ensure!(
            seen.insert(format!("{table}:{id}")),
            "import_plan_duplicate_id"
        );
        Ok(())
    };
    for t in plan["tracks"].as_array().context("plan_tracks")? {
        if t["entry"]["mode"] == "create" {
            check("djmdContent", &t["content_row"])?;
        }
        if t["mixer_row"].is_object() {
            check("djmdMixerParam", &t["mixer_row"])?;
        }
        for (table, key) in [
            ("djmdArtist", "artist"),
            ("djmdAlbum", "album"),
            ("djmdGenre", "genre"),
        ] {
            if t[key]["created"] == true {
                check(table, &t[key]["row"])?;
            }
        }
    }
    check("djmdPlaylist", &plan["playlist"]["row"])?;
    for p in plan["placements"].as_array().context("plan_placements")? {
        check("djmdSongPlaylist", &p["row"])?;
    }
    Ok(())
}

/// The approved additions of one plan, keyed by table, for the protected
/// comparison.
fn approved_additions(plan: &Value) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut added: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut insert = |table: &str, id: &str| {
        added.entry(table.to_owned()).or_default().insert(id.to_owned());
    };
    for t in plan["tracks"].as_array().context("plan_tracks")? {
        // A reused entry is a pre-existing row and must stay protected.
        if t["entry"]["mode"] == "create" {
            insert(
                "djmdContent",
                t["content_row"]["ID"].as_str().context("content_id")?,
            );
        }
        if t["mixer_row"].is_object() {
            insert(
                "djmdMixerParam",
                t["mixer_row"]["ID"].as_str().context("mixer_id")?,
            );
        }
        for (table, key) in [
            ("djmdArtist", "artist"),
            ("djmdAlbum", "album"),
            ("djmdGenre", "genre"),
        ] {
            if t[key]["created"] == true {
                insert(
                    table,
                    t[key]["row"]["ID"].as_str().context("named_id")?,
                );
            }
        }
    }
    insert(
        "djmdPlaylist",
        plan["playlist"]["row"]["ID"].as_str().context("playlist_id")?,
    );
    for p in plan["placements"].as_array().context("plan_placements")? {
        insert(
            "djmdSongPlaylist",
            p["row"]["ID"].as_str().context("placement_id")?,
        );
    }
    Ok(added)
}

/// Apply a plan inside one exclusive transaction, then verify by reopening the
/// database and comparing every inserted row field by field.
fn insert_rows(db: &Path, plan: &Value) -> Result<Value> {
    ensure_unique_new_ids(plan)?;
    let added = approved_additions(plan)?;
    let before = plan["library_fingerprint_before"].clone();
    let fields: BTreeMap<String, Vec<String>> = [
        "djmdContent",
        "djmdPlaylist",
        "djmdSongPlaylist",
        "djmdMixerParam",
        "djmdArtist",
        "djmdAlbum",
        "djmdGenre",
    ]
    .into_iter()
    .map(|t| Ok((t.to_owned(), columns(&open(db, false)?, t)?)))
    .collect::<Result<_>>()?;
    let mut c = open(db, true)?;
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)?;
    for (table, key) in [
        ("djmdArtist", "artist"),
        ("djmdAlbum", "album"),
        ("djmdGenre", "genre"),
    ] {
        for t in plan["tracks"].as_array().context("plan_tracks")? {
            if t[key]["created"] == true {
                let row = &t[key]["row"];
                let (sql, params) = row_sql(&fields[table], table, row)?;
                tx.execute(&sql, rusqlite::params_from_iter(params.iter()))?;
            }
        }
    }
    let created_tracks: Vec<Value> = plan["tracks"]
        .as_array()
        .context("plan_tracks")?
        .iter()
        .filter(|t| t["entry"]["mode"] == "create")
        .cloned()
        .collect();
    let fixed = [
        ("djmdContent", created_tracks.iter().map(|t| t["content_row"].clone()).collect::<Vec<_>>()),
        ("djmdPlaylist", vec![plan["playlist"]["row"].clone()]),
        ("djmdSongPlaylist", plan["placements"].as_array().context("plan_placements")?.iter().map(|p| p["row"].clone()).collect()),
        ("djmdMixerParam", plan["tracks"].as_array().context("plan_tracks")?.iter().filter(|t| t["mixer_row"].is_object()).map(|t| t["mixer_row"].clone()).collect()),
    ];
    for (table, rows) in fixed {
        for row in rows {
            let (sql, params) = row_sql(&fields[table], table, &row)?;
            tx.execute(&sql, rusqlite::params_from_iter(params.iter()))?;
        }
    }
    ensure!(
        protected_state(&tx, &added)? == before,
        "import_protected_rows_changed"
    );
    tx.commit()?;
    drop(c);
    let c = open(db, false)?;
    let mut readback = vec![];
    for t in plan["tracks"].as_array().context("plan_tracks")? {
        let row = &t["content_row"];
        let actual = values(
            &c,
            &format!(
                "SELECT * FROM djmdContent WHERE ID={}",
                crate::quoted(row["ID"].as_str().context("content_id")?)
            ),
        )?;
        ensure!(actual.len() == 1, "import_readback_content_count");
        ensure!(actual[0] == *row, "import_readback_content_field");
        if t["mixer_row"].is_object() {
            let mixer = &t["mixer_row"];
            let actual = values(
                &c,
                &format!(
                    "SELECT * FROM djmdMixerParam WHERE ID={}",
                    crate::quoted(mixer["ID"].as_str().context("mixer_id")?)
                ),
            )?;
            ensure!(actual.len() == 1 && actual[0] == *mixer, "import_readback_mixer");
        }
        for (table, key) in [
            ("djmdArtist", "artist"),
            ("djmdAlbum", "album"),
            ("djmdGenre", "genre"),
        ] {
            if t[key]["created"] == true {
                let row = &t[key]["row"];
                let actual = values(
                    &c,
                    &format!(
                        "SELECT * FROM {table} WHERE ID={}",
                        crate::quoted(row["ID"].as_str().context("named_id")?)
                    ),
                )?;
                ensure!(actual.len() == 1 && actual[0] == *row, "import_readback_named_row");
            }
        }
        readback.push(json!({"ordinal":t["ordinal"],"mode":t["entry"]["mode"],
            "content_id":row["ID"],"uuid":row["UUID"],
            "image_path":row["ImagePath"],"file_type":row["FileType"],
            "length_s":row["Length"],"bit_depth":row["BitDepth"],
            "artist_id":row["ArtistID"],"album_id":row["AlbumID"],"genre_id":row["GenreID"],
            "fields_equal":true}));
    }
    let playlist = values(
        &c,
        &format!(
            "SELECT * FROM djmdPlaylist WHERE ID={}",
            crate::quoted(plan["playlist"]["row"]["ID"].as_str().context("playlist_id")?)
        ),
    )?;
    ensure!(
        playlist.len() == 1 && playlist[0] == plan["playlist"]["row"],
        "import_readback_playlist"
    );
    let order = values(
        &c,
        &format!(
            "SELECT ContentID,TrackNo FROM djmdSongPlaylist WHERE PlaylistID={} ORDER BY TrackNo",
            crate::quoted(plan["playlist"]["row"]["ID"].as_str().context("playlist_id")?)
        ),
    )?;
    let expected: Vec<Value> = plan["placements"]
        .as_array()
        .context("plan_placements")?
        .iter()
        .map(|p| json!({"ContentID":p["row"]["ContentID"],"TrackNo":p["row"]["TrackNo"]}))
        .collect();
    ensure!(order == expected, "import_readback_track_order");
    for p in plan["placements"].as_array().context("plan_placements")? {
        let row = &p["row"];
        let actual = values(
            &c,
            &format!(
                "SELECT * FROM djmdSongPlaylist WHERE ID={}",
                crate::quoted(row["ID"].as_str().context("placement_id")?)
            ),
        )?;
        ensure!(actual.len() == 1 && actual[0] == *row, "import_readback_placement");
    }
    let counts = json!({
        "content":scalar_i64(&c,"SELECT count(*) FROM djmdContent")?,
        "playlist":scalar_i64(&c,"SELECT count(*) FROM djmdPlaylist")?,
        "song_playlist":scalar_i64(&c,"SELECT count(*) FROM djmdSongPlaylist")?,
        "mixer_param":scalar_i64(&c,"SELECT count(*) FROM djmdMixerParam")?,
        "content_file":scalar_i64(&c,"SELECT count(*) FROM contentFile")?,
    });
    let protected_after = protected_state(&c, &added)?;
    ensure!(protected_after == before, "import_protected_reopen_mismatch");
    drop(c);
    Ok(json!({"readback":readback,"playlist_fields_equal":true,"track_order":order,
        "counts_after":counts,"protected_after":protected_after,
        "protected_rows_unchanged":true}))
}

fn check_request_scope(q: &ImportRequest) -> Result<()> {
    validate_owned_output(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    ensure!(
        q.database.is_absolute() && q.database.file_name().is_some_and(|n| n == "master.db"),
        "explicit_master_database_required"
    );
    ensure!(!q.output.exists(), "import_output_exists");
    Ok(())
}

/// Read-only preview: exactly which rows would be inserted, and why.
pub(super) fn plan_request(q: ImportRequest) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.rekordbox-import-request.v1",
        "import_schema"
    );
    check_request_scope(&q)?;
    let _dir = declared_owned_dirs(&q.owned_workdir, &q.owned_workdir).map_err(|e| anyhow!(e))?;
    closed::require_readable()?;
    let source = ReadOnlyFile::open(&q.database).map_err(|e| anyhow!(e))?;
    ensure!(
        source.fact()["sha256"] == q.database_sha256.to_lowercase(),
        "import_database_source_CAS"
    );
    let plan = {
        let c = open(&q.database, false)?;
        // 读取门：不能适配的版本明确拒绝（rekordbox 6 已验证 / 7 读取适配未验证）。
        let database_version = crate::version::require_read(&c)?;
        let mut plan = build_plan(&q, &c, &q.database_sha256, "preview")?;
        plan["database_version"] = database_version.to_json();
        plan
    };
    fs::create_dir(&q.output)?;
    let _out = declared_owned_dirs(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    let mut value = plan;
    if q.tracks.iter().any(|t| t.artwork.is_some()) {
        let ffmpeg = q
            .tools
            .as_ref()
            .and_then(|t| t.ffmpeg.clone())
            .context("import_artwork_requires_ffmpeg")?;
        let mut preview = vec![];
        for t in q.tracks.iter().filter(|t| t.artwork.is_some()) {
            let entry = value["tracks"]
                .as_array()
                .context("plan_tracks")?
                .iter()
                .find(|p| p["ordinal"].as_u64() == Some(t.ordinal))
                .context("plan_track_missing")?;
            let uuid = entry["content_row"]["UUID"].as_str().context("plan_uuid")?;
            let (prefix, rest) = artwork_path(uuid);
            let dir = q.output.join("artwork-preview").join(&prefix).join(&rest);
            preview.push(json!({"ordinal":t.ordinal,"relative_dir":format!("PIONEER/Artwork/{prefix}/{rest}"),
                "assets":render_assets(&ffmpeg, t.artwork.as_ref().context("artwork")?, &dir)?}));
        }
        value["artwork_preview"] = json!(preview);
    }
    source.check().map_err(|e| anyhow!(e))?;
    save_owned(&q.owned_workdir,&q.output.join("import-plan.json"), &value)?;
    Ok(value)
}

/// Isolated clone rehearsal: copy, insert, reopen, verify, and keep the source
/// byte-identical.
pub(super) fn rehearsal_request(q: ImportRequest) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.rekordbox-import-rehearsal-request.v1",
        "import_rehearsal_schema"
    );
    check_request_scope(&q)?;
    let _dir = declared_owned_dirs(&q.owned_workdir, &q.owned_workdir).map_err(|e| anyhow!(e))?;
    closed::require_readable()?;
    let source_before = sha(&q.database)?;
    ensure!(
        source_before == q.database_sha256.to_lowercase(),
        "import_database_source_CAS"
    );
    let sidecars_before = crate::sidecars(&q.database)?;
    // The clone has to be a faithful copy of the current state: a committed but
    // uncheckpointed WAL would be silently absent from it.
    ensure!(
        sidecars_before.is_empty(),
        "import_source_sidecars_present_requires_closed_snapshot"
    );
    let source_pin = ReadOnlyFile::open(&q.database).map_err(|e| anyhow!(e))?;
    // 写入门：rehearsal 会向一份 rekordbox 格式的曲库副本插入行；版本未验证 → 明确拒绝。
    let database_version = {
        let probe = open(&q.database, false)?;
        crate::version::require_write_verified(&probe, &crate::version::installed_app_version())?
    };
    let plan = {
        let c = open(&q.database, false)?;
        let mut plan = build_plan(&q, &c, &q.database_sha256, "rehearsal")?;
        plan["database_version"] = database_version.to_json();
        plan
    };
    fs::create_dir(&q.output)?;
    let _out = declared_owned_dirs(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    let clone = q.output.join("clone-library");
    fs::create_dir(&clone)?;
    let _clone = declared_owned_dirs(&q.owned_workdir, &clone).map_err(|e| anyhow!(e))?;
    rehearsal::copy_new(&q.database, &clone.join("master.db"))?;
    fs::create_dir_all(clone.join("share"))?;
    let _share = declared_owned_dirs(&q.owned_workdir, &clone.join("share")).map_err(|e| anyhow!(e))?;
    let clone_db = clone.join("master.db");
    ensure!(sha(&clone_db)? == source_before, "import_clone_CAS");
    {
        let c = open(&clone_db, false)?;
        ensure!(
            protected_state(&c, &BTreeMap::new())? == plan["library_fingerprint_before"],
            "import_clone_logical_CAS"
        );
    }
    let evidence_file=q.output.join("writer-lock-evidence.json");
    let evidence=crate::writer_lock::Evidence{root:&q.owned_workdir,file:&evidence_file};
    let _lock = rehearsal::cover_writer_lock(&clone,"import-clone-rehearsal",&evidence)?;
    let lock_takeover=_lock.takeover().cloned();
    let attempt = (|| -> Result<Value> {
        let mut artwork = vec![];
        if q.tracks.iter().any(|t| t.artwork.is_some()) {
            let ffmpeg = q
                .tools
                .as_ref()
                .and_then(|t| t.ffmpeg.clone())
                .context("import_artwork_requires_ffmpeg")?;
            for t in q.tracks.iter().filter(|t| t.artwork.is_some()) {
                let entry = plan["tracks"]
                    .as_array()
                    .context("plan_tracks")?
                    .iter()
                    .find(|p| p["ordinal"].as_u64() == Some(t.ordinal))
                    .context("plan_track_missing")?;
                let asset = entry["artwork"].as_object().context("plan_artwork")?;
                let relative = asset["relative_dir"]
                    .as_str()
                    .context("artwork_relative_dir")?
                    .replace('\\', "/");
                ensure!(
                    relative
                        .split('/')
                        .all(|part| !part.is_empty() && part != "." && part != ".."),
                    "import_artwork_relative_path_required"
                );
                let dir = clone.join("share").join(&relative);
                let assets = render_assets(&ffmpeg, t.artwork.as_ref().context("artwork")?, &dir)?;
                artwork.push(json!({"ordinal":t.ordinal,"relative_dir":relative,
                    "image_path":asset["image_path"],"assets":assets,
                    "disk_prefix":clone.join("share")}));
            }
        }
        let verified = insert_rows(&clone_db, &plan)?;
        for entry in &artwork {
            for a in entry["assets"].as_array().context("assets")? {
                let path = PathBuf::from(a["path"].as_str().context("asset_path")?);
                ensure!(sha(&path)? == a["sha256"], "import_asset_readback");
                let bytes = fs::read(&path)?;
                let width = a["width"].as_u64().context("asset_width")? as u32;
                let height = a["height"].as_u64().context("asset_height")? as u32;
                ensure!(
                    jpeg_dimensions(&bytes) == Some((width, height)) && width == height,
                    "import_asset_dimensions"
                );
            }
        }
        ensure!(sha(&q.database)? == source_before, "import_source_database_changed");
        ensure!(
            crate::sidecars(&q.database)? == sidecars_before,
            "import_source_sidecars_changed"
        );
        source_pin.check().map_err(|e| anyhow!(e))?;
        save(&q.output.join("import-plan.json"), &plan)?;
        let mut result = json!({
            "schema":"mixtape.rekordbox-import-result.v1","status":"completed_isolated_rehearsal",
            "source_database":q.database,"source_database_sha256":source_before,
            "source_database_sha256_after":sha(&q.database)?,
            "source_database_bytes_unchanged":true,
            "source_sidecars_before":sidecars_before,
            "source_sidecars_after":crate::sidecars(&q.database)?,
            "clone":{"library":clone,"database":clone_db,"database_sha256":sha(&clone_db)?,
                "database_sha256_before":source_before},
            "plan":q.output.join("import-plan.json"),
            "plan_sha256":sha(&q.output.join("import-plan.json"))?,
            "counts":plan["counts"],"rules":plan["rules"],"holds":plan["holds"],
            "warnings":plan["warnings"],"created_named_rows":plan["created_named_rows"],
            "content_ids":plan["tracks"].as_array().context("plan_tracks")?.iter()
                .map(|t| t["content_row"]["ID"].clone()).collect::<Vec<_>>(),
            "playlist_id":plan["playlist"]["row"]["ID"],
            "artwork":artwork,"verified":verified,
            "single_writer_pid":std::process::id(),
            "rb_write":false,"production_write":false,"original_library_write":false,
            "production_accepted":false,"rb_UI_accepted":false});
        if let Some(takeover)=lock_takeover.clone() { result["stale_writer_lock_takeover"]=takeover; result["writer_lock_evidence"]=json!(evidence_file); }
        save_owned(&q.owned_workdir,&q.output.join("import-result.json"), &result)?;
        Ok(result)
    })();
    if let Err(e) = attempt {
        let _ = fs::remove_dir_all(&clone);
        let _ = save(
            &q.output.join("import-failure.json"),
            &json!({"status":"failed_isolated_rehearsal","error":e.to_string(),
                "source_database_sha256":sha(&q.database).ok(),
                "source_database_bytes_unchanged":sha(&q.database).ok() == Some(source_before.clone()),
                "rb_write":false,"production_write":false,
                "clone_removed":!clone.exists()}),
        );
        return Err(e);
    }
    attempt
}

/// Real-library write. Off in this build; see `IMPORT_PUBLICATION_ENABLED`.
pub(super) fn apply_request(q: ImportRequest) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.rekordbox-import-apply-request.v1",
        "import_apply_schema"
    );
    require_policy()?;
    check_request_scope(&q)?;
    closed::require_closed()?;
    let _dir = declared_owned_dirs(&q.owned_workdir, &q.owned_workdir).map_err(|e| anyhow!(e))?;
    let library = q.database.parent().context("library_parent")?.to_path_buf();
    let source_before = sha(&q.database)?;
    ensure!(
        source_before == q.database_sha256.to_lowercase(),
        "import_database_source_CAS"
    );
    crate::no_journal(&q.database)?;
    // 写入门：apply 会直接改真机曲库。只有已验证家族（rekordbox 6）放行；
    // 未验证版本明确拒绝，且拒绝发生在任何输出/备份/写事务之前。
    {
        let probe = open(&q.database, false)?;
        crate::version::require_write_verified(&probe, &crate::version::installed_app_version())?;
    }
    let plan = {
        let c = open(&q.database, false)?;
        build_plan(&q, &c, &q.database_sha256, "apply")?
    };
    ensure!(
        plan["holds"].as_array().context("holds")?.is_empty(),
        "import_hold_unresolved"
    );
    fs::create_dir(&q.output)?;
    let _out = declared_owned_dirs(&q.owned_workdir, &q.output).map_err(|e| anyhow!(e))?;
    // Paired backup of the database plus the affected share tree, validated by
    // an isolated restore before anything is written.
    let aux = rehearsal::tree(&library)?;
    let backup = rehearsal::backup_library(
        &q.database,
        &q.output,
        &aux,
        &plan["library_fingerprint_before"],
    )?;
    let evidence_file=q.output.join("writer-lock-evidence.json");
    let evidence=crate::writer_lock::Evidence{root:&q.owned_workdir,file:&evidence_file};
    let _lock = rehearsal::cover_writer_lock(&library,"import-original-write",&evidence)?;
    let lock_takeover=_lock.takeover().cloned();
    let attempt = (|| -> Result<Value> {
        ensure!(
            sha(&q.database)? == source_before,
            "import_original_database_CAS"
        );
        closed::require_closed()?;
        let mut artwork = vec![];
        if q.tracks.iter().any(|t| t.artwork.is_some()) {
            let ffmpeg = q
                .tools
                .as_ref()
                .and_then(|t| t.ffmpeg.clone())
                .context("import_artwork_requires_ffmpeg")?;
            for t in q.tracks.iter().filter(|t| t.artwork.is_some()) {
                let entry = plan["tracks"]
                    .as_array()
                    .context("plan_tracks")?
                    .iter()
                    .find(|p| p["ordinal"].as_u64() == Some(t.ordinal))
                    .context("plan_track_missing")?;
                let asset = entry["artwork"].as_object().context("plan_artwork")?;
                let relative = asset["relative_dir"]
                    .as_str()
                    .context("artwork_relative_dir")?
                    .replace('\\', "/");
                let dir = library.join("share").join(&relative);
                ensure!(
                    dir.starts_with(library.join("share")),
                    "import_artwork_scope"
                );
                let assets = render_assets(&ffmpeg, t.artwork.as_ref().context("artwork")?, &dir)?;
                artwork.push(json!({"ordinal":t.ordinal,"relative_dir":relative,
                    "image_path":asset["image_path"],"assets":assets}));
            }
        }
        let verified = insert_rows(&q.database, &plan)?;
        let mut result = json!({"schema":"mixtape.rekordbox-import-apply-result.v1",
            "status":"completed_original_write_UI_pending","database":q.database,
            "database_sha256_before":source_before,"database_sha256_after":sha(&q.database)?,
            "backup":backup,"plan":plan,"artwork":artwork,"verified":verified,
            "single_writer_pid":std::process::id(),
            "rb_write":true,"production_write":true,"original_library_write":true,
            "production_accepted":false,"rb_UI_accepted":false});
        if let Some(takeover)=lock_takeover { result["stale_writer_lock_takeover"]=takeover; result["writer_lock_evidence"]=json!(evidence_file); }
        save_owned(&q.owned_workdir,&q.output.join("import-result.json"), &result)?;
        Ok(result)
    })();
    if let Err(e) = attempt {
        let rollback = rehearsal::restore_db(
            &q.database,
            &backup,
            &sha(&q.database)?,
            &source_before,
        );
        let _ = save(
            &q.output.join("import-failure.json"),
            &json!({"status":"failed_original_write","error":e.to_string(),
                "rollback_verified":rollback.is_ok(),
                "rollback_error":rollback.err().map(|e|e.to_string()),
                "rb_write":true,"production_write":true}),
        );
        return Err(e);
    }
    attempt
}

/// Owned-library fixture builder. Creates a **new** SQLCipher database with the
/// published rekordbox format key so integration tests and diagnostic rebuilds
/// do not need a rekordbox installation. It refuses any path outside the
/// caller's declared owned root, never opens an existing database and never
/// returns key material.
pub fn build_owned_encrypted_fixture(
    owned_workdir: &Path,
    target: &Path,
    plain_sql: &str,
) -> Result<Value> {
    validate_owned_output(owned_workdir, target).map_err(|e| anyhow!(e))?;
    ensure!(!target.exists(), "fixture_target_exists");
    let plain = target.with_extension("plain.db");
    ensure!(!plain.exists(), "fixture_plain_exists");
    let c = Connection::open(&plain)?;
    c.execute_batch(plain_sql)?;
    let tables = values(
        &c,
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    let mut counts = Map::new();
    for t in &tables {
        let name = t["name"].as_str().context("fixture_table")?;
        counts.insert(
            name.to_owned(),
            json!(c.query_row(
                &format!("SELECT count(*) FROM \"{name}\""),
                [],
                |r| r.get::<_, i64>(0)
            )?),
        );
    }
    c.execute(
        "ATTACH DATABASE ?1 AS encrypted KEY ?2",
        rusqlite::params![target.to_string_lossy(), crate::format_key()?],
    )?;
    c.query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))?;
    c.execute_batch("DETACH DATABASE encrypted;")?;
    drop(c);
    fs::remove_file(&plain)?;
    let head = {
        let mut buf = vec![];
        File::open(target)?.take(16).read_to_end(&mut buf)?;
        buf
    };
    ensure!(head != b"SQLite format 3\0", "fixture_not_encrypted");
    let check = open(target, false)?;
    ensure!(
        check.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
        "fixture_integrity"
    );
    drop(check);
    Ok(json!({"schema":"mixtape.owned-encrypted-fixture.v1","target":target,
        "sha256":sha(target)?,"tables":counts,
        "rb_write":false,"production_write":false}))
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod import_tests;
