//! C1 ordinary shared conversion and evidence preparation.
//! Captured v45 policy/execution/tag/artwork modules, bounded by native::Options.
#[path = "policy.rs"]
mod conversion_plan;
pub mod metadata;
pub mod subprocess;
use conversion_plan as policy;
mod conversion_aac;
mod conversion_artwork;
mod conversion_cancel;
pub use conversion_cancel::Scope as CancellationScope;
mod conversion_execute;
mod conversion_name;
mod conversion_ogg_picture;
mod conversion_probe;
mod conversion_wav;
mod cover_sync;
mod m4a_cover;
mod wavpack_cover;
mod asf_cover;
pub mod native;
pub mod ncm;
pub mod dj_unpack;
mod trace;
use metadata as conversion_metadata;
pub use policy::{Device, Preset};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

pub use conversion_probe::Facts;

fn unique_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seed = format!(
        "{}:{:?}:{}",
        std::process::id(),
        std::time::SystemTime::now(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    format!("{:x}", Sha256::digest(seed.as_bytes()))[..32].into()
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningInput {
    pub schema: String,
    pub request_id: String,
    pub source_path: PathBuf,
    pub source_format: String,
    pub preset: Preset,
    pub sample_rate: Option<u32>,
    pub source_facts: Option<Facts>,
}

/// Pure plan only. Facts must later come from a bound source and full decode.
/// A successful plan cannot be used as a conversion outcome or SET-ready input.
pub fn plan(input: &PlanningInput) -> Result<serde_json::Value, String> {
    if input.schema != "mixtape.c1-pure-planning-input.v1" {
        return Err("invalid_planning_schema".into());
    }
    if !input.source_path.is_absolute() {
        return Err("absolute_source_path_required".into());
    }
    if !matches!(
        input.source_format.as_str(),
        "WAV" | "FLAC" | "MP3" | "M4A" | "AAC" | "AIF" | "AIFF" | "OGG" | "OPUS" | "WMA" | "WV" | "CAF" | "APE"
    ) {
        return Err("unsupported_c1_source".into());
    }
    if !matches!(
        input.preset,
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
    ) {
        return Err("unsupported_c1_preset".into());
    }
    if !matches!(input.sample_rate, None | Some(44100 | 48000)) {
        return Err("unsupported_c1_sample_rate".into());
    }
    if input.preset == Preset::Original && input.sample_rate.is_some() {
        return Err("original_cannot_resample".into());
    }
    if let Some(facts) = &input.source_facts {
        if facts.sample_rate == 0 || !(1..=2).contains(&facts.channels) {
            return Err("unsupported_source_facts".into());
        }
    }
    let request = policy::Request {
        request_id: input.request_id.clone(),
        source_path: input.source_path.clone(),
        preset: input.preset,
        sample_rate: input.sample_rate,
        device: None,
        name_input: None,
        output_name_override: None,
    };
    let binding = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(input).map_err(|e| e.to_string())?)
    );
    let plan = policy::make(
        &request,
        &input.source_format,
        input.source_facts.clone(),
        binding,
    )
    .map_err(|e| e.to_string())?;
    Ok(
        serde_json::json!({"schema":"mixtape.c1-pure-plan.v1", "status":"planned_only",
        "execution":"not_run", "set_ready":false, "facts_origin":"caller_supplied_unverified",
        "plan":plan}),
    )
}

