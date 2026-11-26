//! Independent local target observations. Never mutate an ExistingTrack or audio.
use crate::*;
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TagObservation {
    pub provider: String,
    pub field: String,
    pub value: String,
    pub byte_offset: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TargetArtwork {
    pub sha256: String,
    pub mime: String,
    pub picture_type: u8,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bytes: u64,
    pub validation: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TargetFileFacts {
    pub track_id: String,
    pub snapshot_path: String,
    pub path: String,
    pub file_identity: String,
    pub len: u64,
    pub modified_unix_nanos: String,
    pub full_sha256: String,
    pub bytes_hashed: u64,
    pub hash_scope: String,
    pub container: String,
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub sample_frames: u64,
    pub duration_us: u64,
    pub metadata_bytes_read: u64,
    pub chunk_count: usize,
    pub metadata: Metadata,
    pub observations: Vec<TagObservation>,
    pub artworks: Vec<TargetArtwork>,
    pub conflicts: Vec<String>,
    pub reasons: Vec<String>,
    pub snapshot_anchor: String,
    pub current_db_verified: bool,
    pub audio_decoded: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TargetProbeEntry {
    pub track_id: String,
    pub path: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TargetProbeRequest {
    pub schema: String,
    pub roots: Vec<String>,
    pub entries: Vec<TargetProbeEntry>,
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub page_size: usize,
    pub full_file_hash_opt_in: bool,
    pub cancel_file: Option<String>,
}
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::Path,
};
const META_LIMIT: u64 = 4 * 1024 * 1024;
const FILE_LIMIT: u64 = 8 * 1024 * 1024 * 1024;
fn err<T>(s: &str) -> Result<T, String> {
    Err(s.into())
}
fn read(reader: &mut impl Read, n: usize) -> Result<Vec<u8>, String> {
    let mut b = vec![0; n];
    reader
        .read_exact(&mut b)
        .map_err(|_| "target_truncated".to_owned())?;
    Ok(b)
}
fn le16(b: &[u8], p: usize) -> u16 {
    u16::from_le_bytes(b[p..p + 2].try_into().unwrap())
}
fn le32(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes(b[p..p + 4].try_into().unwrap())
}
fn syncsafe(b: &[u8]) -> Result<usize, String> {
    if b.len() != 4 || b.iter().any(|v| v & 128 != 0) {
        return err("target_id3_size");
    };
    Ok(b.iter().fold(0, |n, v| (n << 7) | *v as usize))
}
fn text(b: &[u8]) -> Result<String, String> {
    let (&encoding, b) = b.split_first().ok_or("target_empty_text")?;
    let s = match encoding {
        0 => b.iter().map(|v| char::from(*v)).collect(),
        3 => String::from_utf8(b.to_vec()).map_err(|_| "target_text_encoding")?,
        1 | 2 => {
            if b.len() % 2 != 0 {
                return err("target_text_encoding");
            };
            let little = encoding == 1 && !b.starts_with(&[254, 255]);
            let words = b
                .chunks_exact(2)
                .map(|c| {
                    if little {
                        u16::from_le_bytes([c[0], c[1]])
                    } else {
                        u16::from_be_bytes([c[0], c[1]])
                    }
                })
                .collect::<Vec<_>>();
            String::from_utf16(&words).map_err(|_| "target_text_encoding")?
        }
        _ => return err("target_text_encoding_unsupported"),
    };
    Ok(s.trim_matches(['\0', '\u{feff}']).trim().to_owned())
}
fn observe(
    f: &mut TargetFileFacts,
    provider: &str,
    field: &str,
    value: String,
    offset: u64,
) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    };
    if value.len() > 65536 || f.observations.len() >= 256 {
        return err("target_observation_limit");
    }
    let old = match field {
        "title" => f.metadata.title.clone(),
        "artist" => f.metadata.artists.first().cloned(),
        "album" => f.metadata.album.clone(),
        _ => None,
    };
    if old
        .as_ref()
        .is_some_and(|s| crate::normalize(s) != crate::normalize(&value))
    {
        let reason = format!("tag_{field}_conflict");
        if !f.conflicts.contains(&reason) {
            f.conflicts.push(reason)
        }
    }
    if old.is_none() {
        match field {
            "title" => f.metadata.title = Some(value.clone()),
            "artist" => f.metadata.artists.push(value.clone()),
            "album" => f.metadata.album = Some(value.clone()),
            _ => (),
        }
    }
    f.observations.push(TagObservation {
        provider: provider.into(),
        field: field.into(),
        value,
        byte_offset: offset,
    });
    Ok(())
}
fn info(f: &mut TargetFileFacts, b: &[u8], offset: u64) -> Result<(), String> {
    if !b.starts_with(b"INFO") {
        return Ok(());
    };
    let mut at = 4;
    let mut count = 0;
    while at < b.len() {
        count += 1;
        if count > 256 || at + 8 > b.len() {
            return err("target_info_structure");
        };
        let key = &b[at..at + 4];
        let n = le32(b, at + 4) as usize;
        at += 8;
        let end = at
            .checked_add(n)
            .filter(|e| *e <= b.len())
            .ok_or("target_info_extent")?;
        let field = match key {
            b"INAM" => Some("title"),
            b"IART" => Some("artist"),
            b"IPRD" => Some("album"),
            _ => None,
        };
        if let Some(field) = field {
            if n > 65536 {
                return err("target_text_limit");
            };
            let value = std::str::from_utf8(&b[at..end])
                .map_err(|_| "target_text_encoding")?
                .trim_matches('\0')
                .trim()
                .into();
            observe(f, "wav_riff_info", field, value, offset + at as u64)?;
        }
        at = end + (n & 1);
        if at > b.len() {
            return err("target_info_padding");
        };
    }
    Ok(())
}
fn apic(f: &mut TargetFileFacts, b: &[u8]) -> Result<(), String> {
    let (&enc, _) = b.split_first().ok_or("target_apic_structure")?;
    let mime_end = b[1..]
        .iter()
        .position(|v| *v == 0)
        .map(|p| p + 1)
        .ok_or("target_apic_mime")?;
    if mime_end > 128 || mime_end + 2 > b.len() {
        return err("target_apic_structure");
    };
    let declared = std::str::from_utf8(&b[1..mime_end]).map_err(|_| "target_apic_mime")?;
    let typ = b[mime_end + 1];
    let mut at = mime_end + 2;
    match enc {
        0 | 3 => {
            at += b[at..]
                .iter()
                .position(|v| *v == 0)
                .ok_or("target_apic_description")?
                + 1
        }
        1 | 2 => {
            let n = b[at..]
                .chunks_exact(2)
                .position(|c| c == [0, 0])
                .ok_or("target_apic_description")?;
            at += n * 2 + 2
        }
        _ => return err("target_text_encoding_unsupported"),
    };
    if at >= b.len() || f.artworks.len() >= 64 {
        return err("target_apic_limit");
    };
    let image = &b[at..];
    let validation = crate::image_decode::validate(image);
    let (mime, width, height, status) = if let Some((mime, w, h)) = validation {
        if mime != declared {
            return err("target_apic_mime_conflict");
        };
        (mime, Some(w), Some(h), "decoded_bounded_windows_gdiplus")
    } else {
        (declared.to_owned(), None, None, "invalid_image")
    };
    f.artworks.push(TargetArtwork {
        sha256: crate::ncm::sha256(image),
        mime,
        picture_type: typ,
        width,
        height,
        bytes: image.len() as u64,
        validation: status.into(),
    });
    Ok(())
}
fn id3(f: &mut TargetFileFacts, b: &[u8], offset: u64) -> Result<(), String> {
    if b.len() < 10 || &b[..3] != b"ID3" || !matches!(b[3], 3 | 4) || b[4] != 0 {
        return err("target_id3_version_unsupported");
    };
    // Extension/CRC, unsync, compression and encryption require another scoped adapter.
    if b[5] != 0 {
        return err("target_id3_flags_unsupported");
    };
    let end = 10 + syncsafe(&b[6..10])?;
    if end > b.len() {
        return err("target_id3_extent");
    };
    let mut at = 10;
    let mut count = 0;
    while at < end {
        if b[at..end].iter().all(|v| *v == 0) {
            break;
        };
        count += 1;
        if count > 256 || at + 10 > end {
            return err("target_id3_frame_structure");
        };
        let name = &b[at..at + 4];
        if !name
            .iter()
            .all(|v| v.is_ascii_uppercase() || v.is_ascii_digit())
        {
            return err("target_id3_frame_name");
        };
        let n = if b[3] == 3 {
            u32::from_be_bytes(b[at + 4..at + 8].try_into().unwrap()) as usize
        } else {
            syncsafe(&b[at + 4..at + 8])?
        };
        if b[at + 8] != 0 || b[at + 9] != 0 {
            return err("target_id3_frame_flags_unsupported");
        };
        at += 10;
        let next = at
            .checked_add(n)
            .filter(|e| *e <= end && n > 0)
            .ok_or("target_id3_frame_extent")?;
        let payload = &b[at..next];
        let field = match name {
            b"TIT2" => Some("title"),
            b"TPE1" => Some("artist"),
            b"TALB" => Some("album"),
            _ => None,
        };
        if let Some(field) = field {
            if n > 65536 {
                return err("target_text_limit");
            };
            observe(
                f,
                if b[3] == 3 {
                    "wav_id3v2.3"
                } else {
                    "wav_id3v2.4"
                },
                field,
                text(payload)?,
                offset + at as u64,
            )?;
        }
        if name == b"APIC" {
            apic(f, payload)?
        };
        at = next;
    }
    Ok(())
}
pub fn inspect_wav(r: &mut (impl Read + Seek), len: u64) -> Result<TargetFileFacts, String> {
    inspect_wav_cancel(r, len, &mut || false)
}
fn inspect_wav_cancel(
    r: &mut (impl Read + Seek),
    len: u64,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<TargetFileFacts, String> {
    if !(12..=FILE_LIMIT).contains(&len) {
        return err("target_file_limit_or_truncated");
    };
    r.seek(SeekFrom::Start(0)).map_err(|_| "target_io")?;
    let prefix = read(r, 12)?;
    if &prefix[..4] != b"RIFF" || &prefix[8..12] != b"WAVE" {
        return err("target_format_unsupported");
    };
    if u64::from(le32(&prefix, 4)) + 8 != len {
        return err("target_riff_length");
    };
    let mut f = TargetFileFacts {
        track_id: String::new(),
        snapshot_path: String::new(),
        path: String::new(),
        file_identity: String::new(),
        len,
        modified_unix_nanos: String::new(),
        full_sha256: String::new(),
        bytes_hashed: 0,
        hash_scope: "unhashed_parser_observation".into(),
        container: "wav_pcm".into(),
        channels: 0,
        sample_rate: 0,
        bits_per_sample: 0,
        sample_frames: 0,
        duration_us: 0,
        metadata_bytes_read: 0,
        chunk_count: 0,
        metadata: Metadata::default(),
        observations: vec![],
        artworks: vec![],
        conflicts: vec![],
        reasons: vec![],
        snapshot_anchor: String::new(),
        current_db_verified: false,
        audio_decoded: false,
    };
    let mut at = 12;
    let mut format = None;
    let mut data = 0u64;
    let mut data_seen = false;
    while at < len {
        if cancelled() {
            return err("cancelled");
        };
        f.chunk_count += 1;
        if f.chunk_count > 256 || len - at < 8 {
            return err("target_chunk_limit_or_truncated");
        };
        r.seek(SeekFrom::Start(at)).map_err(|_| "target_io")?;
        let h = read(r, 8)?;
        let n = u64::from(le32(&h, 4));
        let start = at + 8;
        let end = start
            .checked_add(n)
            .and_then(|e| e.checked_add(n & 1))
            .filter(|e| *e <= len)
            .ok_or("target_chunk_extent")?;
        match &h[..4] {
            b"data" => {
                data = data.checked_add(n).ok_or("target_data_overflow")?;
                data_seen = true;
            }
            b"fmt " | b"LIST" | b"id3 " | b"ID3 " => {
                f.metadata_bytes_read += n;
                if f.metadata_bytes_read > META_LIMIT {
                    return err("target_metadata_limit");
                };
                let b = read(r, n as usize)?;
                match &h[..4] {
                    b"fmt " => {
                        if b.len() < 16 || b.len() > 512 {
                            return err("target_fmt_structure");
                        };
                        let tag = le16(&b, 0);
                        if tag != 1 {
                            return err("target_pcm_format_unsupported");
                        };
                        let channels = le16(&b, 2);
                        let rate = le32(&b, 4);
                        let byte_rate = le32(&b, 8);
                        let align = le16(&b, 12);
                        let bits = le16(&b, 14);
                        if !(1..=32).contains(&channels)
                            || !(8000..=384000).contains(&rate)
                            || !matches!(bits, 8 | 16 | 24 | 32)
                            || u32::from(align) != u32::from(channels) * u32::from(bits) / 8
                            || byte_rate != rate * u32::from(align)
                        {
                            return err("target_fmt_values");
                        };
                        let next = (channels, rate, bits, align);
                        if format.is_some_and(|old| old != next) {
                            return err("target_fmt_conflict");
                        };
                        format = Some(next);
                    }
                    b"LIST" => info(&mut f, &b, start)?,
                    _ => id3(&mut f, &b, start)?,
                }
            }
            _ => (),
        }
        at = end;
    }
    let (channels, rate, bits, align) = format.ok_or("target_missing_fmt")?;
    if !data_seen || data == 0 || !data.is_multiple_of(u64::from(align)) {
        return err("target_data_structure");
    };
    f.channels = channels;
    f.sample_rate = rate;
    f.bits_per_sample = bits;
    f.sample_frames = data / u64::from(align);
    f.duration_us = f
        .sample_frames
        .checked_mul(1_000_000)
        .ok_or("target_duration_overflow")?
        / u64::from(rate);
    f.metadata.duration_ms = Some(f.duration_us / 1000);
    f.reasons
        .push("duration_from_pcm_fmt_data_support_only".into());
    f.reasons.push("file_tags_not_current_db_fields".into());
    f.reasons
        .push("target_stable_ids_and_version_unknown".into());
    if f.metadata.title.is_none() || f.metadata.artists.is_empty() {
        f.reasons.push("target_identity_tags_missing".into())
    };
    Ok(f)
}
pub fn probe_targets(
    tracks: &[ExistingTrack],
    q: &TargetProbeRequest,
) -> Result<Vec<TargetFileFacts>, String> {
    use crate::source_index::{file_identity, local_absolute, read_lease};
    if q.schema != "mixtape.target-probe-request.v1"
        || q.roots.is_empty()
        || q.roots.len() > 32
        || q.max_files == 0
        || q.max_files > 10000
        || q.entries.len() > q.max_files
        || q.max_file_bytes == 0
        || q.max_file_bytes > FILE_LIMIT
        || q.page_size == 0
        || q.page_size > 1000
        || !q.full_file_hash_opt_in
    {
        return err("target_request_unsupported");
    };
    let canonical = |p: &str| -> Result<std::path::PathBuf, String> {
        let p = local_absolute(Path::new(p))?;
        fs::canonicalize(p).map_err(|_| "target_path_io".into())
    };
    let roots = q
        .roots
        .iter()
        .map(|p| canonical(p))
        .collect::<Result<Vec<_>, _>>()?;
    let cancel = q
        .cancel_file
        .as_ref()
        .map(|p| local_absolute(Path::new(p)))
        .transpose()?;
    let mut cancelled = || cancel.as_ref().is_some_and(|p| p.exists());
    let mut seen = std::collections::HashSet::new();
    let mut results = vec![];
    let mut total = 0usize;
    for page in q.entries.chunks(q.page_size) {
        for e in page {
            if cancelled() {
                return err("cancelled");
            };
            let path = canonical(&e.path)?;
            if !roots.iter().any(|r| path.starts_with(r)) {
                return err("target_outside_explicit_roots");
            };
            if !seen.insert((e.track_id.clone(), path.clone())) {
                return err("target_duplicate_request");
            };
            let matching = tracks
                .iter()
                .filter(|t| {
                    t.track_id == e.track_id && canonical(&t.path).ok().as_ref() == Some(&path)
                })
                .collect::<Vec<_>>();
            if matching.len() != 1 || matching[0].service_id != 0 {
                return err("target_snapshot_binding_conflict");
            };
            let track = matching[0];
            if track.file_sha256.is_none() && track.file_identity.is_none() {
                return err("target_snapshot_anchor_missing");
            };
            if track
                .file_sha256
                .as_ref()
                .is_some_and(|h| !crate::plan::is_hash(h))
            {
                return err("target_snapshot_anchor_invalid");
            };
            let mut file = read_lease(Path::new(&e.path))?;
            let before = file.metadata().map_err(|_| "target_metadata_io")?;
            if !before.is_file() || before.len() > q.max_file_bytes {
                return err("target_file_limit");
            };
            let identity = file_identity(&file)?;
            let mut facts = inspect_wav_cancel(&mut file, before.len(), &mut cancelled)?;
            file.seek(SeekFrom::Start(0)).map_err(|_| "target_io")?;
            let mut hash = Sha256::new();
            let mut buffer = [0u8; 65536];
            let mut count = 0u64;
            loop {
                if cancelled() {
                    return err("cancelled");
                };
                let n = file.read(&mut buffer).map_err(|_| "target_io")?;
                if n == 0 {
                    break;
                };
                count += n as u64;
                if count > before.len() {
                    return err("target_changed");
                };
                hash.update(&buffer[..n]);
            }
            let after = file.metadata().map_err(|_| "target_metadata_io")?;
            if count != before.len()
                || before.len() != after.len()
                || before.modified().ok() != after.modified().ok()
                || file_identity(&file)? != identity
            {
                return err("target_changed");
            };
            let sha = format!("{:x}", hash.finalize());
            if track.file_sha256.as_ref().is_some_and(|h| h != &sha)
                || track
                    .file_identity
                    .as_ref()
                    .is_some_and(|id| id != &identity)
            {
                return err("target_snapshot_anchor_conflict");
            };
            facts.track_id = e.track_id.clone();
            facts.snapshot_path = track.path.clone();
            facts.path = path.to_string_lossy().trim_start_matches("\\\\?\\").into();
            facts.file_identity = identity;
            facts.full_sha256 = sha;
            facts.bytes_hashed = count;
            facts.hash_scope = "full_target_raw_file".into();
            facts.modified_unix_nanos = before
                .modified()
                .map_err(|_| "target_metadata_io")?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| "target_timestamp")?
                .as_nanos()
                .to_string();
            facts.snapshot_anchor = if track.file_sha256.is_some() {
                "historical_snapshot_full_sha_assertion_matches_live_file"
            } else {
                "snapshot_file_id_assertion_matches_live_file"
            }
            .into();
            total += serde_json::to_vec(&facts).unwrap().len();
            if total > 128 * 1024 * 1024 {
                return err("target_aggregate_limit");
            };
            results.push(facts);
        }
    }
    Ok(results)
}
