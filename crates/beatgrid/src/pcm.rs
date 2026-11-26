//! 音频解码（只读）与用于拍格估计的轻量降采样。
//!
//! 支持 WAV / AIFF / MP3 / FLAC（symphonia 解码器，`wav`/`aiff`/`pcm`/`mp3`/`flac` 特性）。
//! 只读打开文件，绝不写出任何数据。解码后混单声道 f32；分析前按盒子滤波做整数抽取降采样
//! （仅用于起音包络，不做产音用途）。

use anyhow::{bail, Context, Result};
use std::path::Path;
use symphonia::core::audio::{AudioBufferRef, Signal};
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// 分析用降采样目标采样率：22050 Hz 足够起音/节拍估计，且能显著压缩计算量。
pub const ANALYSIS_RATE: u32 = 22_050;

/// 解码结果（单声道 f32，长度 = 采样点数）。
#[derive(Debug, Clone)]
pub struct DecodedAudio {
    /// 解码后的单声道采样（原始采样率）。
    pub samples: Vec<f32>,
    /// 源文件采样率。
    pub sample_rate: u32,
    /// 源声道数（已混单）。
    pub channels: usize,
    /// 解码时长（秒，按源采样率折算）。
    pub duration_secs: f64,
    /// 是否因 `max_seconds` 截断。
    pub truncated: bool,
}

impl DecodedAudio {
    /// 抽到 [`ANALYSIS_RATE`]（或更低的整数抽取率）并返回 `(样本, 采样率)`。
    pub fn analysis_downsample(&self) -> (Vec<f32>, u32) {
        decimate_to(&self.samples, self.sample_rate, ANALYSIS_RATE)
    }
}

/// 打开并解码整个文件（`max_seconds = None` 为全曲）。
pub fn decode_mono(path: &Path) -> Result<DecodedAudio> {
    decode_mono_limited(path, None)
}

/// 打开并解码（可限长，`max_seconds` 之后停止解码）。
pub fn decode_mono_limited(path: &Path, max_seconds: Option<f64>) -> Result<DecodedAudio> {
    let file = std::fs::File::open(path).with_context(|| format!("打开失败 {}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions {
                // 关闭校验以免个别非标准头直接失败；解码错误仍会显式上报。
                enable_gapless: true,
                ..Default::default()
            },
            &MetadataOptions::default(),
        )
        .with_context(|| format!("无法识别的音频容器 {}", path.display()))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .context("没有可解码的音轨")?;
    let track_id = track.id;
    let sample_rate = track
        .codec_params
        .sample_rate
        .context("容器未声明采样率")?;

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .context("创建解码器失败")?;

    let limit_frames = max_seconds.map(|s| (s * sample_rate as f64) as u64);
    let mut samples: Vec<f32> = Vec::new();
    let mut channels = 0usize;
    let mut truncated = false;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(symphonia::core::errors::Error::IoError(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(symphonia::core::errors::Error::ResetRequired) => break,
            Err(e) => bail!("读取数据包失败: {e}"),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(symphonia::core::errors::Error::IoError(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(e) => bail!("解码失败: {e}"),
        };
        channels = decoded.spec().channels.count();
        push_mono(&decoded, &mut samples);
        if let Some(limit) = limit_frames {
            if samples.len() as u64 >= limit {
                samples.truncate(limit as usize);
                truncated = true;
                break;
            }
        }
    }

    if samples.is_empty() {
        bail!("解码结果为空（无 PCM 数据）");
    }
    let duration_secs = samples.len() as f64 / sample_rate as f64;
    Ok(DecodedAudio {
        samples,
        sample_rate,
        channels: channels.max(1),
        duration_secs,
        truncated,
    })
}

/// 把任意采样格式的解码缓冲混成单声道 f32（各声道等权平均）。
fn push_mono(buf: &AudioBufferRef<'_>, out: &mut Vec<f32>) {
    let frames = buf.frames();
    let n_ch = buf.spec().channels.count().max(1);
    let inv = 1.0f32 / n_ch as f32;
    match buf {
        AudioBufferRef::U8(b) => push_channels(b, n_ch, frames, out, |v| (v as f32 - 128.0) / 128.0, inv),
        AudioBufferRef::U16(b) => {
            push_channels(b, n_ch, frames, out, |v| (v as f32 - 32768.0) / 32768.0, inv)
        }
        AudioBufferRef::U24(b) => push_channels(
            b,
            n_ch,
            frames,
            out,
            |v| (v.inner() as f32 - 8_388_608.0) / 8_388_608.0,
            inv,
        ),
        AudioBufferRef::U32(b) => push_channels(
            b,
            n_ch,
            frames,
            out,
            |v| ((v as f64 - 2_147_483_648.0) / 2_147_483_648.0) as f32,
            inv,
        ),
        AudioBufferRef::S8(b) => push_channels(b, n_ch, frames, out, |v| v as f32 / 128.0, inv),
        AudioBufferRef::S16(b) => push_channels(b, n_ch, frames, out, |v| v as f32 / 32768.0, inv),
        AudioBufferRef::S24(b) => {
            push_channels(b, n_ch, frames, out, |v| v.inner() as f32 / 8_388_608.0, inv)
        }
        AudioBufferRef::S32(b) => push_channels(
            b,
            n_ch,
            frames,
            out,
            |v| (v as f64 / 2_147_483_648.0) as f32,
            inv,
        ),
        AudioBufferRef::F32(b) => push_channels(b, n_ch, frames, out, |v| v, inv),
        AudioBufferRef::F64(b) => push_channels(b, n_ch, frames, out, |v| v as f32, inv),
    }
}

fn push_channels<T, B, F>(
    buf: &B,
    n_ch: usize,
    frames: usize,
    out: &mut Vec<f32>,
    convert: F,
    inv: f32,
) where
    B: std::ops::Deref<Target = symphonia::core::audio::AudioBuffer<T>>,
    T: symphonia::core::sample::Sample + Copy,
    F: Fn(T) -> f32,
{
    out.reserve(frames);
    for f in 0..frames {
        let mut acc = 0.0f32;
        for c in 0..n_ch {
            acc += convert(buf.chan(c)[f]);
        }
        out.push(acc * inv);
    }
}

/// 整数抽取降采样：盒子滤波（factor 个样本求均值）+ 等间隔抽取。
/// `factor = floor(source_rate / target_rate)`，不足 2 时原样返回。
pub fn decimate_to(samples: &[f32], source_rate: u32, target_rate: u32) -> (Vec<f32>, u32) {
    let factor = (source_rate / target_rate.max(1)).max(1) as usize;
    if factor < 2 {
        return (samples.to_vec(), source_rate);
    }
    let out_len = samples.len() / factor;
    let mut out = Vec::with_capacity(out_len);
    let inv = 1.0f32 / factor as f32;
    for i in 0..out_len {
        let mut acc = 0.0f32;
        for k in 0..factor {
            acc += samples[i * factor + k];
        }
        out.push(acc * inv);
    }
    (out, source_rate / factor as u32)
}
