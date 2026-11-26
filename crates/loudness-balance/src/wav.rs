//! Minimal, dependency-free RIFF/WAVE reader and 24-bit writer.
//!
//! The legacy P5 (Python) implementation leaned on `soundfile`/libsndfile for
//! WAV inspection, plain-PCM rewriting and the sample-exact constant-gain check.
//! The offline vendored set has neither `hound` nor `lofty` available (see
//! findings/D9), so this module implements exactly the subset that is needed:
//!
//! * `read_wav`     - chunk walk + PCM `fmt ` facts + every non-audio chunk,
//! * `FramesReader` - streaming f64 sample decoding (16/24/32-bit LE PCM),
//! * `write_clean_wav` - a clean 24-bit PCM WAV that carries over the source's
//!   non-audio chunks (ID3/LIST/...) verbatim and copies the data chunk byte for
//!   byte — used for the "plain PCM" pass the legacy code did with libsndfile.
//!
//! Nothing here changes samples: the only sample maths lives in `lib.rs`
//! (`verify_constant_gain`) and is deliberately integer-domain / exact.

use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// WAVE `fmt ` chunk format tag for plain little-endian PCM.
pub const WAVE_FORMAT_PCM: u16 = 1;
/// WAVE `fmt ` chunk format tag for `WAVE_FORMAT_EXTENSIBLE`.
pub const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// Sample rates accepted by the balancer — the legacy contract verbatim
/// ("工具只接受 44.1/48 kHz、立体声、16/24-bit PCM WAV"), i.e. the gate the old
/// `wav_info()` applied.
pub const SUPPORTED_RATES: [u32; 2] = [44_100, 48_000];

