//! Shared discovery/report/install declaration for the existing bounded scanner.
use serde_json::{Value, json};

pub const CONTAINERS: [&str; 11] = ["wav", "flac", "mp3", "aac", "m4a", "aiff", "ogg", "asf", "wv", "caf", "ape"];
pub const AAC_CODEC: &str = "aac";
pub const AAC_PROFILE: &str = "LC";
pub const AAC_SAMPLE_RATES: [&str; 2] = ["44100", "48000"];
pub const AAC_CHANNELS: [u64; 2] = [1, 2];

pub fn format_constraints() -> Value {
    let common = json!({
        "audio_codec":AAC_CODEC,"profile":AAC_PROFILE,
        "sample_rates_hz":AAC_SAMPLE_RATES.map(|n| n.parse::<u32>().expect("fixed rate")),
        "channels":AAC_CHANNELS,"audio_tracks":1,"attached_artwork_allowed":true,
        "requires_complete_structural_check":true,"requires_strict_full_decode":true,
        "requires_complete_pcm":true,"source_authenticity":"unknown"
    });
    let mut aac = common.clone();
    aac["container_form"] = json!("ADTS with bounded optional leading ID3v2.3/v2.4");
    aac["crc_protected"] = json!(false);
    aac["raw_data_blocks_per_frame"] = json!(1);
    let mut m4a = common;
    m4a["container_form"] =
        json!("nonfragmented ISO BMFF with bounded moov/sample tables/mdat extents");
    m4a["fragmented"] = json!(false);
    json!({"aac":aac,"m4a":m4a,"additional_containers":["aiff","ogg","asf","wv","caf","ape"],"additional_integrity_scope":"pinned FFmpeg strict full decode and complete PCM; no independent container/frame validator claimed","other_AAC_profiles_codecs_or_container_forms":"unsupported_or_unknown"})
}
