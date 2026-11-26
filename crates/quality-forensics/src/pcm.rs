//! 解码与探针：通过 pinned FFmpeg/ffprobe 子进程做**只读**解码（与仓库扫描器同构）。
//!
//! 说明：本 crate 只调用调用者显式给出的 ffmpeg/ffprobe（`--ffmpeg/--ffprobe`、
//! 环境变量 `HUAIDJ_FFMPEG/HUAIDJ_FFPROBE`，或 PATH 查找），不下载、不联网。

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

impl Tools {
    pub fn from_paths(ffmpeg: Option<PathBuf>, ffprobe: Option<PathBuf>) -> Result<Self> {
        let ffmpeg = ffmpeg
            .or_else(|| std::env::var_os("HUAIDJ_FFMPEG").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("ffmpeg.exe"));
        let ffprobe = ffprobe
            .or_else(|| std::env::var_os("HUAIDJ_FFPROBE").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("ffprobe.exe"));
        Ok(Self { ffmpeg, ffprobe })
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct StreamInfo {
    pub format_name: String,
    pub codec_name: String,
    pub sample_rate_hz: u32,
    pub channels: usize,
    pub declared_bits: Option<u32>,
    pub declared_bits_source: String,
    pub bit_rate_bps: Option<u64>,
    pub duration_s: Option<f64>,
    pub container_lossy: bool,
    pub codec_known_lossy: bool,
    pub codec_known_lossless: bool,
    pub native_float: bool,
}

#[derive(Deserialize)]
struct ProbeStream {
    codec_name: Option<String>,
    sample_rate: Option<String>,
    channels: Option<u32>,
    bits_per_raw_sample: Option<String>,
    bits_per_sample: Option<u32>,
    duration: Option<String>,
    bit_rate: Option<String>,
}

#[derive(Deserialize)]
struct ProbeFormat {
    format_name: Option<String>,
    duration: Option<String>,
    bit_rate: Option<String>,
}

#[derive(Deserialize)]
struct ProbeDoc {
    #[serde(default)]
    streams: Vec<ProbeStream>,
    format: Option<ProbeFormat>,
}

const LOSSY: &[&str] = &[
    "mp3", "mp2", "aac", "ac3", "eac3", "opus", "vorbis", "wmav1", "wmav2", "wmapro", "amrnb",
    "amrwb", "speex", "dts", "cook", "atrac3", "atrac9", "mp1", "musepack", "mpc7", "mpc8", "gsm",
    "adpcm_ms", "adpcm_ima_wav", "adpcm_yamaha", "adpcm_ima_qt", "sbc", "lc3",
];
const LOSSLESS: &[&str] = &[
    "flac", "alac", "ape", "wavpack", "tta", "tak", "shorten", "truehd", "mlp", "pcm_s16le",
    "pcm_s24le", "pcm_s32le", "pcm_s16be", "pcm_s24be", "pcm_s32be", "pcm_u8", "pcm_f32le",
    "pcm_f64le", "pcm_f32be", "pcm_f64be", "pcm_s16le_planar", "pcm_s24le_planar",
    "pcm_s32le_planar", "pcm_f32le_planar", "adpcm", "mp4als", "dst",
];

pub fn probe(tools: &Tools, path: &Path) -> Result<StreamInfo> {
    let out = Command::new(&tools.ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=codec_name,sample_rate,channels,bits_per_raw_sample,bits_per_sample,duration,bit_rate:format=format_name,duration,bit_rate",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("ffprobe launch failed: {}", tools.ffprobe.display()))?;
    if !out.status.success() {
        bail!(
            "ffprobe failed for {}: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let doc: ProbeDoc =
        serde_json::from_slice(&out.stdout).context("ffprobe JSON parse failed")?;
    let s = doc
        .streams
        .first()
        .ok_or_else(|| anyhow!("no audio stream in {}", path.display()))?;
    let codec = s.codec_name.clone().unwrap_or_default();
    let fmt = doc
        .format
        .as_ref()
        .and_then(|f| f.format_name.clone())
        .unwrap_or_default();
    let sample_rate = s
        .sample_rate
        .as_deref()
        .and_then(|v| v.parse::<u32>().ok())
        .ok_or_else(|| anyhow!("no sample_rate in {}", path.display()))?;
    let (declared_bits, declared_bits_source) = match (s.bits_per_raw_sample.as_deref(), s.bits_per_sample) {
        (Some(raw), Some(bps)) if !raw.is_empty() && raw != "0" && bps != 0 => (
            Some(raw.parse::<u32>().unwrap_or(bps).max(bps)),
            "bits_per_raw_sample+bits_per_sample".to_string(),
        ),
        (Some(raw), _) if !raw.is_empty() && raw != "0" => (
            raw.parse::<u32>().ok(),
            "bits_per_raw_sample".to_string(),
        ),
        (_, Some(bps)) if bps != 0 => (Some(bps), "bits_per_sample".to_string()),
        _ => (
            if codec.starts_with("pcm_s") {
                codec
                    .trim_start_matches("pcm_s")
                    .trim_end_matches("le")
                    .trim_end_matches("be")
                    .trim_end_matches("_planar")
                    .parse::<u32>()
                    .ok()
            } else {
                None
            },
            "codec_name".to_string(),
        ),
    };
    let container_lossy = fmt
        .split(',')
        .any(|f| matches!(f, "mp3" | "aac" | "ogg" | "wma" | "ac3" | "dts" | "amr"));
    let native_float = codec.contains("f32") || codec.contains("f64") || codec == "fltp" || codec == "flt";
    Ok(StreamInfo {
        format_name: fmt,
        codec_known_lossy: LOSSY.contains(&codec.as_str()),
        codec_known_lossless: LOSSLESS.contains(&codec.as_str()),
        codec_name: codec,
        sample_rate_hz: sample_rate,
        channels: s.channels.unwrap_or(2) as usize,
        declared_bits,
        declared_bits_source,
        bit_rate_bps: s
            .bit_rate
            .as_deref()
            .and_then(|v| v.parse::<u64>().ok())
            .or_else(|| {
                doc.format
                    .as_ref()
                    .and_then(|f| f.bit_rate.as_deref())
                    .and_then(|v| v.parse::<u64>().ok())
            }),
        duration_s: s
            .duration
            .as_deref()
            .and_then(|v| v.parse::<f64>().ok())
            .or_else(|| {
                doc.format
                    .as_ref()
                    .and_then(|f| f.duration.as_deref())
                    .and_then(|v| v.parse::<f64>().ok())
            }),
        container_lossy,
        native_float,
    })
}

/// 只读解码为 f32le 交错 PCM，按块回调（块内按帧对齐）。
/// `ar`: 强制输出采样率（None = 原生）；`max_seconds`: 只解前 N 秒。
/// 返回解出的总帧数。
pub fn decode_f32(
    tools: &Tools,
    path: &Path,
    ar: Option<u32>,
    max_seconds: Option<f64>,
    mut on_chunk: impl FnMut(&[f32]),
) -> Result<u64> {
    let mut cmd = Command::new(&tools.ffmpeg);
    cmd.args(["-nostdin", "-hide_banner", "-v", "error"]);
    if let Some(t) = max_seconds {
        cmd.args(["-t", &format!("{t:.6}")]);
    }
    cmd.arg("-i").arg(path);
    cmd.args(["-map", "0:a:0", "-f", "f32le", "-acodec", "pcm_f32le"]);
    if let Some(r) = ar {
        cmd.args(["-ar", &r.to_string()]);
    }
    cmd.arg("-");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .with_context(|| format!("ffmpeg launch failed: {}", tools.ffmpeg.display()))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut buf = vec![0u8; 1 << 16];
    let mut carry: Vec<u8> = Vec::new();
    let mut frames: u64 = 0;
    loop {
        let n = stdout.read(&mut buf).context("read ffmpeg stdout failed")?;
        if n == 0 {
            break;
        }
        carry.extend_from_slice(&buf[..n]);
        let usable = carry.len() - (carry.len() % 4);
        if usable == 0 {
            continue;
        }
        let samples: Vec<f32> = carry[..usable]
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let remain = carry.split_off(usable);
        carry = remain;
        frames += (samples.len() / 1) as u64;
        on_chunk(&samples);
    }
    if !carry.is_empty() {
        bail!("fffmpeg output truncated mid-sample ({} stray bytes)", carry.len());
    }
    let status = child.wait().context("ffmpeg wait failed")?;
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        bail!("ffmpeg decode failed ({status}): {}", err.trim());
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lossy_lossless_tables_are_disjoint() {
        for c in LOSSY {
            assert!(!LOSSLESS.contains(c), "codec {c} listed in both tables");
        }
    }
}
