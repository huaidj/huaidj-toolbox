//! Bounded ordinary-audio adapter around the captured v45 modules.
//! Rust NCM unpack and ordinary audio conversion; no database, fetch or library writes.
use crate::{
    conversion_artwork as art, conversion_cancel as cancel, conversion_execute as execute,
    conversion_plan as policy, conversion_probe as probe, cover_sync as guard, metadata, trace,
    Preset,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub backend: String,
    pub preset: Preset,
    pub sample_rate: Option<u32>,
    pub cover_policy: String,
    pub analyze_quality: bool,
    pub device: Option<policy::Device>,
    /// Explicit local key material wins; for Kugou KGM v5 / KGG / KGMA / VPR-v5 the
    /// decoder may fall back to a bounded whitelist discovery of the local client
    /// key database. Account credentials and client stores are never read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_database: Option<PathBuf>,
}
impl Options {
    pub fn validate(&self) -> Result<()> {
        for path in [&self.key_file, &self.key_database].into_iter().flatten() {
            huaidj_identity_cover::source_index::local_absolute(path).map_err(|e|anyhow::anyhow!(e))?;
        }
        ensure!(self.backend == "native_shared", "unsupported_backend");
        ensure!(
            matches!(
                self.preset,
                Preset::Original
                    | Preset::Wav16
                    | Preset::Wav24
                    | Preset::Flac
                    | Preset::Mp3
                    | Preset::M4a
                    | Preset::Aac
                    | Preset::Aiff16
                    | Preset::Ogg
                    | Preset::Opus
                    | Preset::Wma
                    | Preset::Wavpack
                    | Preset::Caf
            ),
            "unsupported_native_preset"
        );
        ensure!(
            matches!(self.sample_rate, None | Some(44100 | 48000 | 88200 | 96000)),
            "unsupported_native_rate"
        );
        policy::validate_manual_rate(self.preset, self.sample_rate)?;
        ensure!(
            self.preset != Preset::Original || self.sample_rate.is_none(),
            "original_cannot_resample"
        );
        ensure!(
            matches!(self.cover_policy.as_str(), "preserve" | "require"),
            "unsupported_cover_policy"
        );
        ensure!(
            !self.analyze_quality,
            "unsupported_native_quality_or_device"
        );
        ensure!(self.device.is_none() || (self.preset == Preset::Original && self.sample_rate.is_none()),
            "device_and_manual_settings_conflict");
        Ok(())
    }
}
/// Replays a saved plan against its bound request and the decoded source header.
/// Returns the actual output preset, including automatic device decisions.
pub fn verify_conversion_plan(request_path: &Path, options: &Options, recorded: &Value) -> Result<Preset> {
    options.validate()?;
    guard::no_links(request_path)?;
    let request_file = File::open(request_path)?;
    ensure!(request_file.metadata()?.len() <= 256 * 1024, "conversion request too large");
    let mut raw = Vec::new();
    request_file.take(256 * 1024 + 1).read_to_end(&mut raw)?;
    ensure!(raw.len() <= 256 * 1024, "conversion request too large");
    let request: policy::Request = serde_json::from_slice(&raw)?;
    ensure!(request.preset == options.preset
        && request.sample_rate == options.sample_rate
        && request.device == options.device, "conversion plan settings changed");
    let (plan, _source_lease) = policy::from_file_with_lease(request_path)?;
    ensure!(serde_json::to_value(&plan)? == *recorded, "conversion plan replay changed");
    Ok(plan.effective_preset)
}

#[cfg(test)]
mod plan_replay_tests {
    use super::*;