#[derive(Debug, Serialize, PartialEq)]
pub struct TagComparison {
    pub unchanged: BTreeMap<String, String>,
    pub missing: BTreeMap<String, String>,
    pub changed: BTreeMap<String, (String, String)>,
    pub added: BTreeMap<String, String>,
}
/// Exact value comparison of parsed keys. No identity inference or ID merging.
pub fn compare_tags(source: &metadata::Tags, output: &metadata::Tags) -> TagComparison {
    let mut result = TagComparison {
        unchanged: BTreeMap::new(),
        missing: BTreeMap::new(),
        changed: BTreeMap::new(),
        added: BTreeMap::new(),
    };
    let keys: BTreeSet<_> = source.keys().chain(output.keys()).collect();
    for key in keys {
        match (source.get(key), output.get(key)) {
            (Some(a), Some(b)) if a == b => {
                result.unchanged.insert(key.clone(), a.clone());
            }
            (Some(a), Some(b)) => {
                result.changed.insert(key.clone(), (a.clone(), b.clone()));
            }
            (Some(a), None) => {
                result.missing.insert(key.clone(), a.clone());
            }
            (None, Some(b)) => {
                result.added.insert(key.clone(), b.clone());
            }
            (None, None) => unreachable!(),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input(preset: Preset) -> PlanningInput {
        PlanningInput {
            schema: "mixtape.c1-pure-planning-input.v1".into(),
            request_id: "0123456789abcdef0123456789abcdef".into(),
            source_path: PathBuf::from(r"C:\synthetic\中文 (Live Edit).wav"),
            source_format: "WAV".into(),
            preset,
            sample_rate: None,
            source_facts: Some(Facts {
                sample_rate: 48000,
                bits_per_sample: Some(24),
                channels: 2,
                classic_pcm_wav: true,
            }),
        }
    }
    #[test]
    fn thirteen_presets_keep_v45_codecs_and_do_not_assert_execution() {
        for (p, ext, codec) in [
            (Preset::Original, ".wav", None),
            (Preset::Wav16, ".wav", Some("pcm_s16le")),
            (Preset::Wav24, ".wav", Some("pcm_s24le")),
            (Preset::Flac, ".flac", Some("flac")),
            (Preset::Mp3, ".mp3", Some("libmp3lame")),
            (Preset::M4a, ".m4a", Some("aac")),
            (Preset::Aac, ".aac", Some("aac")),
            (Preset::Aiff16, ".aiff", Some("pcm_s16be")),
            (Preset::Ogg, ".ogg", Some("libvorbis")),
            (Preset::Opus, ".opus", Some("libopus")),
            (Preset::Wma, ".wma", Some("wmav2")),
            (Preset::Wavpack, ".wv", Some("wavpack")),
            (Preset::Caf, ".caf", Some("pcm_s24le")),
        ] {
            let v = plan(&input(p)).unwrap();
            assert_eq!(v["plan"]["Extension"], ext);
            assert_eq!(v["execution"], "not_run");
            assert_eq!(v["set_ready"], false);
            let args = v["plan"]["AudioArguments"].as_array().unwrap();
            if let Some(c) = codec {
                assert_eq!(args[0], "-c:a");
                assert_eq!(args[1], c);
            } else {
                assert!(args.is_empty());
            }
        }
    }
    #[test]
    fn source_rate_and_manual_rates_do_not_silently_coerce() {
        let mut i = input(Preset::Wav24);
        assert_eq!(
            plan(&i).unwrap()["plan"]["SampleRate"],
            serde_json::Value::Null
        );
        for r in [44100, 48000] {
            i.sample_rate = Some(r);
            let v = plan(&i).unwrap();
            assert_eq!(v["plan"]["AudioArguments"][3], r.to_string());
        }
        i.sample_rate = Some(96000);
        assert!(plan(&i).is_err());
        i.preset = Preset::Original;
        i.sample_rate = Some(44100);
        assert!(plan(&i).is_err());
    }
    #[test]
    fn unsupported_presets_and_sources_are_refused() {
        for p in [Preset::CdjCompatible] {
            assert_eq!(plan(&input(p)).unwrap_err(), "unsupported_c1_preset");
        }
        for format in ["NCM", "UNKNOWN", "wav", ""] {
            let mut i = input(Preset::Original);
            i.source_format = format.into();
            assert_eq!(plan(&i).unwrap_err(), "unsupported_c1_source");
        }
        for format in ["AIF", "AIFF", "OGG", "OPUS", "WMA", "WV", "CAF", "APE"] {
            let mut i = input(Preset::Wav16);
            i.source_format = format.into();
            let planned = plan(&i).unwrap();
            assert_eq!(planned["execution"], "not_run");
            assert_eq!(planned["set_ready"], false);
        }
    }
    #[test]
    fn lossy_to_lossless_keeps_information_warning_and_version_name() {
        let mut i = input(Preset::Flac);
        i.source_format = "MP3".into();
        let v = plan(&i).unwrap();
        assert!(v["plan"]["Note"].as_str().unwrap().contains("不会恢复"));
        assert_eq!(
            v["plan"]["SourcePath"],
            i.source_path.to_string_lossy().as_ref()
        );
    }
    #[test]
    fn title_versions_and_platform_ids_are_compared_as_distinct_raw_values() {
        let a = metadata::parse(
            ";FFMETADATA1\ntitle=同歌 (Live Remix)\nISRC=A1\nnetease_id=123\nx_unknown=raw\n",
        );
        let b = metadata::parse("title=同歌 (Edit)\nisrc=A1\nspotify_id=123\nencoder=ffmpeg\n");
        let diff = compare_tags(&a, &b);
        assert_eq!(diff.unchanged["isrc"], "A1");
        assert_eq!(diff.missing["netease_id"], "123");
        assert_eq!(diff.added["spotify_id"], "123");
        assert_eq!(diff.missing["x_unknown"], "raw");
        assert!(diff.changed.contains_key("title"));
    }
    #[test]
    fn escaped_tags_and_unicode_preserve_parser_behavior() {
        let t = metadata::parse(
            ";FFMETADATA1\ntitle=中文\\=Live\\;\\#\nartist=DJ\\nA\ncustom\\=key=a\\\\b\n",
        );
        assert_eq!(t["title"], "中文=Live;#");
        assert_eq!(t["artist"], "DJ\nA");
        assert_eq!(t["custom=key"], r"a\b");
    }
    #[test]
    fn unknown_request_fields_and_invalid_bindings_fail() {
        let mut v = serde_json::to_value(input(Preset::Flac)).unwrap();
        v["fetch_missing_cover"] = true.into();
        assert!(serde_json::from_value::<PlanningInput>(v).is_err());
        let mut i = input(Preset::Flac);
        i.request_id = "bad".into();
        assert!(plan(&i).is_err());
        i.request_id = "0123456789abcdef0123456789abcdef".into();
        i.source_path = "relative.wav".into();
        assert!(plan(&i).is_err());
    }
}
