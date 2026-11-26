//! Conversion policy only: no audio writes, network, process launch or database access.
//! Keep FFmpeg codec arguments equivalent to the archived v13 C# implementation.
use crate::conversion_probe::{self, Facts};
use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Preset {
    Original,
    CdjCompatible,
    Wav16,
    Wav24,
    Mp3,
    Flac,
    Aiff16,
    M4a,
    Aac,
    Ogg,
    Opus,
    Wma,
    Wavpack,
    Caf,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Device {
    Cdj2000,
    XdjRx2,
    Cdj2000Nxs2,
    Cdj3000,
    DenonEngineDj,
    NumarkEngineDj,
    ComputerDjSoftware,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct Request {
    pub request_id: String,
    pub source_path: PathBuf,
    pub preset: Preset,
    pub sample_rate: Option<u32>,
    pub device: Option<Device>,
    pub name_input: Option<PathBuf>,
    pub output_name_override: Option<String>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Plan {
    pub schema: &'static str,
    pub request_sha256: String,
    pub request_id: String,
    pub source_path: PathBuf,
    pub source_format: String,
    pub requested_preset: Preset,
    pub requested_rate: Option<u32>,
    pub device: Option<Device>,
    pub effective_preset: Preset,
    pub sample_rate: Option<u32>,
    pub extension: String,
    pub audio_arguments: Vec<String>,
    pub ensure_classic_pcm_wav: bool,
    pub note: String,
    pub source_facts: Option<Facts>,
    pub name_input: Option<PathBuf>,
    pub output_name_override: Option<String>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Decision {
    pub preset: Preset,
    pub sample_rate: Option<u32>,
    pub note: String,
}
fn khz(rate: u32) -> String {
    // Match the archived C# display format 0.##.
    let hundredths = (u64::from(rate) + 5) / 10;
    format!("{}.{:02}", hundredths / 100, hundredths % 100)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
fn name(device: Device) -> &'static str {
    match device {
        Device::Cdj2000 => "CDJ-2000",
        Device::XdjRx2 => "XDJ-RX2",
        Device::Cdj2000Nxs2 => "CDJ-2000NXS2",
        Device::Cdj3000 => "CDJ-3000",
        Device::DenonEngineDj => "Denon DJ SC6000 / PRIME 4+",
        Device::NumarkEngineDj => "Numark Mixstream Pro Go",
        Device::ComputerDjSoftware => "电脑 DJ 软件控制器",
    }
}
pub fn resolve(device: Device, format: &str, facts: &Facts) -> Result<Decision> {
    ensure!(
        (1..=2).contains(&facts.channels),
        "设备快选仅接受单声道或立体声；请人工核查多声道文件"
    );
    let modern = matches!(device, Device::Cdj2000Nxs2 | Device::Cdj3000);
    let engine = matches!(device, Device::DenonEngineDj | Device::NumarkEngineDj);
    let software = device == Device::ComputerDjSoftware;
    let name = name(device);
    let source_rate = khz(facts.sample_rate);
    if format == "MP3" {
        ensure!(
            matches!(facts.sample_rate, 44100 | 48000),
            "{name} 快选未确认 {} Hz MP3 支持；保留源文件，请手动检查",
            facts.sample_rate
        );
        return Ok(Decision {
            preset: Preset::Original,
            sample_rate: None,
            note: if software {
                format!(
                    "{name}：MP3 原样保留，由已安装的 DJ 软件解码；控制器本身不限定音频文件格式"
                )
            } else {
                format!("{name}：源 MP3 {source_rate} kHz 原样保留；转 WAV 不会提升音质")
            },
        });
    }
    ensure!(
        matches!(format, "FLAC" | "WAV"),
        "{name} 快选尚未验证 {format} 的源规格；可改用手动格式，勿把转码当作音质提升"
    );
    ensure!(
        matches!(facts.bits_per_sample, Some(16 | 24)),
        "{name} 快选仅对 16/24-bit PCM 源作可靠决策；实际位深 {}",
        facts
            .bits_per_sample
            .map(|b| b.to_string())
            .unwrap_or_else(|| "未知".into())
    );
    let bits = facts.bits_per_sample.unwrap();
    if software {
        return Ok(Decision {
            preset: Preset::Original,
            sample_rate: None,
            note: format!(
                "{name}：源 {format} {bits}-bit / {source_rate} kHz 原样保留；由 Serato DJ Pro、rekordbox 或 Traktor 解码，具体规格以已安装的软件版本为准"
            ),
        });
    }
    let allowed: &[u32] = if engine {
        &[44100, 48000, 88200, 96000, 176400, 192000]
    } else if modern {
        &[44100, 48000, 88200, 96000]
    } else {
        &[44100, 48000]
    };
    let rate = if allowed.contains(&facts.sample_rate) {
        facts.sample_rate
    } else {
        allowed
            .iter()
            .copied()
            .filter(|r| *r < facts.sample_rate && facts.sample_rate.is_multiple_of(*r))
            .max()
            .or_else(|| {
                allowed
                    .iter()
                    .copied()
                    .filter(|r| *r < facts.sample_rate)
                    .max()
            })
            .unwrap_or(0)
    };
    ensure!(
        rate > 0,
        "{name} 快选不会把 {} Hz 源升采样；请人工处理",
        facts.sample_rate
    );
    let selected = khz(rate);
    if modern && format == "FLAC" && rate == facts.sample_rate {
        return Ok(Decision {
            preset: Preset::Original,
            sample_rate: None,
            note: format!(
                "{name}：源 FLAC {bits}-bit / {selected} kHz 原样保留；文件编码不证明母带真实无损"
            ),
        });
    }
    let engine_flac = engine && format == "FLAC";
    if !engine_flac && format == "WAV" && rate == facts.sample_rate && facts.classic_pcm_wav {
        return Ok(Decision {
            preset: Preset::Original,
            sample_rate: None,
            note: format!("{name}：源 PCM WAV {bits}-bit / {selected} kHz 原样保留"),
        });
    }
    let rate_note = if rate == facts.sample_rate {
        "保持源采样率".into()
    } else {
        format!("为兼容设备降采样至 {selected} kHz")
    };
    Ok(Decision {
        preset: if bits == 24 {
            Preset::Wav24
        } else {
            Preset::Wav16
        },
        sample_rate: Some(rate),
        note: format!(
            "{name}：源 {format} {bits}-bit / {source_rate} kHz → 经典 PCM WAV {bits}-bit / {selected} kHz；{rate_note}，未提升源信息{}",
            if engine_flac {
                "；按官方明确列出的 WAV 规格保守输出"
            } else {
                ""
            }
        ),
    })
}
fn quality(format: &str, preset: Preset, facts: Option<&Facts>, rate: Option<u32>) -> String {
    if preset == Preset::Original {
        return "保留解包/源文件编码".into();
    }
    let lossy = matches!(format, "MP3" | "M4A" | "AAC" | "OGG" | "OPUS" | "WMA");
    let base = if lossy
        && matches!(
            preset,
            Preset::Wav16
                | Preset::Wav24
                | Preset::Flac
                | Preset::Aiff16
                | Preset::Wavpack
                | Preset::Caf
        ) {
        "有损源转无损编码；不会恢复已丢失的信息"
    } else if lossy
        && matches!(
            preset,
            Preset::Mp3 | Preset::M4a | Preset::Aac | Preset::Ogg | Preset::Opus | Preset::Wma
        )
    {
        "有损音频再次编码，可能进一步损失音质"
    } else if matches!(
        preset,
        Preset::Mp3 | Preset::M4a | Preset::Aac | Preset::Ogg | Preset::Opus | Preset::Wma
    ) {
        "转为有损编码；原版音频信息不能完整保留"
    } else if preset == Preset::Wav24
        && matches!(format, "FLAC" | "WAV")
        && facts
            .and_then(|f| f.bits_per_sample)
            .is_some_and(|b| b <= 16)
    {
        "源文件最多 16-bit；封装为 24-bit WAV 不会增加源信息"
    } else {
        "转换完成"
    };
    let mut note = base.to_string();
    if let Some(facts) = facts {
        if matches!(preset, Preset::Wav16 | Preset::Aiff16)
            && facts.bits_per_sample.is_some_and(|bits| bits > 16)
        {
            note += "；降为 16-bit，减少采样精度";
        }
        if let Some(target) = rate.filter(|r| *r != facts.sample_rate) {
            note += &format!(
                "；{} → {} kHz，{}",
                khz(facts.sample_rate),
                khz(target),
                if target < facts.sample_rate {
                    "降采样"
                } else {
                    "升采样不会增加源信息"
                }
            );
        }
    }
    note
}
/// Shared by the native controls and the conversion planner, before an encoder starts.
pub fn validate_manual_rate(preset: Preset, rate: Option<u32>) -> Result<()> {
    ensure!(
        matches!(rate, None | Some(44100 | 48000 | 88200 | 96000)),
        "采样率请选择来源、44.1、48、88.2 或 96 kHz"
    );
    if preset == Preset::Opus {
        ensure!(
            matches!(rate, None | Some(48000)),
            "OPUS 固定使用 48 kHz，请选择 48 kHz"
        );
    }
    if matches!(preset, Preset::Mp3 | Preset::Wma) {
        ensure!(
            matches!(rate, None | Some(44100 | 48000)),
            "此编码器不支持所选采样率，请选择来源、44.1 或 48 kHz"
        );
    }
    Ok(())
}
pub fn make(
    request: &Request,
    format: &str,
    facts: Option<Facts>,
    request_hash: String,
) -> Result<Plan> {
    ensure!(
        request.request_id.len() == 32 && request.request_id.bytes().all(|c| c.is_ascii_hexdigit()),
        "conversion request ID invalid"
    );
    if request.device.is_none() {
        validate_manual_rate(request.preset, request.sample_rate)?;
    }
    ensure!(
        matches!(
            format,
            "MP3"
                | "FLAC"
                | "WAV"
                | "AIF"
                | "AIFF"
                | "M4A"
                | "AAC"
                | "OGG"
                | "OPUS"
                | "WMA"
                | "WV"
                | "CAF"
                | "APE"
        ),
        "unsupported decoded source format"
    );
    let decision = request
        .device
        .map(|device| {
            resolve(
                device,
                format,
                facts
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("device source facts missing"))?,
            )
        })
        .transpose()?;
    let preset =
        decision
            .as_ref()
            .map(|d| d.preset)
            .unwrap_or(if request.preset == Preset::CdjCompatible {
                if format == "MP3" {
                    Preset::Original
                } else {
                    Preset::Wav16
                }
            } else {
                request.preset
            });
    let rate = if preset == Preset::Opus {
        Some(48000)
    } else if preset == Preset::Original {
        None
    } else {
        decision.as_ref().and_then(|d| d.sample_rate).or(
            if request.preset == Preset::CdjCompatible {
                Some(44100)
            } else {
                request.sample_rate
            },
        )
    };
    if matches!(preset, Preset::Mp3 | Preset::Wma) && rate.is_none() {
        if let Some(facts) = &facts {
            validate_manual_rate(preset, Some(facts.sample_rate))?;
        }
    }
    let (extension, codec) = match preset {
        Preset::Original => (format!(".{}", format.to_lowercase()), None),
        Preset::Wav16 => (".wav".into(), Some("pcm_s16le")),
        Preset::Wav24 => (".wav".into(), Some("pcm_s24le")),
        Preset::Mp3 => (".mp3".into(), Some("libmp3lame")),
        Preset::Flac => (".flac".into(), Some("flac")),
        Preset::Aiff16 => (".aiff".into(), Some("pcm_s16be")),
        Preset::M4a => (".m4a".into(), Some("aac")),
        Preset::Aac => (".aac".into(), Some("aac")),
        Preset::Ogg => (".ogg".into(), Some("libvorbis")),
        Preset::Opus => (".opus".into(), Some("libopus")),
        Preset::Wma => (".wma".into(), Some("wmav2")),
        Preset::Wavpack => (".wv".into(), Some("wavpack")),
        Preset::Caf => (".caf".into(), Some("pcm_s24le")),
        Preset::CdjCompatible => bail!("unresolved compatibility preset"),
    };
    let mut args = Vec::new();
    if let Some(codec) = codec {
        args.extend(["-c:a".into(), codec.into()]);
        if preset == Preset::Mp3 {
            args.extend(["-b:a".into(), "320k".into()]);
        }
        if matches!(preset, Preset::M4a | Preset::Aac) {
            args.extend(["-b:a".into(), "256k".into()]);
        }
        if matches!(preset, Preset::Opus | Preset::Wma) {
            args.extend(["-b:a".into(), "192k".into()]);
        }
        if preset == Preset::Ogg {
            args.extend(["-q:a".into(), "5".into()]);
        }
        if preset == Preset::Wavpack {
            args.extend(["-frame_size".into(), "4096".into()]);
        }
        if let Some(rate) = rate {
            args.extend(["-ar".into(), rate.to_string()]);
        }
    }
    let note = if let Some(decision) = decision {
        decision.note
    } else if request.preset == Preset::CdjCompatible {
        if format == "MP3" {
            "CDJ 兼容：保留原 MP3；转 WAV 不会恢复音质".into()
        } else {
            format!(
                "CDJ 兼容：{format} → PCM WAV 16-bit / 44.1 kHz{}",
                if matches!(format, "AAC" | "OGG" | "OPUS" | "WMA") {
                    "；有损源不会恢复信息"
                } else {
                    ""
                }
            )
        }
    } else {
        quality(format, preset, facts.as_ref(), rate)
    };
    Ok(Plan {
        schema: "mixtape.conversion-plan.v1",
        request_sha256: request_hash,
        request_id: request.request_id.clone(),
        source_path: request.source_path.clone(),
        source_format: format.into(),
        requested_preset: request.preset,
        requested_rate: request.sample_rate,
        device: request.device,
        effective_preset: preset,
        sample_rate: rate,
        extension,
        audio_arguments: args,
        ensure_classic_pcm_wav: matches!(preset, Preset::Wav16 | Preset::Wav24),
        note,
        source_facts: facts,
        name_input: request.name_input.clone(),
        output_name_override: request.output_name_override.clone(),
    })
}
pub(crate) fn from_file_with_lease(path: &Path) -> Result<(Plan, File)> {
    crate::cover_sync::no_links(path)?;
    let request_file = File::open(path)?;
    ensure!(
        request_file.metadata()?.len() <= 256 * 1024,
        "conversion request too large"
    );
    let mut data = Vec::new();
    request_file.take(256 * 1024 + 1).read_to_end(&mut data)?;
    ensure!(data.len() <= 256 * 1024, "conversion request grew");
    let request: Request = serde_json::from_slice(&data)?;
    ensure!(
        request.source_path.is_absolute(),
        "absolute decoded source path required"
    );
    ensure!(
        request.name_input.as_ref().is_none_or(|p| p.is_absolute()),
        "absolute original naming path required"
    );
    // Ordinary read-only audio paths retain v13 behavior, including file links.
    // NCM and all database writer paths keep their existing stricter guards.
    ensure!(request.source_path.is_file(), "source audio file missing");
    let format = request
        .source_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_uppercase();
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let mut source = options.open(&request.source_path)?;
    let format = conversion_probe::container(&mut source, &format)?;
    let needs_probe = request.device.is_some() || matches!(format.as_str(), "MP3" | "FLAC" | "WAV");
    let facts = if needs_probe {
        let parsed = conversion_probe::read(&mut source, &format);
        if request.device.is_some() {
            Some(parsed?)
        } else {
            parsed.ok()
        }
    } else {
        None
    };
    let plan = make(
        &request,
        &format,
        facts,
        format!("{:x}", Sha256::digest(&data)),
    )?;
    Ok((plan, source))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Requires an independently generated archived C# policy oracle"]
    fn archived_csharp_policy_oracle() {
        let path = std::env::var("MIXTAPE_POLICY_ORACLE").expect("explicit oracle file required");
        let data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let cases = data.as_array().unwrap();
        assert!(cases.len() >= 10000);
        for (index, case) in cases.iter().enumerate() {
            let device: Device = serde_json::from_value(case["Device"].clone()).unwrap();
            let facts: Facts = serde_json::from_value(case["Facts"].clone()).unwrap();
            let actual = resolve(device, case["Format"].as_str().unwrap(), &facts);
            if let Some(error) = case["Error"].as_str() {
                assert_eq!(
                    actual.unwrap_err().to_string(),
                    error,
                    "case {index}: {case}"
                );
            } else {
                assert_eq!(
                    serde_json::to_value(actual.unwrap()).unwrap(),
                    case["Decision"],
                    "case {index}: {case}"
                );
            }
        }
        println!("POLICY_ORACLE_CASES={}", cases.len());
    }
    fn request(preset: Preset) -> Request {
        Request {
            request_id: "0".repeat(32),
            source_path: "F:/music/source.flac".into(),
            preset,
            sample_rate: None,
            device: None,
            name_input: None,
            output_name_override: None,
        }
    }
    #[test]
    fn manual_lossless_high_rates_and_opus_fixed_rate() {
        for preset in [
            Preset::Wav16,
            Preset::Wav24,
            Preset::Flac,
            Preset::Aiff16,
            Preset::Wavpack,
            Preset::Caf,
        ] {
            for rate in [88200, 96000] {
                let mut r = request(preset);
                r.sample_rate = Some(rate);
                assert_eq!(
                    make(&r, "WAV", None, "test".into()).unwrap().sample_rate,
                    Some(rate)
                );
            }
        }
        assert_eq!(
            make(&request(Preset::Opus), "MP3", None, "test".into())
                .unwrap()
                .sample_rate,
            Some(48000)
        );
        let mut opus = request(Preset::Opus);
        opus.sample_rate = Some(44100);
        assert!(make(&opus, "MP3", None, "test".into())
            .unwrap_err()
            .to_string()
            .contains("48 kHz"));
        for preset in [Preset::Mp3, Preset::Wma] {
            let mut r = request(preset);
            r.sample_rate = Some(96000);
            assert!(make(&r, "WAV", None, "test".into())
                .unwrap_err()
                .to_string()
                .contains("采样率"));
        }
    }
    #[test]
    fn encoder_arguments_and_truthful_quality_note() {
        let mp3 = make(&request(Preset::Mp3), "MP3", None, "test".into()).unwrap();
        assert_eq!(mp3.audio_arguments, ["-c:a", "libmp3lame", "-b:a", "320k"]);
        assert!(mp3.note.contains("再次编码"));
        let mut r = request(Preset::Wav24);
        r.sample_rate = Some(48000);
        let p = make(
            &r,
            "FLAC",
            Some(Facts {
                sample_rate: 44100,
                bits_per_sample: Some(16),
                channels: 2,
                classic_pcm_wav: true,
            }),
            "test".into(),
        )
        .unwrap();
        assert_eq!(p.audio_arguments, ["-c:a", "pcm_s24le", "-ar", "48000"]);
        assert!(p.note.contains("不会增加源信息") && p.ensure_classic_pcm_wav);
        assert!(make(&request(Preset::Wav16), "MP3", None, "test".into())
            .unwrap()
            .note
            .contains("不会恢复"));
    }
    #[test]
    fn purchased_pcm_conversion_notes_explain_information_loss() {
        let facts = Facts {
            sample_rate: 96000,
            bits_per_sample: Some(24),
            channels: 2,
            classic_pcm_wav: true,
        };
        let mut r = request(Preset::Wav16);
        r.sample_rate = Some(44100);
        let p = make(&r, "WAV", Some(facts.clone()), "test".into()).unwrap();
        assert!(p.note.contains("16-bit") && p.note.contains("降采样"));
        r.preset = Preset::Mp3;
        assert!(make(&r, "WAV", Some(facts), "test".into())
            .unwrap()
            .note
            .contains("有损编码"));
        r.preset = Preset::Wav24;
        r.sample_rate = Some(48000);
        let p = make(
            &r,
            "WAV",
            Some(Facts {
                sample_rate: 44100,
                bits_per_sample: Some(16),
                channels: 2,
                classic_pcm_wav: true,
            }),
            "test".into(),
        )
        .unwrap();
        assert!(p.note.contains("不会增加") && p.note.contains("升采样"));
    }
    #[test]
    fn device_preserves_bit_depth_and_never_upsamples() {
        let facts = Facts {
            sample_rate: 96000,
            bits_per_sample: Some(24),
            channels: 2,
            classic_pcm_wav: true,
        };
        let p = resolve(Device::Cdj2000, "FLAC", &facts).unwrap();
        assert_eq!((p.preset, p.sample_rate), (Preset::Wav24, Some(48000)));
        assert_eq!(
            resolve(Device::Cdj2000Nxs2, "FLAC", &facts).unwrap().preset,
            Preset::Original
        );
        assert!(resolve(
            Device::XdjRx2,
            "FLAC",
            &Facts {
                sample_rate: 32000,
                ..facts.clone()
            }
        )
        .is_err());
        assert!(resolve(
            Device::Cdj3000,
            "MP3",
            &Facts {
                sample_rate: 32000,
                ..facts
            }
        )
        .is_err());
    }
    #[test]
    fn original_and_compatibility_ignore_inapplicable_rate() {
        let mut r = request(Preset::Original);
        r.sample_rate = Some(48000);
        let p = make(&r, "AIF", None, "test".into()).unwrap();
        assert_eq!(p.extension, ".aif");
        assert!(p.audio_arguments.is_empty() && p.sample_rate.is_none());
        r.preset = Preset::CdjCompatible;
        let p = make(&r, "FLAC", None, "test".into()).unwrap();
        assert_eq!(p.sample_rate, Some(44100));
        r.device = Some(Device::Cdj3000);
        let p = make(
            &r,
            "FLAC",
            Some(Facts {
                sample_rate: 96000,
                bits_per_sample: Some(24),
                channels: 2,
                classic_pcm_wav: true,
            }),
            "test".into(),
        )
        .unwrap();
        assert!(p.audio_arguments.is_empty());
    }
    #[test]
    fn invalid_requests_fail_before_encoding() {
        let mut r = request(Preset::Original);
        r.sample_rate = Some(192000);
        assert!(make(&r, "WAV", None, "test".into()).is_err());
        r.sample_rate = None;
        r.request_id = "wrong".into();
        assert!(make(&r, "WAV", None, "test".into()).is_err());
        r.request_id = "0".repeat(32);
        r.device = Some(Device::Cdj3000);
        assert!(make(&r, "WAV", None, "test".into()).is_err());
    }
}