/// Tag names whose presence marks metadata that goes stale once the level
/// changes; the legacy `_carry_id3` dropped exactly these frames.
const STALE_LOUDNESS_MARKERS: [&[u8]; 4] = [b"RVA2", b"RVAD", b"REPLAYGAIN", b"R128_"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WavInfo {
    pub samplerate: u32,
    pub channels: u16,
    pub bits: u16,
    pub frames: u64,
    /// `PCM_16` / `PCM_24` / `PCM_32` — same spelling as the legacy receipts.
    pub subtype: String,
}

impl WavInfo {
    pub fn block_align(&self) -> u64 {
        (self.channels as u64) * ((self.bits as u64 + 7) / 8)
    }
}

#[derive(Debug, Clone)]
pub struct Chunk {
    pub id: [u8; 4],
    pub offset: u64,
    pub size: u64,
}

impl Chunk {
    pub fn name(&self) -> String {
        String::from_utf8_lossy(&self.id).to_string()
    }
}

#[derive(Debug, Clone)]
pub struct Wav {
    pub path: String,
    pub bytes: u64,
    pub info: WavInfo,
    /// Every chunk except `fmt ` and `data`, in file order.
    pub extra_chunks: Vec<Chunk>,
    pub data_offset: u64,
    pub data_size: u64,
}

impl Wav {
    /// Read one chunk into memory, guarding against absurd sizes.
    pub fn read_chunk(&self, chunk: &Chunk) -> Result<Vec<u8>, String> {
        const MAX_CHUNK: u64 = 64 * 1024 * 1024;
        if chunk.size > MAX_CHUNK {
            return Err(format!(
                "metadata chunk {} is too large to carry ({} bytes)",
                chunk.name(),
                chunk.size
            ));
        }
        let mut file = File::open(&self.path)
            .map_err(|e| format!("cannot reopen {} to read chunk: {e}", self.path))?;
        file.seek(SeekFrom::Start(chunk.offset))
            .map_err(|e| format!("cannot seek {}: {e}", self.path))?;
        let mut buf = vec![0u8; chunk.size as usize];
        file.read_exact(&mut buf)
            .map_err(|e| format!("cannot read chunk {} of {}: {e}", chunk.name(), self.path))?;
        Ok(buf)
    }
}

fn le_u16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}
fn le_u32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// Walk the RIFF chunks and collect the PCM facts plus the metadata chunks.
pub fn read_wav(path: &Path) -> Result<Wav, String> {
    let file = File::open(path).map_err(|e| format!("cannot open WAV {}: {e}", path.display()))?;
    let bytes = file
        .metadata()
        .map_err(|e| format!("cannot stat {}: {e}", path.display()))?
        .len();
    let mut file = file;
    if bytes < 12 {
        return Err(format!(
            "{} is too small to be a RIFF/WAVE file",
            path.display()
        ));
    }
    let mut head = [0u8; 12];
    file.read_exact(&mut head)
        .map_err(|e| format!("cannot read the RIFF header of {}: {e}", path.display()))?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return Err(format!("{} is not a RIFF/WAVE file", path.display()));
    }
    if &head[4..8] == b"RF64" {
        return Err(format!(
            "{} is an RF64/BW64 file; only ordinary RIFF WAVE is supported",
            path.display()
        ));
    }

    let mut fmt: Option<(u16, u16, u32, u16)> = None; // tag, channels, rate, bits
    let mut extra_chunks = Vec::new();
    let mut data: Option<(u64, u64)> = None;
    let mut pos: u64 = 12;
    while pos + 8 <= bytes {
        file.seek(SeekFrom::Start(pos))
            .map_err(|e| format!("cannot seek {}: {e}", path.display()))?;
        let mut header = [0u8; 8];
        if file.read_exact(&mut header).is_err() {
            break;
        }
        let id = [header[0], header[1], header[2], header[3]];
        let declared = le_u32(&header[4..8]) as u64;
        let body = pos + 8;
        let available = bytes.saturating_sub(body);
        match &id {
            b"fmt " => {
                let take = declared.min(available).min(64) as usize;
                let mut buf = vec![0u8; take];
                file.read_exact(&mut buf)
                    .map_err(|e| format!("cannot read the fmt chunk of {}: {e}", path.display()))?;
                if take < 16 {
                    return Err(format!("{} has a truncated fmt chunk", path.display()));
                }
                let mut tag = le_u16(&buf[0..2]);
                let channels = le_u16(&buf[2..4]);
                let rate = le_u32(&buf[4..8]);
                let mut bits = le_u16(&buf[14..16]);
                if tag == WAVE_FORMAT_EXTENSIBLE {
                    // WAVEFORMATEXTENSIBLE: cbSize(2) + valid bits(2) + mask(4) + GUID(16)
                    if take < 16 + 24 {
                        return Err(format!(
                            "{} claims WAVE_FORMAT_EXTENSIBLE but has no extension",
                            path.display()
                        ));
                    }
                    let _cb = le_u16(&buf[16..18]);
                    let valid_bits = le_u16(&buf[18..20]);
                    let guid = &buf[24..40];
                    if le_u16(&guid[0..2]) != WAVE_FORMAT_PCM
                        || guid[2..16]
                            != [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]
                    {
                        return Err(format!(
                            "{} is not PCM (WAVE_FORMAT_EXTENSIBLE sub-format is not PCM)",
                            path.display()
                        ));
                    }
                    tag = WAVE_FORMAT_PCM;
                    if valid_bits != 0 {
                        bits = valid_bits;
                    }
                }
                fmt = Some((tag, channels, rate, bits));
            }
            b"data" => {
                // Keep the declared size unless the file is short (truncated or
                // 0xFFFFFFFF streaming placeholders); the frame count follows.
                let size = declared.min(available);
                data = Some((body, size));
            }
            _ => extra_chunks.push(Chunk {
                id,
                offset: body,
                size: declared.min(available),
            }),
        }
        let step = 8u64.saturating_add(declared).saturating_add(declared & 1);
        if step == 0 {
            break;
        }
        pos = pos.saturating_add(step);
    }

    let (tag, channels, rate, bits) =
        fmt.ok_or_else(|| format!("{} has no fmt chunk", path.display()))?;
    let (data_offset, data_size) =
        data.ok_or_else(|| format!("{} has no data chunk", path.display()))?;
    if tag != WAVE_FORMAT_PCM {
        return Err(format!(
            "{} is not PCM audio (format tag {tag}); only PCM WAV is supported",
            path.display()
        ));
    }
    if channels != 2 {
        return Err(format!(
            "{} has {channels} channel(s); only stereo PCM WAV is supported",
            path.display()
        ));
    }
    if !matches!(bits, 16 | 24) {
        return Err(format!(
            "{} is {bits}-bit; only stereo PCM 16/24-bit WAV at 44.1/48 kHz is supported",
            path.display()
        ));
    }
    if !SUPPORTED_RATES.contains(&rate) {
        return Err(format!(
            "{} is {} Hz; only stereo PCM 16/24-bit WAV at 44.1/48 kHz is supported",
            path.display(),
            rate
        ));
    }
    let block_align = (channels as u64) * ((bits as u64 + 7) / 8);
    if data_size % block_align != 0 {
        return Err(format!(
            "{} has a data chunk of {data_size} bytes that is not a whole number of {block_align}-byte frames",
            path.display()
        ));
    }
    let info = WavInfo {
        samplerate: rate,
        channels,
        bits,
        frames: data_size / block_align,
        subtype: format!("PCM_{bits}"),
    };
    Ok(Wav {
        path: path.display().to_string(),
        bytes,
        info,
        extra_chunks,
        data_offset,
        data_size,
    })
}

