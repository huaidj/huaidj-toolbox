use crate::error;
use huaidj_job_core::{ErrorCode, JobError};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io::{Read, Seek, SeekFrom},
};
#[derive(Debug, Clone, Copy)]
pub struct ScanPolicy {
    pub max_frames: u64,
    pub max_scan_bytes: u64,
}
impl Default for ScanPolicy {
    fn default() -> Self {
        Self {
            max_frames: 3_000_000,
            max_scan_bytes: 16 * 1024 * 1024 * 1024,
        }
    }
}
impl ScanPolicy {
    pub fn validate(self) -> Result<(), JobError> {
        if !(1..=3_000_000).contains(&self.max_frames)
            || !(1..=16 * 1024 * 1024 * 1024).contains(&self.max_scan_bytes)
        {
            Err(error(
                ErrorCode::InvalidRequest,
                "frame policy outside supported limits",
            ))
        } else {
            Ok(())
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Mp3Header {
    pub version: u32,
    pub sample_rate_hz: u32,
    pub bitrate_kbps: u32,
    pub frame_bytes: u32,
    pub samples: u32,
    pub channels: u32,
    pub has_crc: bool,
}
pub fn parse_header(b: &[u8; 4]) -> Option<Mp3Header> {
    if b[0] != 255 || b[1] & 224 != 224 {
        return None;
    }
    let v = (b[1] >> 3) & 3;
    let layer = (b[1] >> 1) & 3;
    let rate = (b[2] >> 2) & 3;
    let bitrate = (b[2] >> 4) as usize;
    if v == 1 || layer != 1 || rate == 3 || bitrate == 0 || bitrate == 15 {
        return None;
    }
    let version = match v {
        3 => 1,
        2 => 2,
        _ => 25,
    };
    let sample_rate_hz = [44100, 48000, 32000][rate as usize]
        / match version {
            1 => 1,
            2 => 2,
            _ => 4,
        };
    let bitrate_kbps = if version == 1 {
        [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ][bitrate]
    } else {
        [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160][bitrate]
    };
    let frame_bytes = (if version == 1 { 144 } else { 72 }) * bitrate_kbps * 1000 / sample_rate_hz
        + u32::from((b[2] >> 1) & 1);
    if !(24..=8192).contains(&frame_bytes) {
        return None;
    }
    Some(Mp3Header {
        version,
        sample_rate_hz,
        bitrate_kbps,
        frame_bytes,
        samples: if version == 1 { 1152 } else { 576 },
        channels: if b[3] >> 6 == 3 { 1 } else { 2 },
        has_crc: b[1] & 1 == 0,
    })
}
#[derive(Debug, Serialize)]
pub struct FrameIssue {
    pub kind: String,
    pub offset: u64,
    pub declared_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
}
#[derive(Debug, Serialize)]
pub struct FrameStats {
    pub frame_count: u64,
    pub sampled_frames: u64,
    pub full_frame_scan: bool,
    pub frame_integrity: String,
    pub limit_reason: Option<String>,
    pub bitrate_histogram: BTreeMap<u32, u64>,
    pub average_bitrate_kbps: f64,
    pub mode_bitrate_kbps: u32,
    pub min_bitrate_kbps: u32,
    pub max_bitrate_kbps: u32,
    pub first_frame_bitrate_kbps: u32,
    pub bitrate_mode: String,
    pub observed_bitrate_pattern: String,
    pub vbr_header_kind: Option<String>,
    pub lame_tag: Option<String>,
    pub estimated_duration_seconds: f64,
    pub duration_scope: String,
    pub audio_start: u64,
    pub audio_end: u64,
    pub bytes_traversed: u64,
    pub skipped_bytes: u64,
    pub format_changes: u64,
    pub policy_max_frames: u64,
    pub policy_max_scan_bytes: u64,
    pub issues: Vec<FrameIssue>,
    pub source_authenticity: String,
    pub decode_integrity: String,
    pub crc_validation: String,
}
fn ioe(_: std::io::Error) -> JobError {
    error(ErrorCode::Io, "frame input seek/read failed")
}
fn at<R: Read + Seek>(r: &mut R, offset: u64, b: &mut [u8]) -> Result<(), JobError> {
    r.seek(SeekFrom::Start(offset)).map_err(ioe)?;
    r.read_exact(b).map_err(ioe)
}
struct Window<'a, R> {
    r: &'a mut R,
    buffer: Vec<u8>,
    start: u64,
    end: u64,
}
impl<'a, R: Read + Seek> Window<'a, R> {
    fn new(r: &'a mut R, end: u64) -> Self {
        Self {
            r,
            buffer: vec![],
            start: 0,
            end,
        }
    }
    fn bytes(&mut self, offset: u64, len: usize) -> Result<&[u8], JobError> {
        if offset + len as u64 > self.end {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "requested frame bytes exceed scan range",
            ));
        }
        if offset < self.start || offset + len as u64 > self.start + self.buffer.len() as u64 {
            self.start = offset;
            self.buffer
                .resize((self.end - offset).min(65536) as usize, 0);
            at(self.r, offset, &mut self.buffer)?;
        }
        let begin = (offset - self.start) as usize;
        Ok(&self.buffer[begin..begin + len])
    }
}
fn vbr(frame: &[u8], h: Mp3Header) -> (Option<String>, Option<String>) {
    let side = if h.version == 1 {
        if h.channels == 1 { 17 } else { 32 }
    } else if h.channels == 1 {
        9
    } else {
        17
    };
    let offset = 4 + usize::from(h.has_crc) * 2 + side;
    let kind = match frame.get(offset..offset + 4) {
        Some(b"Xing") => Some("Xing".to_owned()),
        Some(b"Info") => Some("Info".to_owned()),
        _ => {
            if frame.get(36..40) == Some(b"VBRI") {
                Some("VBRI".to_owned())
            } else {
                None
            }
        }
    };
    let mut tag = None;
    if matches!(kind.as_deref(), Some("Xing" | "Info")) {
        let end = frame.len().min(offset + 200);
        for i in offset + 8..end.saturating_sub(8) {
            if frame.get(i..i + 4) == Some(b"LAME") {
                let text: &[u8] = &frame[i..(i + 13).min(end)];
                let text: Vec<u8> = text
                    .iter()
                    .copied()
                    .take_while(|c| c.is_ascii_alphanumeric() || b". ".contains(c))
                    .collect();
                if text.len() >= 8 {
                    tag = Some(String::from_utf8_lossy(&text).trim().to_owned())
                }
                break;
            }
        }
    }
    (kind, tag)
}
/// Offset at which the MPEG audio region ends, after stripping known trailing
/// tag blocks. A trailing APEv2 / Lyrics3 / ID3v1(+) block is legal payload:
/// counting its bytes as a frame discontinuity made healthy files report
/// `frame_integrity = "failed"` and turned them into scanner failures.
fn audio_end<R: Read + Seek>(reader: &mut R, size: u64) -> Result<u64, JobError> {
    let mut end = size;
    for _ in 0..8 {
        let mut trimmed = end;
        // ID3v1 and the optional 227-byte ID3v1 extended ("TAG+") block.
        if trimmed >= 128 {
            let mut tag = [0u8; 3];
            at(reader, trimmed - 128, &mut tag)?;
            if &tag == b"TAG" {
                trimmed -= 128;
                if trimmed >= 227 {
                    let mut ext = [0u8; 4];
                    at(reader, trimmed - 227, &mut ext)?;
                    if &ext == b"TAG+" {
                        trimmed -= 227;
                    }
                }
            }
        }
        // APEv2: 32-byte footer, optional 32-byte header; `size` excludes the header.
        if trimmed >= 32 {
            let mut footer = [0u8; 32];
            at(reader, trimmed - 32, &mut footer)?;
            if &footer[..8] == b"APETAGEX" {
                let declared = u64::from(u32::from_le_bytes([
                    footer[12], footer[13], footer[14], footer[15],
                ]));
                if declared >= 32 && declared <= trimmed {
                    let header = if trimmed - declared >= 32 {
                        let mut head = [0u8; 32];
                        at(reader, trimmed - declared - 32, &mut head)?;
                        &head[..8] == b"APETAGEX"
                    } else {
                        false
                    };
                    trimmed -= declared + if header { 32 } else { 0 };
                }
            }
        }
        // Lyrics3v2 ("LYRICS200" + six ASCII digits) and Lyrics3v1 ("LYRICSEND").
        if trimmed >= 15 {
            let mut tail = [0u8; 9];
            at(reader, trimmed - 9, &mut tail)?;
            if &tail == b"LYRICS200" {
                let mut digits = [0u8; 6];
                at(reader, trimmed - 15, &mut digits)?;
                if digits.iter().all(u8::is_ascii_digit) {
                    if let Ok(n) = std::str::from_utf8(&digits)
                        .unwrap_or("")
                        .parse::<u64>()
                    {
                        if n + 15 <= trimmed {
                            trimmed -= n + 15;
                        }
                    }
                }
            } else if &tail == b"LYRICSEND" {
                let lo = trimmed.saturating_sub(512 * 1024);
                let mut buf = vec![0u8; (trimmed - lo) as usize];
                at(reader, lo, &mut buf)?;
                if let Some(pos) = buf.windows(11).rposition(|w| w == b"LYRICSBEGIN") {
                    trimmed = lo + pos as u64;
                }
            }
        }
        if trimmed == end {
            break;
        }
        end = trimmed;
    }
    Ok(end)
}
pub fn analyze<R: Read + Seek, F: FnMut() -> bool>(
    reader: &mut R,
    size: u64,
    policy: ScanPolicy,
    mut cancel: F,
) -> Result<FrameStats, JobError> {
    policy.validate()?;
    if cancel() {
        return Err(error(
            ErrorCode::Cancelled,
            "cancelled before frame traversal",
        ));
    }
    if size < 4 {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "no complete MPEG header available",
        ));
    }
    let mut first = [0; 10];
    let amount = size.min(10) as usize;
    at(reader, 0, &mut first[..amount])?;
    if first[..4] == *b"fLaC" || first[..4] == *b"RIFF" || first[..4] == *b"RF64" {
        return Err(error(
            ErrorCode::Unknown,
            "raw MP3 frame slice does not extract other containers",
        ));
    }
    let mut start = 0;
    if first[..3] == *b"ID3" {
        let reserved_flags = match first[3] {
            2 => 0x3f,
            3 => 0x1f,
            4 => 0x0f,
            _ => 0xff,
        };
        if size < 10
            || !matches!(first[3], 2..=4)
            || first[4] == 255
            || first[5] & reserved_flags != 0
            || first[6..10].iter().any(|c| *c >= 128)
        {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "malformed or unsupported ID3v2 header",
            ));
        }
        let tag = (u64::from(first[6]) << 21)
            | (u64::from(first[7]) << 14)
            | (u64::from(first[8]) << 7)
            | u64::from(first[9]);
        start = 10 + tag + if first[5] & 16 != 0 { 10 } else { 0 };
        if start > size {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "ID3v2 declared length exceeds supplied bytes",
            ));
        }
        if first[5] & 16 != 0 {
            let mut footer = [0; 10];
            at(reader, 10 + tag, &mut footer)?;
            if footer[..3] != *b"3DI" || footer[3..] != first[3..] {
                return Err(error(
                    ErrorCode::IntegrityFailure,
                    "ID3v2 footer does not match the header",
                ));
            }
        }
    }
    let end = audio_end(reader, size)?;
    if start >= end {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "tags leave no MPEG audio bytes",
        ));
    }
    let scan_end = end.min(start.saturating_add(policy.max_scan_bytes));
    let mut w = Window::new(reader, scan_end);
    let mut pos = start;
    let mut count = 0;
    let mut total = 0;
    let mut duration = 0.0;
    let mut hist = BTreeMap::<u32, u64>::new();
    let mut issues = Vec::new();
    let mut skipped = 0;
    let mut limit = None;
    let mut first_bitrate = 0;
    let mut vbr_kind = None;
    let mut lame = None;
    let mut previous = None;
    let mut changes = 0;
    while pos < end {
        if cancel() {
            return Err(error(
                ErrorCode::Cancelled,
                "cancelled during frame traversal",
            ));
        }
        if count == policy.max_frames {
            limit = Some("max_frames".into());
            break;
        }
        if pos >= scan_end || scan_end - pos < 4 {
            if scan_end < end {
                limit = Some("max_scan_bytes".into())
            } else {
                issues.push(FrameIssue {
                    kind: "unparsed_tail".into(),
                    offset: pos,
                    declared_bytes: None,
                    available_bytes: Some(end - pos),
                })
            }
            break;
        }
        let raw: [u8; 4] = w.bytes(pos, 4)?.try_into().expect("fixed header");
        let h = match parse_header(&raw) {
            Some(h) => h,
            None => {
                if raw[0] == 255
                    && raw[1] & 224 == 224
                    && raw[1] >> 3 & 3 != 1
                    && raw[1] >> 1 & 3 == 1
                    && raw[2] >> 4 == 0
                {
                    return Err(error(
                        ErrorCode::Unknown,
                        "free-format MP3 frame boundaries are unsupported",
                    ));
                }
                let gap_start = pos;
                let max_resync = scan_end.min(pos.saturating_add(1024 * 1024));
                pos += 1;
                let mut found = false;
                while pos + 4 <= max_resync {
                    if pos % 256 == 0 && cancel() {
                        return Err(error(
                            ErrorCode::Cancelled,
                            "cancelled during frame resynchronization",
                        ));
                    }
                    let b: [u8; 4] = w.bytes(pos, 4)?.try_into().expect("fixed header");
                    if parse_header(&b).is_some() {
                        found = true;
                        break;
                    }
                    pos += 1;
                }
                skipped += pos - gap_start;
                issues.push(FrameIssue {
                    kind: "resync_gap".into(),
                    offset: gap_start,
                    declared_bytes: None,
                    available_bytes: Some(pos - gap_start),
                });
                if issues.len() > 64 {
                    return Err(error(
                        ErrorCode::LimitExceeded,
                        "too many frame discontinuities",
                    ));
                }
                if !found {
                    if max_resync < scan_end {
                        limit = Some("resync_limit".into())
                    } else if scan_end < end {
                        limit = Some("max_scan_bytes".into())
                    }
                    break;
                }
                continue;
            }
        };
        let len = u64::from(h.frame_bytes);
        if len > end - pos {
            issues.push(FrameIssue {
                kind: "truncated_frame".into(),
                offset: pos,
                declared_bytes: Some(len),
                available_bytes: Some(end - pos),
            });
            break;
        }
        if len > scan_end - pos {
            limit = Some("max_scan_bytes".into());
            break;
        }
        if count == 0 {
            first_bitrate = h.bitrate_kbps;
            let tags = vbr(w.bytes(pos, len as usize)?, h);
            vbr_kind = tags.0;
            lame = tags.1;
        }
        let format = (h.version, h.sample_rate_hz, h.channels);
        if previous.is_some_and(|p| p != format) {
            changes += 1
        }
        previous = Some(format);
        *hist.entry(h.bitrate_kbps).or_default() += 1;
        total += len;
        duration += f64::from(h.samples) / f64::from(h.sample_rate_hz);
        count += 1;
        pos += len;
    }
    if count == 0 && limit.is_none() {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "no complete MPEG LayerIII frames observed",
        ));
    }
    let average = if duration > 0.0 {
        total as f64 * 8.0 / duration / 1000.0
    } else {
        0.0
    };
    let mode = hist
        .iter()
        .min_by(|(a, ac), (b, bc)| {
            bc.cmp(ac)
                .then_with(|| {
                    (f64::from(**a) - average)
                        .abs()
                        .total_cmp(&(f64::from(**b) - average).abs())
                })
                .then_with(|| a.cmp(b))
        })
        .map(|(b, _)| *b)
        .unwrap_or(0);
    let pattern = if hist.is_empty() {
        "unknown"
    } else if hist.len() == 1 {
        "constant"
    } else if hist.len() <= 3
        && hist.values().copied().max().unwrap_or(0) as f64 > count as f64 * 0.9
    {
        "mostly_constant"
    } else {
        "variable"
    };
    let bitrate_mode = match vbr_kind.as_deref() {
        Some("Xing") => "VBR",
        Some("Info") => "CBR",
        _ => {
            if pattern == "unknown" {
                "unknown"
            } else if matches!(pattern, "constant" | "mostly_constant") {
                "CBR"
            } else {
                "VBR"
            }
        }
    };
    let full = pos == end && issues.is_empty() && limit.is_none();
    let integrity = if !issues.is_empty() {
        "failed"
    } else if full {
        "boundaries_complete"
    } else {
        "unknown"
    };
    Ok(FrameStats {
        frame_count: count,
        sampled_frames: count,
        full_frame_scan: full,
        frame_integrity: integrity.into(),
        limit_reason: limit,
        bitrate_histogram: hist.clone(),
        average_bitrate_kbps: average,
        mode_bitrate_kbps: mode,
        min_bitrate_kbps: hist.first_key_value().map(|(b, _)| *b).unwrap_or(0),
        max_bitrate_kbps: hist.last_key_value().map(|(b, _)| *b).unwrap_or(0),
        first_frame_bitrate_kbps: first_bitrate,
        bitrate_mode: bitrate_mode.into(),
        observed_bitrate_pattern: pattern.into(),
        vbr_header_kind: vbr_kind,
        lame_tag: lame,
        estimated_duration_seconds: duration,
        duration_scope:
            "sum_of_complete_frame_clocks_including_metadata_frame_not_trimmed_playback_duration"
                .into(),
        audio_start: start,
        audio_end: end,
        bytes_traversed: pos.saturating_sub(start),
        skipped_bytes: skipped,
        format_changes: changes,
        policy_max_frames: policy.max_frames,
        policy_max_scan_bytes: policy.max_scan_bytes,
        issues,
        source_authenticity: "unknown".into(),
        decode_integrity: "not_checked".into(),
        crc_validation: "not_checked".into(),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// MPEG1 Layer III, 128 kbps, 44.1 kHz → 417 bytes per frame.
    const FRAME_SIZE: usize = 417;

    fn frame() -> Vec<u8> {
        let mut f = vec![0u8; FRAME_SIZE];
        f[0] = 0xFF;
        f[1] = 0xFB;
        f[2] = 0x90;
        f[3] = 0x00;
        // Payload stays below 0xC0 so it can never look like a frame sync.
        for (i, b) in f[4..].iter_mut().enumerate() {
            *b = (i % 190) as u8;
        }
        f
    }
    fn stream(frames: usize) -> Vec<u8> {
        let mut v = Vec::new();
        for _ in 0..frames {
            v.extend_from_slice(&frame());
        }
        v
    }
    fn apev2(items: usize) -> Vec<u8> {
        let mut out = vec![0x41u8; items];
        let declared = (items + 32) as u32;
        let mut footer = vec![0u8; 32];
        footer[..8].copy_from_slice(b"APETAGEX");
        footer[8..12].copy_from_slice(&2000u32.to_le_bytes());
        footer[12..16].copy_from_slice(&declared.to_le_bytes());
        footer[16..20].copy_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&footer);
        out
    }
    fn scan(bytes: &[u8]) -> FrameStats {
        analyze(
            &mut Cursor::new(bytes.to_vec()),
            bytes.len() as u64,
            ScanPolicy::default(),
            || false,
        )
        .expect("synthetic stream must scan")
    }

    #[test]
    fn trailing_apev2_tag_is_not_a_frame_gap() {
        let mut bytes = stream(20);
        bytes.extend_from_slice(&apev2(100));
        let s = scan(&bytes);
        assert!(s.issues.is_empty(), "unexpected issues: {:?}", s.issues);
        assert_eq!(s.frame_integrity, "boundaries_complete");
        assert_eq!(s.frame_count, 20);
    }
    #[test]
    fn stacked_id3v1_and_apev2_tags_are_stripped_together() {
        let mut bytes = stream(12);
        bytes.extend_from_slice(&apev2(64));
        let mut id3v1 = vec![0u8; 128];
        id3v1[..3].copy_from_slice(b"TAG");
        bytes.extend_from_slice(&id3v1);
        let s = scan(&bytes);
        assert!(s.issues.is_empty(), "unexpected issues: {:?}", s.issues);
        assert_eq!(s.frame_integrity, "boundaries_complete");
    }
    #[test]
    fn lyrics3v2_block_is_stripped() {
        let mut bytes = stream(10);
        let body = vec![b'L'; 40];
        bytes.extend_from_slice(b"LYRICSBEGIN");
        bytes.extend_from_slice(&body);
        bytes.extend_from_slice(format!("{:06}", body.len() + 11).as_bytes());
        bytes.extend_from_slice(b"LYRICS200");
        let s = scan(&bytes);
        assert!(s.issues.is_empty(), "unexpected issues: {:?}", s.issues);
        assert_eq!(s.frame_integrity, "boundaries_complete");
    }
    #[test]
    fn genuine_mid_stream_hole_still_fails() {
        let mut bytes = stream(30);
        bytes.drain(10 * FRAME_SIZE..10 * FRAME_SIZE + 300);
        let s = scan(&bytes);
        assert_eq!(s.frame_integrity, "failed");
        assert!(!s.issues.is_empty());
    }
}