    #[test]
    fn device_replay_keeps_effective_output_and_rejects_changed_settings() {
        let root = std::env::temp_dir().join(format!("device-replay-{}", crate::unique_id()));
        fs::create_dir(&root).unwrap();
        let source = root.join("source.wav");
        let mut wav = b"RIFF".to_vec();
        wav.extend(42u32.to_le_bytes()); wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes()); wav.extend(1u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes()); wav.extend(96000u32.to_le_bytes());
        wav.extend(576000u32.to_le_bytes()); wav.extend(6u16.to_le_bytes());
        wav.extend(24u16.to_le_bytes()); wav.extend(b"data");
        wav.extend(6u32.to_le_bytes()); wav.extend([0u8; 6]);
        fs::write(&source, wav).unwrap();
        let options = Options { backend: "native_shared".into(), preset: Preset::Original,
            sample_rate: None, cover_policy: "preserve".into(), analyze_quality: false,
            device: Some(policy::Device::XdjRx2), key_file: None, key_database: None };
        let request = policy::Request { request_id: crate::unique_id(), source_path: source,
            preset: options.preset, sample_rate: None, device: options.device,
            name_input: None, output_name_override: None };
        let path = root.join("request.json");
        fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
        let (plan, lease) = policy::from_file_with_lease(&path).unwrap();
        let recorded = serde_json::to_value(plan).unwrap();
        drop(lease);
        assert_eq!(recorded["SampleRate"], 48000);
        assert_eq!(verify_conversion_plan(&path, &options, &recorded).unwrap(), Preset::Wav24);
        let mut changed = recorded.clone(); changed["Device"] = Value::Null;
        assert!(verify_conversion_plan(&path, &options, &changed).is_err());
        changed = recorded.clone(); changed["EffectivePreset"] = json!("Original");
        assert!(verify_conversion_plan(&path, &options, &changed).is_err());
        changed = recorded.clone(); changed["SampleRate"] = json!(96000);
        assert!(verify_conversion_plan(&path, &options, &changed).is_err());
        let mut other = options.clone(); other.device = Some(policy::Device::Cdj3000);
        assert!(verify_conversion_plan(&path, &other, &recorded).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Outcome {
    pub schema: String,
    pub backend: String,
    pub status: String,
    pub source: PathBuf,
    pub source_sha256: Option<String>,
    pub output: Option<Value>,
    pub plan: Option<Value>,
    pub metadata: Option<Value>,
    pub cover: Option<Value>,
    pub processes: Vec<trace::Process>,
    pub error: Option<String>,
    pub set_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpack: Option<Value>,
}
pub(crate) fn container_tag(key: &str) -> bool {
    matches!(
        key,
        "encoder"
            | "major_brand"
            | "minor_version"
            | "compatible_brands"
            | "handler_name"
            | "language"
            | "vendor_id"
    )
}
fn digest(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn argv(v: &[&str]) -> Vec<OsString> {
    v.iter().map(OsString::from).collect()
}
fn command(exe: &Path, args: &[OsString]) -> Result<Vec<u8>> {
    let r = execute::capture(exe, args)?;
    ensure!(
        r.success,
        "native_child_failed: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    Ok(r.stdout)
}
pub fn probe_file(exe: &Path, path: &Path) -> Result<Value> {
    let mut args = argv(&[
        "-v",
        "error",
        "-show_format",
        "-show_streams",
        "-of",
        "json",
        "-i",
    ]);
    args.push(path.into());
    Ok(serde_json::from_slice(&command(exe, &args)?)?)
}
fn decode(exe: &Path, path: &Path) -> Result<()> {
    let mut args = argv(&["-hide_banner", "-nostdin", "-v", "error", "-xerror", "-i"]);
    args.push(path.into());
    args.extend(argv(&["-map", "0:a:0", "-f", "null", "-"]));
    command(exe, &args)?;
    Ok(())
}
pub fn decoded_pcm_hash(exe: &Path, path: &Path) -> Result<String> {
    let mut a = argv(&["-hide_banner", "-nostdin", "-v", "error", "-xerror", "-i"]);
    a.push(path.into());
    a.extend(argv(&[
        "-map",
        "0:a:0",
        "-c:a",
        "pcm_f64le",
        "-f",
        "hash",
        "-hash",
        "sha256",
        "-",
    ]));
    let raw = command(exe, &a)?;
    let text = std::str::from_utf8(&raw)?.trim();
    ensure!(
        text.starts_with("SHA256=") && text.len() == 71,
        "PCM hash protocol"
    );
    Ok(text[7..].to_owned())
}
const DECODED_DURATION_SCHEMA: &str = "mixtape.decoded-audio-duration.v1";
const DECODED_DURATION_BASIS: &str = "full_decoded_sample_count";
const DURATION_MAX_RATE: u64 = 768_000;
const DURATION_MAX_PACKETS: u64 = 1_000_000;

fn duration_milliseconds(frames: u64, rate: u64) -> Result<u64> {
    ensure!((1..=DURATION_MAX_RATE).contains(&rate), "decoded_duration_sample_rate");
    ensure!(frames > 0 && frames <= rate * 86_400, "decoded_duration_sample_count");
    let milliseconds = frames
        .checked_mul(1000)
        .and_then(|v| v.checked_add(rate / 2))
        .context("decoded_duration_overflow")?
        / rate;
    ensure!(milliseconds > 0, "decoded_duration_below_millisecond");
    Ok(milliseconds)
}

/// Recheck the compact decoder facts without granting them source or tool authority.
/// The caller must separately verify its signed document and pinned audio/executable.
pub fn validate_decoded_audio_duration(value: &Value) -> Result<u64> {
    ensure!(value["schema"] == DECODED_DURATION_SCHEMA
        && value["basis"] == DECODED_DURATION_BASIS && value["full_decode"] == true,
        "decoded_duration_contract");
    let frames = value["sample_frames"].as_u64().context("decoded_duration_sample_frames")?;
    let rate = value["sample_rate_hz"].as_u64().context("decoded_duration_rate")?;
    let channels = value["channels"].as_u64().context("decoded_duration_channels")?;
    let packets = value["packets"].as_u64().context("decoded_duration_packets")?;
    ensure!((1..=32).contains(&channels) && (1..=DURATION_MAX_PACKETS).contains(&packets)
        && packets <= frames, "decoded_duration_dimensions");
    let hash = value["framehash_sha256"].as_str().context("decoded_duration_framehash")?;
    ensure!(hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
        "decoded_duration_framehash");
    let milliseconds = duration_milliseconds(frames, rate)?;
    ensure!(value["duration_ms"].as_u64() == Some(milliseconds), "decoded_duration_changed");
    Ok(milliseconds)
}

fn parse_decoded_audio_duration(reader: impl Read) -> Result<Value> {
    let mut reader = BufReader::new(reader);
    let mut digest = Sha256::new();
    let mut line = Vec::with_capacity(4097);
    let (mut format, mut version, mut algorithm, mut media, mut codec) = (false, false, false, false, false);
    let (mut time_base, mut sample_rate, mut channels) = (None, None, None);
    let mut packets = 0_u64;
    let mut frames = 0_u64;
    let mut next_pts = None;
    let mut software = false;
    let mut layout = false;
    let mut columns = false;
    loop {
        line.clear();
        // A malformed child cannot grow even one line beyond the protocol bound.
        let count = (&mut reader).take(4097).read_until(b'\n', &mut line)?;
        if count == 0 { break; }
        ensure!(line.len() <= 4096 && line.last() == Some(&b'\n'), "decoded_duration_line_bound");
        digest.update(&line);
        let text = std::str::from_utf8(&line)?.trim_end_matches(['\r', '\n']);
        ensure!(!text.is_empty(), "decoded_duration_empty_line");
        if text.starts_with('#') {
            ensure!(packets == 0, "decoded_duration_header_after_packets");
            if let Some(v) = text.strip_prefix("#format: ") {
                ensure!(!format && v == "frame checksums", "decoded_duration_format"); format = true;
            } else if let Some(v) = text.strip_prefix("#version: ") {
                ensure!(!version && v == "2", "decoded_duration_version"); version = true;
            } else if let Some(v) = text.strip_prefix("#hash: ") {
                ensure!(!algorithm && v == "SHA256", "decoded_duration_hash_algorithm"); algorithm = true;
            } else if let Some(v) = text.strip_prefix("#software: ") {
                ensure!(!software && !v.is_empty(), "decoded_duration_software"); software = true;
            } else if let Some(v) = text.strip_prefix("#tb 0: ") {
                ensure!(time_base.is_none(), "decoded_duration_duplicate_time_base");
                time_base = Some(v.strip_prefix("1/").context("decoded_duration_time_base")?.parse::<u64>()?);
            } else if let Some(v) = text.strip_prefix("#media_type 0: ") {
                ensure!(!media && v == "audio", "decoded_duration_media_type"); media = true;
            } else if let Some(v) = text.strip_prefix("#codec_id 0: ") {
                ensure!(!codec && v == "pcm_f64le", "decoded_duration_codec"); codec = true;
            } else if let Some(v) = text.strip_prefix("#sample_rate 0: ") {
                ensure!(sample_rate.is_none(), "decoded_duration_duplicate_sample_rate");
                sample_rate = Some(v.parse::<u64>()?);
            } else if let Some(v) = text.strip_prefix("#channel_layout_name 0: ") {
                ensure!(!layout && !v.is_empty(), "decoded_duration_layout"); layout = true;
            } else if text.starts_with("#stream#,") {
                ensure!(!columns && text.split(',').map(str::trim).eq(
                    ["#stream#", "dts", "pts", "duration", "size", "hash"]), "decoded_duration_columns"); columns = true;
            } else {
                anyhow::bail!("decoded_duration_unknown_header");
            }
            continue;
        }
        let rate = sample_rate.context("decoded_duration_missing_sample_rate")?;
        ensure!(format && version && algorithm && media && codec && columns
            && time_base == Some(rate) && (1..=DURATION_MAX_RATE).contains(&rate),
            "decoded_duration_missing_or_inconsistent_header");
        let fields = text.split(',').map(str::trim).collect::<Vec<_>>();
        ensure!(fields.len() == 6 && fields[0] == "0", "decoded_duration_packet_fields");
        let dts = fields[1].parse::<i64>()?;
        let pts = fields[2].parse::<i64>()?;
        let duration = fields[3].parse::<u64>()?;
        let size = fields[4].parse::<u64>()?;
        ensure!(duration > 0 && pts == dts && next_pts.map_or(true, |next| pts == next),
            "decoded_duration_packet_continuity");
        let bytes_per_channel = duration.checked_mul(8).context("decoded_duration_packet_size_overflow")?;
        ensure!(size > 0 && size % bytes_per_channel == 0, "decoded_duration_packet_size");
        let observed_channels = size / bytes_per_channel;
        ensure!((1..=32).contains(&observed_channels) && channels.map_or(true, |v| v == observed_channels),
            "decoded_duration_channel_change");
        ensure!(fields[5].len() == 64 && fields[5].bytes().all(|c| c.is_ascii_hexdigit()),
            "decoded_duration_packet_hash");
        channels = Some(observed_channels);
        next_pts = Some(pts.checked_add(i64::try_from(duration)?).context("decoded_duration_timestamp_overflow")?);
        frames = frames.checked_add(duration).context("decoded_duration_total_overflow")?;
        packets += 1;
        ensure!(packets <= DURATION_MAX_PACKETS && frames <= rate * 86_400,
            "decoded_duration_total_bound");
    }
    let rate = sample_rate.context("decoded_duration_missing_sample_rate")?;
    let value = json!({"schema":DECODED_DURATION_SCHEMA,"full_decode":true,"basis":DECODED_DURATION_BASIS,
        "sample_frames":frames,"sample_rate_hz":rate,"channels":channels,"packets":packets,
        "duration_ms":duration_milliseconds(frames,rate)?,"framehash_sha256":format!("{:x}",digest.finalize())});
    validate_decoded_audio_duration(&value)?;
    Ok(value)
}

/// Count all decoded audio samples while streaming bounded framehash text only.
/// No PCM file is created. Source/executable pinning belongs to the calling adapter.
pub fn decoded_audio_duration(ffmpeg: &Path, path: &Path) -> Result<Value> {
    let mut args = argv(&["-hide_banner", "-nostdin", "-v", "error", "-xerror", "-err_detect", "explode", "-i"]);
    args.push(path.into());
    args.extend(argv(&["-map", "0:a:0", "-c:a", "pcm_f64le", "-f", "framehash", "-hash", "sha256", "-"]));
    // Keep parsing failure as captured data until the child status is known.
    // An unsupported muxer produces no header; its real nonzero exit/stderr
    // must take precedence over the secondary missing-header parse error.
    let (success, parsed, stderr) = execute::capture_stream(ffmpeg, &args,
        |reader| Ok(parse_decoded_audio_duration(reader)))?;
    finish_decoded_audio_duration(success, parsed, &stderr)
}

fn finish_decoded_audio_duration(success: bool, parsed: Result<Value>, stderr: &[u8]) -> Result<Value> {
    ensure!(success, "decoded_duration_child_failed: {}", String::from_utf8_lossy(&stderr));
    parsed
}

#[cfg(test)]
mod decoded_duration_tests {
    use super::*;
    fn text(packets: &str) -> String {
        format!("#format: frame checksums\n#version: 2\n#hash: SHA256\n#software: Lavf fixture\n#tb 0: 1/48000\n#media_type 0: audio\n#codec_id 0: pcm_f64le\n#sample_rate 0: 48000\n#channel_layout_name 0: stereo\n#stream#, dts, pts, duration, size, hash\n{packets}")
    }
    fn packet(pts: i64, duration: u64, size: u64) -> String {
        format!("0, {pts}, {pts}, {duration}, {size}, {}\n", "a".repeat(64))
    }
    #[test]
    fn counts_full_audio_frames_with_offset_and_exact_raw_stream_digest() {
        let raw = text(&(packet(-100, 1024, 16384) + &packet(924, 1376, 22016)));
        let value = parse_decoded_audio_duration(raw.as_bytes()).unwrap();
        assert_eq!(value["sample_frames"], 2400); assert_eq!(value["channels"], 2);
        assert_eq!(value["packets"], 2); assert_eq!(value["duration_ms"], 50);
        assert_eq!(value["framehash_sha256"], digest(raw.as_bytes()));
        assert_eq!(validate_decoded_audio_duration(&value).unwrap(), 50);
    }
    #[test]
    fn parses_actual_pinned_scan_framehash_header_and_packet() {
        // Exact stdout of the pinned scan FFmpeg (05f4251b...c740), one-frame
        // diagnostic on LÜCY MP3. This tests the real wire format, not the
        // completeness of that deliberately shortened diagnostic input.
        let raw = "#format: frame checksums\n#version: 2\n#hash: SHA256\n#software: Lavf63.1.100\n#tb 0: 1/48000\n#media_type 0: audio\n#codec_id 0: pcm_f64le\n#sample_rate 0: 48000\n#channel_layout_name 0: stereo\n#stream#, dts,        pts, duration,     size, hash\n0,          0,          0,       47,      752, 55c6c7877b451dd152d9f406d0adf25ed87f93dd838d1bbb88db7a97eb7c9152\n";
        let value = parse_decoded_audio_duration(raw.as_bytes()).unwrap();
        assert_eq!(value["sample_rate_hz"], 48000);
        assert_eq!(value["sample_frames"], 47);
        assert_eq!(value["channels"], 2);
        assert_eq!(value["packets"], 1);
        assert_eq!(value["duration_ms"], 1);
        assert_eq!(value["framehash_sha256"], digest(raw.as_bytes()));
    }
    #[test]
    fn failed_child_error_precedes_empty_stream_parse_error() {
        let parsed = parse_decoded_audio_duration(&b""[..]);
        let error = finish_decoded_audio_duration(false, parsed,
            b"Requested output format 'framehash' is not known.").unwrap_err().to_string();
        assert!(error.contains("decoded_duration_child_failed"));
        assert!(error.contains("Requested output format 'framehash' is not known."));
        assert!(!error.contains("decoded_duration_missing_sample_rate"));
        // Successful execution still requires a complete, valid parsed stream.
        assert!(finish_decoded_audio_duration(true, parse_decoded_audio_duration(&b""[..]), &[]).is_err());
        // Even a well-formed partial stream cannot hide a failing child exit.
        assert!(finish_decoded_audio_duration(false,
            parse_decoded_audio_duration(text(&packet(0,2400,38400)).as_bytes()), b"decode failed").is_err());
    }
    #[test]
    fn rejects_gaps_overlap_reordered_timestamps_and_channel_changes() {
        for second in [packet(1025, 1024, 16384), packet(1023, 1024, 16384),
            packet(-1024, 1024, 16384), packet(1024, 1024, 8192)] {
            assert!(parse_decoded_audio_duration(text(&(packet(0,1024,16384)+&second)).as_bytes()).is_err());
        }
        let raw = text(&packet(0,1024,16384)).replace("0, 0, 0,", "0, 0, 1,");
        assert!(parse_decoded_audio_duration(raw.as_bytes()).is_err());
    }
    #[test]
    fn rejects_non_audio_non_f64_duplicate_and_inconsistent_protocol_headers() {
        let raw = text(&packet(0,1024,16384));
        for changed in [raw.replace("audio", "video"), raw.replace("pcm_f64le", "pcm_s16le"),
            raw.replace("#tb 0: 1/48000", "#tb 0: 1/44100"),
            raw.replace("#tb 0: 1/48000", "#tb 0: 2/48000"),
            raw.replace("#tb 0: 1/48000", "#tb 0: 1/0"),
            raw.replace("#tb 0: 1/48000", "#tb 0: 1/48000\n#tb 0: 1/48000"),
            raw.replace("#sample_rate 0: 48000", "#sample_rate 0: invalid"),
            raw.replace("#sample_rate 0: 48000", "#sample_rate 0: 44100"),
            raw.replace("#sample_rate 0: 48000\n", ""),
            raw.replace("#sample_rate 0: 48000", "#sample_rate 0: 48000\n#sample_rate 0: 48000"),
            raw.replace("#codec_id 0:", "#codec_id 1:"), raw.replace("#hash: SHA256", "#hash: MD5"),
            raw.replace("#version: 2", "#version: 1")] {
            assert!(parse_decoded_audio_duration(changed.as_bytes()).is_err());
        }
    }
    #[test]
    fn rejects_empty_bad_hash_size_time_limit_and_unbounded_lines() {
        for raw in [String::new(), text(""), text(&packet(0,0,16)), text(&packet(0,1024,16383)),
            text(&packet(0,1024,1024*8*33)), text(&packet(0,48000*86400+1,(48000*86400+1)*16)),
            text(&packet(i64::MAX,1024,16384)), text(&packet(0,1024,16384)).replace(&"a".repeat(64),&"g".repeat(64)),
            text(&packet(0,1024,16384)).trim_end().to_owned(), text(&(" ".repeat(4096)+"\n"))] {
            assert!(parse_decoded_audio_duration(raw.as_bytes()).is_err());
        }
    }
    #[test]
    fn compact_facts_reject_tampered_numbers_contract_and_hash() {
        let value = parse_decoded_audio_duration(text(&packet(0,2400,38400)).as_bytes()).unwrap();
        for (field, changed) in [("duration_ms",json!(51)), ("sample_frames",json!(2448)),
            ("sample_rate_hz",json!(44100)), ("sample_rate_hz",json!(0)),
            ("sample_rate_hz",json!(DURATION_MAX_RATE+1)), ("channels",json!(33)), ("packets",json!(0)),
            ("packets",json!(DURATION_MAX_PACKETS+1)),
            ("packets",json!(2401)), ("sample_frames",json!(48000_u64*86400+1)),
            ("full_decode",json!(false)), ("basis",json!("container_duration_estimate")),
            ("schema",json!("other")), ("framehash_sha256",json!("invalid"))] {
            let mut changed_value = value.clone(); changed_value[field] = changed;
            assert!(validate_decoded_audio_duration(&changed_value).is_err(), "field {field}");
        }
    }
}
/// Read-only cover observations for containers whose ID3 front tag ffprobe may omit.
pub fn inspect_local_artwork(source: &Path) -> Result<Value> {
    let embedded = if source.extension().and_then(|s|s.to_str()).is_some_and(|s|s.eq_ignore_ascii_case("aac")) {crate::conversion_aac::read_front(source)?} else {None};
    let retained = art::read_retained(source)?;
    Ok(json!({"adts_id3_embedded":embedded.as_deref().map(checked_image).transpose()?,"retained":retained.as_deref().map(checked_image).transpose()?}))
}
/// Archive a picture for read-only UI inspection. No audio decode or metadata write.
/// The caller owns the destination and pins the executable and source identity.
pub fn archive_observed_artwork(exe: &Path, source: &Path, folder: &Path) -> Result<Option<Value>> {
    archive_artwork(exe,source,folder,true)
}
/// Inspect an actual embedded picture independently of any portable sidecar.
/// A saved sidecar alone never proves the audio contains an embedded picture.
pub fn archive_embedded_artwork(exe:&Path,source:&Path,folder:&Path)->Result<Option<Value>> {
    archive_artwork(exe,source,folder,false)
}
fn archive_artwork(exe:&Path,source:&Path,folder:&Path,include_retained:bool)->Result<Option<Value>> {
    ensure!(folder.is_absolute() && folder.is_dir(), "artwork_preview_folder");
    guard::no_links(folder)?;
    let before = guard::sha256(source)?;
    let mut magic = [0;8];
    let mut file = File::open(source)?;
    let is_ncm = file.read_exact(&mut magic).is_ok() && &magic == b"CTENFDAM";
    let bytes = if is_ncm {
        // The existing bounded parser reads only the NCM header and image.
        // No audio decryption, ffmpeg invocation or remote album URL fetch.
        let length = file.metadata()?.len();
        let n = huaidj_identity_cover::inspect_ncm(&mut file,length).map_err(|e|anyhow::anyhow!("NCM artwork header: {e}"))?;
        if n.status == "cover_found" { Some(n.cover_bytes) } else { None }
    } else {
        let retained=if include_retained{art::read_retained(source)?}else if source.extension().and_then(|s|s.to_str()).is_some_and(|s|s.eq_ignore_ascii_case("aac")){crate::conversion_aac::read_front(source)?}else{None};
        match retained {
            Some(bytes) => Some(bytes),
            None => extract(exe, source, folder)?,
        }
    };
    let result = bytes.map(|bytes| -> Result<Value> {
        let mut fact = checked_image(&bytes)?;
        let (path, image_sha) = art::preserve(folder, &bytes)?;
        ensure!(fact["sha256"] == image_sha, "artwork_preview_hash");
        fact["path"] = json!(path);
        fact["source_sha256"] = json!(before);
        fact["status"] = json!("observed");
        fact["verified_identifier"] = json!(false);
        fact["role"] = json!("source_image");
        Ok(fact)
    }).transpose()?;
    ensure!(guard::sha256(source)? == before, "artwork_preview_source_changed");
    Ok(result)
}
/// Preserve a verified derived audio's portable cover link beside its new copied output.
pub fn copy_retained_artwork(source: &Path, destination: &Path) -> Result<Value> {
    let Some(bytes)=art::read_retained(source)? else {return Ok(Value::Null)};
    let folder=destination.parent().context("destination parent")?;
    let (picture,image_sha)=art::preserve(folder,&bytes)?;
    art::write_link(destination,&picture,&image_sha)?;
    let link_sha=guard::sha256(&art::link_path(destination))?;
    ensure!(art::read_retained(destination)?.as_deref()==Some(bytes.as_slice()),"copied cover readback");
    Ok(json!({"picture":picture,"picture_sha256":image_sha,"link":art::link_path(destination),"link_sha256":link_sha,"source_image_sha256":checked_image(&bytes)?["sha256"],"embedded_write":false}))
}
#[cfg(test)]
mod copied_artwork_tests {
    use super::*;
    use base64::Engine;
    #[test]
    fn incompatible_device_and_manual_options_stop_before_any_audio_or_directory_access() {
        let root=std::env::temp_dir().join(format!("device-rejection-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let options:Options=serde_json::from_value(json!({"backend":"native_shared","preset":"Wav24","sample_rate":48000,"device":"Cdj2000","cover_policy":"preserve","analyze_quality":false})).unwrap();
        let result=run(&root.join("missing.ncm"),&root,&root.join("missing-encoder.exe"),&root.join("missing-probe.exe"),&options,None);
        assert!(result.error.as_deref().unwrap().contains("device_and_manual_settings_conflict"));
        assert!(result.source_sha256.is_none());assert!(result.processes.is_empty());assert!(!root.exists());
    }
    #[test]
    fn device_choices_and_high_rate_manual_requests_are_validated_without_quality_claims() {
        let base=json!({"backend":"native_shared","preset":"Original","sample_rate":null,"device":null,"cover_policy":"preserve","analyze_quality":false});
        for device in ["Cdj2000","XdjRx2","Cdj2000Nxs2","Cdj3000","DenonEngineDj","NumarkEngineDj","ComputerDjSoftware"]{
            let mut v=base.clone();v["device"]=json!(device);assert!(serde_json::from_value::<Options>(v).unwrap().validate().is_ok());
        }
        for rate in [88200,96000]{let mut v=base.clone();v["preset"]=json!("Wav24");v["sample_rate"]=json!(rate);assert!(serde_json::from_value::<Options>(v).unwrap().validate().is_ok());}
        let mut v=base;v["device"]=json!("UnknownDevice");assert!(serde_json::from_value::<Options>(v).is_err());
    }
    #[test]
    fn ncm_header_preview_needs_no_audio_decoder_and_preserves_image_bytes() {
        let root=std::env::temp_dir().join(format!("ncm-artwork-preview-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let previews=root.join("previews");fs::create_dir(&previews).unwrap();
        let image=base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jc1sAAAAASUVORK5CYII=").unwrap();
        let header=|picture:&[u8]|{let mut bytes=b"CTENFDAM".to_vec();bytes.extend([0;2]);bytes.extend(0u32.to_le_bytes());bytes.extend(0u32.to_le_bytes());bytes.extend([0;5]);bytes.extend((picture.len() as u32+13).to_le_bytes());bytes.extend((picture.len() as u32).to_le_bytes());bytes.extend(picture);bytes.extend([0;13]);bytes.extend(b"opaque undecrypted audio payload");bytes};
        let source=root.join("renamed.bin");let bytes=header(&image);fs::write(&source,&bytes).unwrap();
        trace::clear();let fact=archive_observed_artwork(&root.join("decoder-does-not-exist.exe"),&source,&previews).unwrap().unwrap();
        assert_eq!(fs::read(fact["path"].as_str().unwrap()).unwrap(),image);assert_eq!(fact["sha256"],digest(&image));assert_eq!(fs::read(&source).unwrap(),bytes);assert!(trace::take().is_empty());assert_eq!(fact["verified_identifier"],false);
        let empty=root.join("without-image.ncm");fs::write(&empty,header(&[])).unwrap();assert!(archive_observed_artwork(&root.join("absent.exe"),&empty,&previews).unwrap().is_none());
        let invalid=root.join("invalid-length.ncm");let mut broken=bytes.clone();broken[23..27].copy_from_slice(0u32.to_le_bytes().as_slice());fs::write(&invalid,broken).unwrap();assert!(archive_observed_artwork(&root.join("absent.exe"),&invalid,&previews).is_err());
    }
    #[test]
    fn copied_link_reports_its_own_hash_and_reopens_exact_image() {
        let root=std::env::temp_dir().join(format!("copied-artwork-{}",std::process::id()));
        fs::create_dir(&root).unwrap();fs::create_dir(root.join("source")).unwrap();fs::create_dir(root.join("destination")).unwrap();
        let source=root.join("source/one.wav");let destination=root.join("destination/renamed.wav");
        fs::write(&source,b"owned-test-bytes").unwrap();fs::write(&destination,b"owned-test-bytes").unwrap();
        let image=base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jc1sAAAAASUVORK5CYII=").unwrap();
        let (picture,image_hash)=art::preserve(source.parent().unwrap(),&image).unwrap();art::write_link(&source,&picture,&image_hash).unwrap();
        let result=copy_retained_artwork(&source,&destination).unwrap();
        assert_eq!(result["link_sha256"],guard::sha256(&art::link_path(&destination)).unwrap());
        assert_ne!(result["link_sha256"],guard::sha256(&destination).unwrap());
        assert_eq!(art::read_retained(&destination).unwrap().unwrap(),image);
        let before = guard::sha256(&source).unwrap();
        let preview = archive_observed_artwork(Path::new("unused-ffmpeg.exe"),&source,destination.parent().unwrap()).unwrap().unwrap();
        assert_eq!(preview["sha256"],image_hash);
        assert_eq!(preview["source_sha256"],before);
        assert_eq!(preview["verified_identifier"],false);
        assert_eq!(guard::sha256(&source).unwrap(),before);
        assert_eq!(fs::read(preview["path"].as_str().unwrap()).unwrap(),image);
        fs::remove_dir_all(root).unwrap();
    }
}
/// Reuse captured tag/artwork writers, with an independent decoded-PCM comparison.
/// Writes a new owned file; source and database are never modified.
pub fn edit_file(
    source: &Path,
    root: &Path,
    ffmpeg: &Path,
    edits: &metadata::Tags,
    artwork: Option<&[u8]>,
    marker: Option<PathBuf>,
) -> Result<Value> {
    let _scope = cancel::Scope::new(marker);
    trace::clear();
    guard::no_links(source)?;
    ensure!(!root.exists(), "edit output exists");
    ensure!(
        edits.iter().all(|(k, v)| matches!(
            k.as_str(),
            "title" | "artist" | "album" | "album_artist" | "genre" | "track" | "date" | "comment" | "version"
        ) && !v.is_empty()
            && v.len() <= 4096
            && !v.contains('\0')),
        "unsupported metadata edit"
    );
    let extension = format!(
        ".{}",
        source
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase()
    );
    ensure!(
        matches!(
            extension.as_str(),
            ".wav" | ".mp3" | ".flac" | ".m4a" | ".aac"
        ),
        "unsupported edit container"
    );
    let before_sha = guard::sha256(source)?;
    let pcm_before = decoded_pcm_hash(ffmpeg, source)?;
    let before = metadata::read(ffmpeg, source, true)?;
    let mut expected = before.clone();
    expected.extend(edits.clone());
    fs::create_dir(root)?;
    let stage = root.join("private");
    fs::create_dir(&stage)?;
    let embedded = extract(ffmpeg, source, &stage)?;
    let retained = art::read_retained(source)?;
    let image = artwork.or(retained.as_deref()).or(embedded.as_deref());
    let original_image = image.map(checked_image).transpose()?;
    let (audio, derivative) = embed(ffmpeg, source, &expected, image, &stage, &extension)?;
    let pcm_after = decoded_pcm_hash(ffmpeg, &audio)?;
    ensure!(pcm_before == pcm_after, "metadata edit changed decoded PCM");
    let after = metadata::read(ffmpeg, &audio, true)?;
    for (key, value) in expected.iter().filter(|(k, _)| !container_tag(k)) {
        ensure!(
            after.get(key) == Some(value),
            "metadata readback mismatch: {key}"
        );
    }
    let output_image = extract(ffmpeg, &audio, &stage)?;
    let cover = output_image.as_deref().map(checked_image).transpose()?;
    if image.is_some() {
        ensure!(cover.is_some(), "edited cover missing");
        if !derivative {
            ensure!(
                output_image.as_deref() == image,
                "edited cover payload changed"
            );
        }
    }
    ensure!(
        guard::sha256(source)? == before_sha,
        "source changed during edit"
    );
    let published = root.join(format!("prepared{extension}"));
    art::publish_new(&audio, &published)?;
    Ok(
        json!({"schema":"mixtape.native-metadata-edit-result.v1","status":"completed","source":source,"source_sha256":before_sha,"output":{"path":published,"sha256":guard::sha256(&published)?},"before_tags":before,"requested_tags":edits,"after_tags":after,"pcm_before_sha256":pcm_before,"pcm_after_sha256":pcm_after,"pcm_encoding_for_comparison":"pcm_f64le_first_audio_stream","cover_requested_or_preserved":original_image,"cover_output":cover,"cover_derivative":derivative,"source_write":false,"processes":trace::take()}),
    )
}
fn extract(exe: &Path, path: &Path, folder: &Path) -> Result<Option<Vec<u8>>> {
    if probe::container(&mut File::open(path)?, "")? == "AAC" {
        if let Some(bytes) = crate::conversion_aac::read_front(path)? {
            return Ok(Some(bytes));
        }
    }
    let target = folder.join(format!("{}.picture", crate::unique_id()));
    let mut a = argv(&["-hide_banner", "-nostdin", "-v", "error", "-i"]);
    a.push(path.into());
    a.extend(argv(&[
        "-map",
        "0:v:0",
        "-frames:v",
        "1",
        "-c:v",
        "copy",
        "-f",
        "image2",
        "-update",
        "1",
        "-n",
    ]));
    a.push(target.clone().into());
    let r = execute::capture(exe, &a)?;
    if r.success {
        return Ok(Some(art::read_image(&target)?));
    }
    let e = String::from_utf8_lossy(&r.stderr).to_ascii_lowercase();
    ensure!(
        e.contains("matches no streams") || e.contains("does not contain any stream"),
        "cover_extract_failed: {e}"
    );
    Ok(None)
}
fn checked_image(bytes: &[u8]) -> Result<Value> {
    ensure!(bytes.len() <= art::MAX_IMAGE, "image_byte_limit");
    let (mime, w, h) = huaidj_identity_cover::validate_image(bytes)
        .context("image_decode_or_dimensions_failed")?;
    Ok(
        json!({"sha256":digest(bytes),"bytes":bytes.len(),"mime":mime,"width":w,"height":h,"decode":"passed"}),
    )
}
fn syncsafe(n: usize) -> [u8; 4] {
    [
        (n >> 21) as u8 & 127,
        (n >> 14) as u8 & 127,
        (n >> 7) as u8 & 127,
        n as u8 & 127,
    ]
}
fn id3(tags: &metadata::Tags, image: Option<&[u8]>) -> Result<Vec<u8>> {
    ensure!(
        tags.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>() <= 4 * 1024 * 1024,
        "text_metadata_limit"
    );
    let mut body = Vec::new();
    let mut frame = |name: &[u8; 4], data: Vec<u8>| -> Result<()> {
        ensure!(
            body.len() + data.len() + 10 <= 32 * 1024 * 1024,
            "id3_metadata_limit"
        );
        body.extend(name);
        body.extend(syncsafe(data.len()));
        body.extend([0, 0]);
        body.extend(data);
        Ok(())
    };
    for (key, value) in tags.iter().filter(|(k, _)| !container_tag(k)) {
        let name = match key.as_str() {
            "title" => b"TIT2",
            "artist" => b"TPE1",
            "album" => b"TALB",
            "isrc" => b"TSRC",
            "track" => b"TRCK",
            "genre" => b"TCON",
            "date" => b"TDRC",
            _ => b"TXXX",
        };
        let mut data = vec![3];
        if name == b"TXXX" {
            data.extend(key.as_bytes());
            data.push(0);
        }
        data.extend(value.as_bytes());
        frame(name, data)?;
        // FFmpeg's RIFF ID3 reader omits TSRC; keep its raw semantic field
        // independently in TXXX while retaining the standard TSRC frame.
        if key == "isrc" {
            let mut data = b"\x03isrc\0".to_vec();
            data.extend(value.as_bytes());
            frame(b"TXXX", data)?;
        }
    }
    if let Some(image) = image {
        let mut data = vec![0];
        data.extend(if art::extension(image) == ".png" {
            b"image/png\0".as_slice()
        } else {
            b"image/jpeg\0".as_slice()
        });
        data.extend([3, 0]);
        data.extend(image);
        frame(b"APIC", data)?;
    }
    let mut result = b"ID3\x04\0\0".to_vec();
    result.extend(syncsafe(body.len()));
    result.extend(body);
    Ok(result)
}
fn embed(
    exe: &Path,
    audio: &Path,
    tags: &metadata::Tags,
    image: Option<&[u8]>,
    stage: &Path,
    extension: &str,
) -> Result<(PathBuf, bool)> {
    let target = stage.join(format!("metadata{extension}"));
    let mut derivative = false;
    if extension == ".aac" {
        crate::conversion_aac::write_id3(audio, &target, &id3(tags, image)?)?;
    } else if extension == ".wav" {
        let mut jpeg = None;
        if let Some(bytes) = image {
            if art::extension(bytes) == ".jpg" {
                jpeg = Some(bytes.to_vec());
            } else {
                let p = stage.join("source.png");
                art::write_new(&p, bytes)?;
                let out = stage.join("wav-derivative.jpg");
                let mut a = argv(&["-hide_banner", "-nostdin", "-v", "error", "-xerror", "-i"]);
                a.push(p.into());
                a.extend(argv(&[
                    "-frames:v",
                    "1",
                    "-pix_fmt",
                    "yuvj420p",
                    "-q:v",
                    "2",
                    "-n",
                ]));
                a.push(out.clone().into());
                command(exe, &a)?;
                jpeg = Some(art::read_image(&out)?);
                derivative = true;
            }
        }
        crate::conversion_wav::write_id3(audio, &target, &id3(tags, jpeg.as_deref())?, tags)?;
    } else if matches!(extension, ".ogg" | ".opus") {
        let mut a = argv(&["-hide_banner", "-nostdin", "-v", "error", "-xerror", "-i"]);
        a.push(audio.into());
        if let Some(bytes) = image {
            let picture = stage.join("picture.ffmetadata");
            art::write_new(&picture, &crate::conversion_ogg_picture::ffmetadata(bytes)?)?;
            a.extend(argv(&["-f", "ffmetadata", "-i"]));
            a.push(picture.into());
        }
        a.extend(argv(&["-map", "0:a:0", "-map_metadata", "0", "-c:a", "copy"]));
        if image.is_some() {
            a.extend(argv(&["-map_metadata:s:a", "1"]));
        }
        for (k, v) in tags.iter().filter(|(k, _)| !container_tag(k)) {
            a.extend(["-metadata".into(), format!("{k}={v}").into()]);
        }
        a.push("-n".into());
        a.push(target.clone().into());
        command(exe, &a)?;
    } else {
        let mut a = argv(&["-hide_banner", "-nostdin", "-v", "error", "-xerror"]);
        // MP3 encoder delay makes FFmpeg rebase chapter boundaries by one
        // frame during a plain remux. A metadata-only copy retains their
        // original timeline; decoded PCM is still independently compared.
        if extension == ".mp3" {
            a.push("-copyts".into());
        }
        a.push("-i".into());
        a.push(audio.into());
        if let Some(bytes) = image.filter(|_| !matches!(extension, ".wv" | ".wma" | ".caf")) {
            let p = stage.join(format!("source{}", art::extension(bytes)));
            art::write_new(&p, bytes)?;
            a.push("-i".into());
            a.push(p.into());
        }
        a.extend(argv(&[
            "-map",
            "0:a:0",
            "-map_metadata",
            "0",
            "-c:a",
            "copy",
        ]));
        if image.is_some() && !matches!(extension, ".m4a" | ".wv" | ".wma" | ".caf") {
            a.extend(argv(&[
                "-map",
                "1:v:0",
                "-c:v",
                "copy",
                "-disposition:v:0",
                "attached_pic",
                "-metadata:s:v:0",
                "comment=Cover (front)",
            ]));
        }
        for (k, v) in tags.iter().filter(|(k, _)| !container_tag(k)) {
            a.extend(["-metadata".into(), format!("{k}={v}").into()]);
        }
        if extension == ".m4a" {
            a.extend(argv(&["-movflags", "use_metadata_tags"]));
        }
        if matches!(extension, ".aiff" | ".aif") {
            a.extend(argv(&["-write_id3v2", "1"]));
        }
        a.push("-n".into());
        a.push(target.clone().into());
        command(exe, &a)?;
        if extension == ".wma" {
            if let Some(bytes) = image {
                let with_cover = stage.join("metadata-cover.wma");
                crate::asf_cover::append(&target, &with_cover, bytes)?;
                return Ok((with_cover, false));
            }
        }
        if extension == ".wv" {
            if let Some(bytes) = image {
                let with_cover = stage.join("metadata-cover.wv");
                crate::wavpack_cover::append(&target, &with_cover, bytes)?;
                return Ok((with_cover, false));
            }
        }
        if extension == ".m4a" {
            if let Some(bytes) = image {
                let with_cover = stage.join("metadata-cover.m4a");
                crate::m4a_cover::append(&target, &with_cover, bytes)?;
                return Ok((with_cover, false));
            }
        }
    }
    Ok((target, derivative))
}
fn copy_new(source: &Path, target: &Path) -> Result<()> {
    // One copy pass is one stage: renew before it so earlier stages cannot
    // consume its budget; the per-chunk checkpoint below keeps it bounded.
    cancel::renew();
    let mut from = File::open(source)?;
    let mut to = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    let result = (|| -> Result<()> {
        let mut b = [0; 65536];
        loop {
            cancel::checkpoint()?;
            let n = from.read(&mut b)?;
            if n == 0 {
                break;
            }
            to.write_all(&b[..n])?;
        }
        to.sync_all()?;
        Ok(())
    })();
    drop(to);
    if result.is_err() {
        let _ = fs::remove_file(target);
    }
    result
}
pub fn run(
    source: &Path,
    root: &Path,
    ffmpeg: &Path,
    ffprobe: &Path,
    options: &Options,
    marker: Option<PathBuf>,
) -> Outcome {
    let _scope = cancel::Scope::new(marker);
    trace::clear();
    let mut outcome = Outcome {
        schema: "mixtape.native-conversion-outcome.v1".into(),
        backend: "native_shared".into(),
        status: "not_run".into(),
        source: source.into(),
        source_sha256: None,
        output: None,
        plan: None,
        metadata: None,
        cover: None,
        processes: vec![],
        error: None,
        set_ready: false,
        unpack: None,
    };
    let work = (|| -> Result<()> {
        options.validate()?;
        cancel::checkpoint()?;
        guard::no_links(source)?;
        guard::no_links(root)?;
        fs::create_dir(root)?;
        let stage = root.join("stage");
        fs::create_dir(&stage)?;
        let declared = source
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_uppercase();
        let source_hash = guard::sha256(source)?;
        outcome.source_sha256 = Some(source_hash.clone());
        let ncm = declared == "NCM" || {
            let mut magic=[0;8]; File::open(source)?.read_exact(&mut magic).is_ok() && &magic==b"CTENFDAM"
        };
        // Unpacking (NCM / encrypted-container decrypt) is a stage of its own.
        _scope.renew();
        let unpacked = if ncm {
            let p=crate::ncm::unpack(source,&stage.join("unpacked"))?;
            let r=crate::ncm::receipt(&p)?;
            crate::ncm::verify(source,&r)?;
            outcome.unpack=Some(json!({"receipt_path":p,"receipt_sha256":guard::sha256(&p)?,"receipt":r,"original_encoding_preserved":true,"source_authenticity":"unknown"}));
            Some(r)
        } else { None };
        let dj_kind=if ncm {None} else {crate::dj_unpack::kind(source)?};
        let dj=if dj_kind.is_some() {
            let dir=stage.join("unpacked");
            let r=crate::dj_unpack::unpack(source,&dir,options.key_file.as_deref(),options.key_database.as_deref())?;
            let p=dir.join("result.json");art::write_new(&p,&serde_json::to_vec(&r)?)?;
            crate::dj_unpack::verify(source,&r,options.key_file.as_deref(),options.key_database.as_deref())?;
            outcome.unpack=Some(json!({"receipt_path":p,"receipt_sha256":guard::sha256(&p)?,"receipt":r,"original_encoding_preserved":true,"source_authenticity":"unknown"}));
            Some(r)
        }else{None};
        let encrypted=ncm||dj.is_some();
        let media = unpacked.as_ref().map(|r|r.audio_path.as_path()).or_else(||dj.as_ref().map(|r|r.audio_path.as_path())).unwrap_or(source);
        let media_hash=guard::sha256(media)?;
        let format = probe::container(&mut File::open(media)?, &declared)?;
        ensure!(
            matches!(format.as_str(), "WAV" | "FLAC" | "MP3" | "M4A" | "AAC" | "AIF" | "AIFF" | "OGG" | "OPUS" | "WMA" | "WV" | "CAF" | "APE"),
            "unsupported_native_source"
        );
        if format == "AAC" && options.preset != Preset::Original {
            crate::conversion_aac::validate_rewrite(media)?;
        }
        decode(ffmpeg, media)?;
        let facts = probe_file(ffprobe, media)?;
        // Reuse the proven per-file device policy, after decrypting and reading
        // the real source. A device choice never forces every track to WAV.
        let selected_preset = if let Some(device) = options.device {
            policy::resolve(device, &format, &probe::read(&mut File::open(media)?, &format)?)?.preset
        } else { options.preset };
        let mut tags = metadata::read(ffmpeg, media, true)?;
        if selected_preset != Preset::Original {
            if let Some(m)=unpacked.as_ref().and_then(|r|r.metadata.as_ref()) {
                for (k,v) in [("title",&m.title),("artist",&m.artist),("album",&m.album)] {
                    if !v.is_empty() { tags.insert(k.into(),v.clone()); }
                }
            }
        }
        let embedded = extract(ffmpeg, media, &stage)?;
        let retained = if let Some(p)=unpacked.as_ref().and_then(|r|r.original_cover_path.as_ref()) {
            Some(art::read_image(p)?)
        } else { art::read_retained(source)? };
        let image = retained.as_deref().or(embedded.as_deref());
        ensure!(
            image.is_some() || options.cover_policy != "require",
            "required_cover_missing"
        );
        let original = image.map(checked_image).transpose()?;
        let q = policy::Request {
            request_id: crate::unique_id(),
            source_path: media.into(),
            preset: options.preset,
            sample_rate: options.sample_rate,
            device: options.device,
            name_input: encrypted.then(||source.to_path_buf()),
            output_name_override: None,
        };
        let request = root.join("request.json");
        art::write_new(&request, &serde_json::to_vec(&q)?)?;
        let (plan, execution) = execute::run(&request, &stage.join("audio"), ffmpeg)?;
        ensure!(plan.effective_preset == selected_preset, "device_decision_changed");
        outcome.plan = Some(serde_json::to_value(&plan)?);
        let (audio, derivative) = if selected_preset == Preset::Original {
            (execution.audio_path, false)
        } else {
            embed(
                ffmpeg,
                &execution.audio_path,
                &tags,
                image,
                &stage,
                &plan.extension,
            )?
        };
        decode(ffmpeg, &audio)?;
        let output_facts = probe_file(ffprobe, &audio)?;
        if selected_preset == Preset::Wma && image.is_some() {
            let streams=output_facts["streams"].as_array().context("wma_streams_missing")?;
            ensure!(streams.iter().any(|s|s["codec_type"]=="video"&&s["disposition"]["attached_pic"]==1),"wma_standard_attached_picture_missing");
            ensure!(!streams.iter().any(|s|s["codec_type"]=="video"&&s["disposition"]["attached_pic"]!=1),"wma_cover_must_not_be_video_track");
        }
        let first_audio = |v: &Value| -> Result<Value> {
            v["streams"]
                .as_array()
                .and_then(|s| s.iter().find(|s| s["codec_type"] == "audio"))
                .cloned()
                .context("audio_facts_missing")
        };
        let input_stream = first_audio(&facts)?;
        let output_stream = first_audio(&output_facts)?;
        let rate = plan
            .sample_rate
            .map(|r| r.to_string())
            .unwrap_or_else(|| {
                input_stream["sample_rate"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned()
            });
        ensure!(
            output_stream["sample_rate"] == rate
                && output_stream["channels"] == input_stream["channels"],
            "output_rate_or_channels_mismatch"
        );
        let codec = match selected_preset {
            Preset::Wav16 => "pcm_s16le",
            Preset::Wav24 => "pcm_s24le",
            Preset::Flac => "flac",
            Preset::Mp3 => "mp3",
            Preset::M4a | Preset::Aac => "aac",
            Preset::Aiff16 => "pcm_s16be",
            Preset::Ogg => "vorbis",
            Preset::Opus => "opus",
            Preset::Wma => "wmav2",
            Preset::Wavpack => "wavpack",
            Preset::Caf => "pcm_s24le",
            Preset::Original => input_stream["codec_name"]
                .as_str()
                .context("source_codec_missing")?,
            _ => unreachable!(),
        };
        ensure!(
            output_stream["codec_name"] == codec,
            "output_codec_mismatch"
        );
        if matches!(selected_preset, Preset::Wav16 | Preset::Wav24) {
            let bits = if selected_preset == Preset::Wav16 {
                16
            } else {
                24
            };
            ensure!(
                output_stream["bits_per_sample"] == bits,
                "output_pcm_bits_mismatch"
            );
        }
        let output_tags = metadata::read(ffmpeg, &audio, true)?;
        let diff = crate::compare_tags(&tags, &output_tags);
        let losses: Vec<_> = diff
            .missing
            .keys()
            .chain(diff.changed.keys())
            .filter(|k| !container_tag(k))
            .cloned()
            .collect();
        outcome.metadata = Some(
            json!({"source_raw":tags,"output_raw":output_tags,"comparison":diff,"unexpected_loss":losses,"identity_inference":"not_performed","ncm_metadata":unpacked.as_ref().and_then(|r|r.metadata.as_ref()),"ncm_metadata_policy":"non-Original uses title/artist/album; Original preserves decoded bytes and reports metadata separately"}),
        );
        ensure!(losses.is_empty(), "unexpected_track_tag_loss: {losses:?}");
        let output_image = extract(ffmpeg, &audio, &stage)?;
        let verified = output_image.as_deref().map(checked_image).transpose()?;
        ensure!(
            embedded.is_none() || verified.is_some() || selected_preset != Preset::Original,
            "original_embedded_cover_missing"
        );
        // CAF has no standard embedded artwork field in our validated muxer.
        // Preserve its exact image through the existing verified portable link.
        let sidecar_only = selected_preset == Preset::Caf && image.is_some();
        ensure!(
            image.is_none()
                || verified.is_some()
                || sidecar_only
                || (selected_preset == Preset::Original && retained.is_some()),
            "output_cover_missing"
        );
        if !derivative && selected_preset != Preset::Original && !sidecar_only {
            ensure!(
                image.is_none() || output_image.as_deref() == image,
                "exact_cover_payload_changed"
            );
        }
        ensure!(guard::sha256(source)? == source_hash, "source_changed");
        cancel::checkpoint()?;
        let published = root.join(format!("{}{}", execution.name.output_name, plan.extension));
        copy_new(&audio, &published)?;
        let output_hash = guard::sha256(&published)?;
        outcome.output = Some(
            json!({"path":published,"sha256":output_hash,"bytes":fs::metadata(&published)?.len(),"probe":output_facts,"source_probe":facts,"full_decode":"passed","facts_match_request":true,"original_byte_equal":selected_preset==Preset::Original&&!encrypted&&output_hash==source_hash,"decoded_original_byte_equal":selected_preset==Preset::Original&&encrypted&&output_hash==media_hash,"source_container":if ncm{"NCM"}else if let Some(kind)=&dj_kind{kind}else{&format},"decoded_source_sha256":media_hash}),
        );
        if selected_preset == Preset::Original {
            ensure!(output_hash == media_hash, "original_bytes_changed");
        }
        let archive = if let Some(bytes) = image {
            let (p, h) = art::preserve(root, bytes)?;
            art::write_link(&published, &p, &h)?;
            ensure!(art::read_retained(&published)?.as_deref() == Some(bytes), "published_cover_link_readback_failed");
            Some(json!({"path":p,"sha256":h,"role":"retained-original"}))
        } else {
            None
        };
        outcome.cover = Some(
            json!({"source_original":original,"retained_original":archive,"source_embedded":embedded.as_deref().map(digest),"output_embedded":verified,"storage":if sidecar_only{"verified_portable_sidecar"}else if verified.is_some(){"embedded_and_verified_portable_sidecar"}else if archive.is_some(){"verified_portable_sidecar"}else{"none"},"embedded_compatibility":if sidecar_only{"not_supported_by_current_CAF_writer"}else{"file_readback_only_target_app_not_verified"},"note_zh":if sidecar_only{"CAF 封面保存在同目录关联文件中，请一起保留；未内嵌，未验证播放器显示。"}else{""},"derivative":derivative||(image.is_some()&&output_image.as_deref()!=image&&!sidecar_only),"derivative_reason":if derivative{"wav_png_to_jpeg"}else if sidecar_only{"CAF_portable_sidecar_exact_payload"}else if image.is_some()&&output_image.as_deref()!=image{"inherited_source_embedded_or_sidecar"}else{"exact_payload"},"policy":options.cover_policy,"scope":"new_task_outputs_only"}),
        );
        outcome.status = "success".into();
        Ok(())
    })();
    if let Err(e) = work {
        outcome.status = if e.is::<cancel::Cancelled>() {
            "cancelled".into()
        } else {
            "failed".into()
        };
        outcome.error = Some(format!("{e:#}"));
    }
    outcome.processes = trace::take();
    outcome
}