/// Streaming reader that turns interleaved PCM into f64 samples in [-1, 1).
///
/// Scaling matches libsndfile's `float64` read used by the legacy code:
/// 16-bit `/32768`, 24-bit `/8388608`, 32-bit `/2147483648`.
pub struct FramesReader {
    file: File,
    bits: u16,
    channels: u16,
    remaining_frames: u64,
    raw: Vec<u8>,
}

impl FramesReader {
    pub fn open(wav: &Wav) -> Result<Self, String> {
        let mut file =
            File::open(&wav.path).map_err(|e| format!("cannot open {}: {e}", wav.path))?;
        file.seek(SeekFrom::Start(wav.data_offset))
            .map_err(|e| format!("cannot seek {}: {e}", wav.path))?;
        Ok(FramesReader {
            file,
            bits: wav.info.bits,
            channels: wav.info.channels,
            remaining_frames: wav.info.frames,
            raw: Vec::new(),
        })
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Read up to `frames` frames into `out` (interleaved, cleared first).
    /// Returns the number of frames actually read.
    pub fn read_frames(&mut self, frames: usize, out: &mut Vec<f64>) -> Result<usize, String> {
        out.clear();
        let want = frames.min(self.remaining_frames as usize);
        if want == 0 {
            return Ok(0);
        }
        let width = ((self.bits as usize) + 7) / 8;
        let need = want * width * (self.channels as usize);
        self.raw.resize(need, 0);
        self.file
            .read_exact(&mut self.raw)
            .map_err(|e| format!("audio data ended early or is unreadable: {e}"))?;
        out.reserve(need);
        for frame in self.raw.chunks_exact(width * self.channels as usize) {
            for sample in frame.chunks_exact(width) {
                out.push(match (self.bits, width) {
                    (16, _) => f64::from(i16::from_le_bytes([sample[0], sample[1]])) / 32_768.0,
                    (24, _) => {
                        let raw = (i32::from(sample[0]))
                            | (i32::from(sample[1]) << 8)
                            | (i32::from(sample[2]) << 16);
                        let signed = (raw << 8) >> 8; // sign-extend 24 -> 32 bit
                        f64::from(signed) / 8_388_608.0
                    }
                    _ => {
                        f64::from(i32::from_le_bytes([
                            sample[0], sample[1], sample[2], sample[3],
                        ])) / 2_147_483_648.0
                    }
                });
            }
        }
        self.remaining_frames -= want as u64;
        Ok(want)
    }
}

/// Does this chunk carry level-dependent metadata that must not be copied?
pub fn has_stale_loudness_metadata(bytes: &[u8]) -> bool {
    let upper: Vec<u8> = bytes.iter().map(|b| b.to_ascii_uppercase()).collect();
    STALE_LOUDNESS_MARKERS
        .iter()
        .any(|marker| upper.windows(marker.len()).any(|w| w == *marker))
}

fn chunk_bytes(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len() + 1);
    out.extend_from_slice(id);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    if body.len() % 2 == 1 {
        out.push(0);
    }
    out
}

