use crate::error;
use huaidj_job_core::{ErrorCode, JobError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamFacts {
    pub index: u32,
    pub codec: String,
    pub compression: String,
    pub sample_rate_hz: Option<u32>,
    pub channels: Option<u32>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioFacts {
    pub container: String,
    pub streams: Vec<StreamFacts>,
    pub declared_seconds: Option<f64>,
    pub source_authenticity: String,
}
pub(crate) fn expected_decode_duration(facts: &AudioFacts, structure: Option<&Value>) -> Option<f64> {
    // MP3 carries no container timeline: `format.duration` is a bitrate estimate
    // unless the first frame has a Xing/Info/VBRI frame count, so it may only be a
    // reference. The completed frame clock decides (see
    // `mp3_decode_duration_reference`), which is why there is no probe anchor here.
    if facts.container == "mp3" { return None; }
    if facts.container != "aac" { return facts.declared_seconds; }
    let v = structure?;
    let frames = v["frames"].as_u64().filter(|n| *n > 0 && *n <= 2_000_000)?;
    let rate = v["sample_rate_hz"].as_u64().filter(|n| matches!(*n, 44100 | 48000))?;
    if v["kind"] != "adts" || v["status"] != "passed" || v["samples_per_frame"] != 1024
        || facts.streams.len() != 1 || facts.streams[0].sample_rate_hz != Some(rate as u32) { return None; }
    Some(frames as f64 * 1024.0 / rate as f64)
}
/// Duration a completed MP3 frame scan can stand behind, plus the basis for evidence.
///
/// `probe_seconds` is ffprobe's `format.duration`, which for MP3 is a bitrate
/// estimate unless a Xing/Info/VBRI header declares a frame count. An estimate of a
/// VBR file whose first frame is quiet can be twice the decoded duration, so it must
/// never declare truncation on its own. The frame clock (sum of the counted frame
/// clocks, see `duration_scope` in `mp3-frames`) is measured from the frames that are
/// actually present and is the reference a header-less MP3 is judged against.
pub(crate) fn mp3_decode_duration_reference(
    probe_seconds: Option<f64>,
    frame_clock_seconds: f64,
    header_frame_count_timeline: bool,
) -> (f64, &'static str) {
    if header_frame_count_timeline {
        // A declared frame count and the counted frames are both real timelines, so
        // the longer one wins: a Xing header that a cutter did not update still
        // declares the original length, which is how a truncated MP3 stays visible.
        (
            probe_seconds.unwrap_or(frame_clock_seconds).max(frame_clock_seconds),
            "mp3_xing_info_vbri_frame_count_timeline",
        )
    } else {
        (frame_clock_seconds, "mp3_complete_frame_clock")
    }
}
/// Only a real timeline may call a decode truncated: 1% or half a second of slack.
pub(crate) fn shorter_than_declared(actual: f64, declared: f64) -> bool {
    actual + (declared * 0.01).max(0.5) < declared
}
#[cfg(test)]
mod duration_regression {
    use super::*;
    #[test]
    fn adts_duration_uses_complete_frames_instead_of_bitrate_estimate() {
        let facts=AudioFacts{container:"aac".into(),streams:vec![StreamFacts{index:0,codec:"aac".into(),compression:"lossy_family".into(),sample_rate_hz:Some(44100),channels:Some(2)}],declared_seconds:Some(291.750991),source_authenticity:"unknown".into()};
        let structure=serde_json::json!({"kind":"adts","status":"passed","frames":11076,"samples_per_frame":1024,"sample_rate_hz":44100});
        let expected=expected_decode_duration(&facts,Some(&structure)).unwrap();
        assert!((expected-257.184217687).abs()<0.000001);
        let mut other = facts.clone();other.container="m4a".into();
        assert_eq!(expected_decode_duration(&other,Some(&structure)),Some(291.750991));
        // MP3 has no container timeline: its probe duration is only a reference.
        let mut mp3 = facts.clone();mp3.container="mp3".into();
        assert_eq!(expected_decode_duration(&mp3,Some(&structure)),None);
    }
    /// Real ffprobe 9.0 numbers for an encoded VBR MP3 whose first frame is 2 s of
    /// silence followed by loud noise: `format.duration` is the bitrate estimate
    /// 122.688250 s while the decoded audio and the frame clock are 60.029388 s.
    #[test]
    fn vbr_mp3_bitrate_estimate_is_never_a_truncation_claim() {
        let (declared, basis) = mp3_decode_duration_reference(Some(122.688250), 60.029388, false);
        assert_eq!(basis, "mp3_complete_frame_clock");
        assert!((declared - 60.029388).abs() < 0.000001);
        assert!(
            !shorter_than_declared(60.029388, declared),
            "the old 1%+0.5 s rule against the estimate reported 60.03 s as truncated"
        );
        // The old rule, kept here as the regression's negative control.
        assert!(shorter_than_declared(60.029388, 122.688250));
    }
    #[test]
    fn unchanged_xing_frame_count_still_declares_truncation() {
        // A 60 s VBR MP3 with a Xing header, cut back to 20 s of frames at a frame
        // boundary: ffprobe keeps the header's 60 s, the frame clock and the decode
        // are 20 s.
        let (declared, basis) = mp3_decode_duration_reference(Some(60.0), 20.0, true);
        assert_eq!(basis, "mp3_xing_info_vbri_frame_count_timeline");
        assert!((declared - 60.0).abs() < 0.000001);
        assert!(shorter_than_declared(20.0, declared), "a real cut must stay visible");
    }
    #[test]
    fn a_header_with_fewer_frames_than_the_file_never_fabricates_truncation() {
        let (declared, basis) = mp3_decode_duration_reference(Some(30.0), 60.0, true);
        assert_eq!(basis, "mp3_xing_info_vbri_frame_count_timeline");
        assert!((declared - 60.0).abs() < 0.000001);
        assert!(!shorter_than_declared(60.0, declared));
    }
}
fn compression(codec: &str) -> &'static str {
    match codec {
        "flac" | "ape" | "alac" | "wmalossless" | "pcm_s8" | "pcm_u8" | "pcm_s16le" | "pcm_s16be" | "pcm_s24le" | "pcm_s24be"
        | "pcm_s32le" | "pcm_s32be" | "pcm_f32le" | "pcm_f32be" | "pcm_f64le" | "pcm_f64be" => {
            "lossless_family"
        }
        "mp3" | "mp2" | "aac" | "opus" | "vorbis" | "wmav1" | "wmav2" | "wmapro" | "wmavoice" | "pcm_mulaw" | "pcm_alaw" => "lossy_family",
        c if c.starts_with("adpcm_") => "lossy_family",
        "wavpack" => "lossless_or_hybrid_family",
        _ => "unknown",
    }
}
pub fn container_consistency(ext: &str, container: &str, codec: &str) -> &'static str {
    let ext = ext.to_ascii_lowercase();
    let expected = match ext.as_str() {
        "wav" | "wave" => "wav",
        "flac" => "flac",
        "mp3" => "mp3",
        "aac" => "aac",
        "m4a" | "mp4" => "m4a",
        "aif" | "aiff" | "aifc" => "aiff",
        "ogg" | "opus" => "ogg",
        "wma" | "asf" => "asf",
        "wv" => "wv",
        "caf" => "caf",
        "ape" => "ape",
        _ => return "unchecked",
    };
    if !container.split(',').any(|s| s == expected) {
        return "extension_mismatch";
    }
    match compression(codec) {
        "lossy_family" if matches!(expected, "wav" | "flac" | "aiff") => "lossy_codec_in_lossless_container",
        "lossy_family" => "lossy_codec_in_native_container",
        "lossless_family" => "consistent",
        _ => "unchecked",
    }
}
pub fn probe_facts(bytes: &[u8]) -> Result<AudioFacts, JobError> {
    if bytes.len() > 1024 * 1024 {
        return Err(error(ErrorCode::LimitExceeded, "probe output exceeds 1MiB"));
    }
    let v: Value = serde_json::from_slice(bytes)
        .map_err(|_| error(ErrorCode::IntegrityFailure, "probe returned malformed JSON"))?;
    let container = v["format"]["format_name"]
        .as_str()
        .filter(|s| {
            crate::support::CONTAINERS.contains(s) || s.split(',').any(|n| n == "mov")
        })
        .ok_or_else(|| {
            error(
                ErrorCode::IntegrityFailure,
                "actual container unsupported or unavailable",
            )
        })?
        .to_owned();
    let container = if container.split(',').any(|n| n == "mov") {
        "m4a".to_owned()
    } else {
        container
    };
    if !crate::support::CONTAINERS.contains(&container.as_str()) {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "actual container not advertised by scanner",
        ));
    }
    let raw = v["streams"]
        .as_array()
        .ok_or_else(|| error(ErrorCode::IntegrityFailure, "probe streams unavailable"))?;
    if raw.len() > 32 {
        return Err(error(
            ErrorCode::LimitExceeded,
            "more than 32 streams is unsupported",
        ));
    }
    if matches!(container.as_str(), "aac" | "m4a") {
        let audio: Vec<_> = raw.iter().filter(|s| s["codec_type"] == "audio").collect();
        if audio.len() != 1
            || audio[0]["codec_name"] != crate::support::AAC_CODEC
            || audio[0]["profile"] != crate::support::AAC_PROFILE
            || !audio[0]["sample_rate"]
                .as_str()
                .is_some_and(|rate| crate::support::AAC_SAMPLE_RATES.contains(&rate))
            || !audio[0]["channels"]
                .as_u64()
                .is_some_and(|channels| crate::support::AAC_CHANNELS.contains(&channels))
            || raw.iter().any(|s| {
                s["codec_type"] != "audio"
                    && !(s["codec_type"] == "video" && s["disposition"]["attached_pic"] == 1)
            })
        {
            return Err(error(
                ErrorCode::Unknown,
                "unsupported AAC/M4A form: require one AAC-LC 44100/48000 Hz mono/stereo track and optional attached artwork",
            ));
        }
    }
    let mut streams = Vec::new();
    for s in raw.iter().filter(|s| s["codec_type"] == "audio") {
        let codec = s["codec_name"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            })
            .ok_or_else(|| {
                error(
                    ErrorCode::IntegrityFailure,
                    "actual audio codec unavailable",
                )
            })?
            .to_owned();
        let index = s["index"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| {
                error(
                    ErrorCode::IntegrityFailure,
                    "audio stream index unavailable",
                )
            })?;
        if streams.iter().any(|s: &StreamFacts| s.index == index) {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "duplicate audio stream index",
            ));
        }
        let sample_rate_hz = s["sample_rate"]
            .as_str()
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| *n > 0 && *n <= 768000);
        let channels = s["channels"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0 && *n <= 64);
        streams.push(StreamFacts {
            index,
            compression: compression(&codec).into(),
            codec,
            sample_rate_hz,
            channels,
        });
    }
    if streams.is_empty() {
        return Err(error(ErrorCode::IntegrityFailure, "no audio streams found"));
    }
    let declared_seconds = v["format"]["duration"]
        .as_str()
        .and_then(|n| n.parse::<f64>().ok())
        .filter(|n| n.is_finite() && *n >= 0.0);
    Ok(AudioFacts {
        container,
        streams,
        declared_seconds,
        source_authenticity: "unknown".into(),
    })
}
/// Checks RIFF/WAVE chunk boundaries, not encoding or original duration.
pub fn riff_integrity<R: Read + Seek>(r: &mut R, size: u64) -> Result<&'static str, JobError> {
    r.seek(SeekFrom::Start(0))
        .map_err(|_| error(ErrorCode::Io, "cannot seek source header"))?;
    if size < 12 {
        return Ok("not_riff");
    }
    let mut header = [0; 12];
    r.read_exact(&mut header)
        .map_err(|_| error(ErrorCode::Io, "cannot read source header"))?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return Ok("not_riff");
    }
    let end = 8 + u64::from(u32::from_le_bytes(
        header[4..8].try_into().expect("fixed slice"),
    ));
    if end < 12 || end > size {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "RIFF declared length exceeds supplied bytes",
        ));
    }
    let mut offset = 12;
    for _ in 0..8192 {
        if offset == end {
            return Ok("bounded_riff_lengths");
        }
        if end - offset < 8 {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "incomplete RIFF chunk header",
            ));
        }
        r.seek(SeekFrom::Start(offset))
            .map_err(|_| error(ErrorCode::Io, "cannot seek RIFF chunk"))?;
        let mut chunk = [0; 8];
        r.read_exact(&mut chunk)
            .map_err(|_| error(ErrorCode::Io, "cannot read RIFF chunk"))?;
        let len = u64::from(u32::from_le_bytes(
            chunk[4..].try_into().expect("fixed slice"),
        ));
        offset = offset + 8 + len + (len % 2);
        if offset > end {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "RIFF chunk exceeds declared container boundary",
            ));
        }
    }
    Err(error(
        ErrorCode::LimitExceeded,
        "RIFF has more than 8192 chunks",
    ))
}
