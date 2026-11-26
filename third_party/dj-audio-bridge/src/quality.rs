use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read};
use std::{path::Path, process::Command};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Quality {
    pub schema: String,
    pub input_sha256: String,
    pub codec: String,
    pub codec_class: String,
    pub container: String,
    pub normalized_extension: String,
    pub sample_rate: u32,
    pub channels: usize,
    pub bit_depth: Option<u32>,
    pub bitrate_kbps: Option<f64>,
    pub duration_seconds: Option<f64>,
    pub effective_grid_bits: Option<u32>,
    pub active_samples: usize,
    pub sampled_windows: usize,
    pub cutoff_hz: Option<f64>,
    pub edge_hz: Option<f64>,
    pub edge_drop_db: Option<f64>,
    pub peak_dbfs: Option<f64>,
    pub clipped_samples: usize,
    pub name_matches_content: bool,
    pub assessment: String,
    pub limitations: String,
    pub spectral_windows: Vec<WindowEvidence>,
    pub bitrate_measurement: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct WindowEvidence {
    pub start_seconds: f64,
    pub active_samples: usize,
    pub cutoff_hz: Option<f64>,
    pub edge_hz: Option<f64>,
    pub edge_drop_db: Option<f64>,
}
pub use crate::quality_signal::{signal, Signal};

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|x| x.is_finite())
}
fn child(exe: &Path, args: &[String]) -> Result<Vec<u8>> {
    let mut command = Command::new(exe);
    command.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let output = command.output()?;
    ensure!(output.status.success(), "quality decoder failed");
    Ok(output.stdout)
}
pub fn inspect(input: &Path, ffmpeg: &Path, ffprobe: &Path) -> Result<Quality> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let mut source = options.open(input)?;
    let json=child(ffprobe,&["-v","error","-select_streams","a:0","-show_entries","stream=codec_name,sample_rate,channels,bits_per_raw_sample,bits_per_sample,bit_rate,duration:format=format_name,duration","-of","json"].iter().map(|s|s.to_string()).chain([input.to_string_lossy().to_string()]).collect::<Vec<_>>())?;
    ensure!(
        json.len() < 4 * 1024 * 1024,
        "quality probe response too large"
    );
    let probe: Value = serde_json::from_slice(&json)?;
    let stream = &probe["streams"][0];
    let codec = stream["codec_name"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no actual audio stream"))?
        .to_string();
    let rate = number(&stream["sample_rate"]).unwrap_or(0.0) as u32;
    let channels = number(&stream["channels"]).unwrap_or(0.0) as usize;
    ensure!(
        rate > 0 && channels > 0,
        "unknown decoded audio specifications"
    );
    let class = if codec.starts_with("pcm_") {
        "PCM"
    } else if matches!(
        codec.as_str(),
        "flac" | "alac" | "wavpack" | "ape" | "tta" | "tak" | "wmalossless"
    ) {
        "Lossless"
    } else if matches!(
        codec.as_str(),
        "mp3"
            | "mp2"
            | "aac"
            | "opus"
            | "vorbis"
            | "wmav1"
            | "wmav2"
            | "wmapro"
            | "amr_nb"
            | "amr_wb"
            | "ac3"
            | "eac3"
    ) {
        "Lossy"
    } else {
        "Unknown"
    };
    // Count actual compressed audio packets instead of trusting a nominal/VBR
    // header or filename as proof of average bitrate.
    let (bitrate, bitrate_measurement) = if class == "Lossy" {
        let mut command = Command::new(ffprobe);
        command
            .args([
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_packets",
                "-show_entries",
                "packet=size,duration_time",
                "-of",
                "compact=p=0:nk=0",
            ])
            .arg(input)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut process = command.spawn()?;
        let reader = BufReader::new(process.stdout.take().unwrap());
        let mut bytes = 0u64;
        let mut seconds = 0.0;
        let mut count = 0usize;
        for line in reader.lines() {
            let line = line?;
            let mut size = None;
            let mut duration = None;
            for item in line.split('|') {
                if let Some((key, value)) = item.split_once('=') {
                    match key {
                        "size" => size = value.parse::<u64>().ok(),
                        "duration_time" => {
                            duration = value
                                .parse::<f64>()
                                .ok()
                                .filter(|v| v.is_finite() && *v > 0.0)
                        }
                        _ => {}
                    }
                }
            }
            if let (Some(size), Some(duration)) = (size, duration) {
                bytes = bytes
                    .checked_add(size)
                    .ok_or_else(|| anyhow::anyhow!("packet size overflow"))?;
                seconds += duration;
                count += 1;
            }
            if count > 10_000_000 {
                let _ = process.kill();
                return Err(anyhow::anyhow!("audio packet count cap exceeded"));
            }
        }
        ensure!(process.wait()?.success(), "audio packet measurement failed");
        (
            if seconds > 0.0 {
                Some(bytes as f64 * 8.0 / seconds / 1000.0)
            } else {
                None
            },
            "audio-packets-size-over-duration".to_string(),
        )
    } else {
        (
            number(&stream["bit_rate"])
                .filter(|b| *b > 0.0)
                .map(|b| b / 1000.0),
            "nominal-stream-specification-not-source-quality".to_string(),
        )
    };
    let bit_depth = if matches!(class, "PCM" | "Lossless") {
        number(&stream["bits_per_raw_sample"])
            .filter(|v| *v > 0.0)
            .or_else(|| number(&stream["bits_per_sample"]).filter(|v| *v > 0.0))
            .map(|v| v as u32)
    } else {
        None
    };
    let duration = number(&stream["duration"]).or_else(|| number(&probe["format"]["duration"]));
    let container = probe["format"]["format_name"]
        .as_str()
        .unwrap_or("unknown")
        .to_string();
    let filename_ext = input
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ext = match container.as_str() {
        "wav" => "wav",
        "flac" => "flac",
        "mp3" => {
            if codec == "mp2" {
                "mp2"
            } else {
                "mp3"
            }
        }
        "aac" => "aac",
        "aiff" => "aiff",
        "ogg" => {
            if codec == "opus" {
                "opus"
            } else {
                "ogg"
            }
        }
        "asf" => "wma",
        "wv" => "wv",
        "ape" => "ape",
        "caf" => "caf",
        "au" => "au",
        "dsf" => "dsf",
        "iff" => "dff",
        "matroska,webm" => "mka",
        x if x.contains("mp4") => "m4a",
        _ => filename_ext.as_str(),
    }
    .to_string();
    let matches = filename_ext == ext
        || matches!(
            (filename_ext.as_str(), ext.as_str()),
            ("aif", "aiff") | ("snd", "au") | ("ogg", "opus")
        );
    let mut windows = Vec::new();
    let mut signals = Vec::new();
    if let Some(total) = duration.filter(|d| *d >= 1.0) {
        if channels <= 2 && rate <= 384000 {
            let seconds = total.min(6.0);
            let count = if total >= 18.0 { 3 } else { 1 };
            for index in 0..count {
                let start = if count == 1 {
                    (total - seconds) / 2.0
                } else {
                    (((index + 1) as f64 / 4.0) * total - seconds / 2.0).clamp(0.0, total - seconds)
                };
                let args = [
                    "-v".into(),
                    "error".into(),
                    "-nostdin".into(),
                    "-ss".into(),
                    format!("{start:.3}"),
                    "-i".into(),
                    input.to_string_lossy().to_string(),
                    "-t".into(),
                    format!("{seconds:.3}"),
                    "-map".into(),
                    "0:a:0".into(),
                    "-c:a".into(),
                    "pcm_s32le".into(),
                    "-f".into(),
                    "s32le".into(),
                    "-".into(),
                ];
                let pcm = child(ffmpeg, &args)?;
                ensure!(pcm.len() <= 20 * 1024 * 1024, "sample cap exceeded");
                let samples: Vec<i32> = pcm
                    .chunks_exact(4)
                    .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
                    .collect();
                signals.push(signal(&samples, rate, channels));
                windows.push(start);
            }
        }
    }
    let active = signals.iter().map(|s| s.active).sum();
    let grid = matches!(class, "PCM" | "Lossless")
        && signals.iter().any(|s| s.active > 1000)
        && signals.iter().filter(|s| s.active > 1000).all(|s| s.grid16);
    let peak = signals.iter().filter_map(|s| s.peak).reduce(f64::max);
    let clipped = signals.iter().map(|s| s.clipped).sum();
    let cutoff = signals.iter().filter_map(|s| s.cutoff).reduce(f64::max);
    let edges: Vec<(f64, f64)> = signals.iter().filter_map(|s| s.edge).collect();
    let consistent = edges.len() >= 2
        && edges.iter().map(|e| e.0).fold(f64::NEG_INFINITY, f64::max)
            - edges.iter().map(|e| e.0).fold(f64::INFINITY, f64::min)
            <= 500.0;
    let edge = edges.first().copied();
    let mut assessment = if class == "Lossy" {
        "已确认有损编码；转为 WAV/FLAC 不会恢复信息".to_string()
    } else if active < 1000 {
        "静音、低响度或抽样不足，来源无法判断".into()
    } else if consistent && edge.is_some_and(|e| (12000.0..=20500.0).contains(&e.0)) {
        "疑似有损转制或人为低通；需试听/对照来源".into()
    } else if consistent && rate >= 88200 && cutoff.is_some_and(|c| c <= 28000.0) {
        "疑似升采样或制作低通；不能确认高解析来源".into()
    } else if edge.is_some() {
        "频谱存在截断线索；抽样不足以确定来源".into()
    } else {
        "未见明显转码迹象；母带来源仍无法确认".into()
    };
    if class == "Lossy"
        && matches!(codec.as_str(), "mp3" | "aac")
        && bitrate.is_some_and(|b| b <= 193.0)
    {
        assessment += &format!(
            "；按实际音频包统计平均约 {:.0} kbps，DJ 用曲可优先试听核查",
            bitrate.unwrap()
        );
    }
    if !matches {
        assessment = "扩展名与实际编码容器不符；".to_string() + &assessment;
    }
    if grid && bit_depth.is_some_and(|b| b > 16) {
        assessment += "；采样值仍落在 16-bit 网格，标注位深未增加有效数值精度";
    }
    let mut hasher = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(Quality{schema:"mixtape.audio-quality.v1".into(),input_sha256:format!("{:x}",hasher.finalize()),codec,codec_class:class.into(),container,normalized_extension:ext,
        sample_rate:rate,channels,bit_depth,bitrate_kbps:bitrate,duration_seconds:duration,
        effective_grid_bits:if grid{Some(16)}else{None},active_samples:active,sampled_windows:windows.len(),cutoff_hz:cutoff,edge_hz:edge.map(|e|e.0),edge_drop_db:edge.map(|e|e.1),peak_dbfs:peak,clipped_samples:clipped,name_matches_content:matches,assessment,
        limitations:"规格由实际音频流解析；频谱为最多三段抽样，不能证明母带真无损或反推原始码率。NCM 等外壳不保证来源真实；AI 可生成高频，频谱完整也不能证明原生无损或排除 AI 增强。16-bit 网格是数值精度线索，抖动、增益及转码会掩盖来源；完整解码由转换流程另行验证。".into(),
        spectral_windows:windows.iter().zip(signals.iter()).map(|(start,s)|WindowEvidence {start_seconds:*start,active_samples:s.active,cutoff_hz:s.cutoff,edge_hz:s.edge.map(|e|e.0),edge_drop_db:s.edge.map(|e|e.1)}).collect(),bitrate_measurement})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pcm_grid_is_evidence_not_header_claim() {
        let pcm: Vec<i32> = (0..50000)
            .map(|i| (((i * 977) % 20000) as i32 - 10000) << 16)
            .collect();
        let measured = signal(&pcm, 44100, 1);
        assert!(
            measured.grid16 && measured.active > 1000,
            "16-bit signal padded to 32 bits must be detected"
        );
    }
    #[test]
    fn silence_is_undetermined() {
        let s = signal(&vec![0; 50000], 96000, 1);
        assert!(s.active == 0 && s.cutoff.is_none() && !s.grid16);
    }
}