/// Write a clean 24-bit PCM WAV: `fmt ` + carried metadata chunks + the audio
/// data copied byte for byte out of `source_data`.
///
/// `create_new(true)` is deliberate: an existing destination is a hard error so
/// an output file can never be overwritten.
pub fn write_clean_wav(
    dest: &Path,
    info: &WavInfo,
    carried: &[(&[u8; 4], Vec<u8>)],
    source_data: &Path,
    source_data_offset: u64,
    source_data_size: u64,
) -> Result<u64, String> {
    let mut fmt = Vec::with_capacity(16);
    fmt.extend_from_slice(&WAVE_FORMAT_PCM.to_le_bytes());
    fmt.extend_from_slice(&info.channels.to_le_bytes());
    fmt.extend_from_slice(&info.samplerate.to_le_bytes());
    let block_align = (info.channels as u32) * 3;
    fmt.extend_from_slice(&(info.samplerate * block_align).to_le_bytes()); // avg bytes/s
    fmt.extend_from_slice(&(block_align as u16).to_le_bytes());
    fmt.extend_from_slice(&24u16.to_le_bytes());

    let mut payload: Vec<u8> = Vec::new();
    payload.extend_from_slice(&chunk_bytes(b"fmt ", &fmt));
    for (id, body) in carried {
        payload.extend_from_slice(&chunk_bytes(id, body));
    }
    let data_chunk_header = {
        let mut h = Vec::with_capacity(8);
        h.extend_from_slice(b"data");
        h.extend_from_slice(&(source_data_size as u32).to_le_bytes());
        h
    };
    payload.extend_from_slice(&data_chunk_header);
    let pad = source_data_size % 2;
    let riff_size = 4 + payload.len() as u64 + pad;

    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map_err(|e| {
            format!(
                "cannot create {} (an existing file is never overwritten): {e}",
                dest.display()
            )
        })?;
    out.write_all(b"RIFF")
        .and_then(|_| out.write_all(&(riff_size as u32).to_le_bytes()))
        .and_then(|_| out.write_all(b"WAVE"))
        .and_then(|_| out.write_all(&payload))
        .map_err(|e| format!("cannot write the header of {}: {e}", dest.display()))?;

    let mut src = File::open(source_data)
        .map_err(|e| format!("cannot open {} for sample copy: {e}", source_data.display()))?;
    src.seek(SeekFrom::Start(source_data_offset))
        .map_err(|e| format!("cannot seek {}: {e}", source_data.display()))?;
    let mut remaining = source_data_size;
    let mut buf = vec![0u8; 1 << 20];
    while remaining > 0 {
        let want = buf.len().min(remaining as usize);
        let read = src
            .read(&mut buf[..want])
            .map_err(|e| format!("cannot read samples from {}: {e}", source_data.display()))?;
        if read == 0 {
            return Err(format!(
                "source data ended early while copying samples from {}",
                source_data.display()
            ));
        }
        out.write_all(&buf[..read])
            .map_err(|e| format!("cannot write samples to {}: {e}", dest.display()))?;
        remaining -= read as u64;
    }
    if pad == 1 {
        out.write_all(&[0])
            .map_err(|e| format!("cannot pad {}: {e}", dest.display()))?;
    }
    out.flush()
        .map_err(|e| format!("cannot flush {}: {e}", dest.display()))?;
    Ok(riff_size + 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_wav() {
        let dir = std::env::temp_dir().join("lb-wav-unit");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("nope.wav");
        std::fs::write(&p, b"not a wav at all").unwrap();
        let err = read_wav(&p).unwrap_err();
        assert!(err.contains("not a RIFF/WAVE"), "{err}");
    }

    #[test]
    fn stale_marker_detection() {
        assert!(has_stale_loudness_metadata(b"\x00RVA2\x00"));
        assert!(has_stale_loudness_metadata(b"replaygain_track_gain"));
        assert!(!has_stale_loudness_metadata(b"ID3\x04\x00\x00TIT2"));
    }
}
