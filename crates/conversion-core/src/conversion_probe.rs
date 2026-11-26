//! Read only the existing FLAC STREAMINFO, MP3 frame or PCM WAV header.
//! Port of the v13 C# probe. This is specification detection, not full decode.
use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Facts {
    pub sample_rate: u32,
    pub bits_per_sample: Option<u16>,
    pub channels: u16,
    pub classic_pcm_wav: bool,
}
fn take<const N: usize>(reader: &mut impl Read) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}
/// Select a known container from bounded bytes before choosing an output suffix.
/// This does not replace the executor's complete audio decode verification.
pub(crate) fn container(reader: &mut (impl Read + Seek), declared: &str) -> Result<String> {
    reader.seek(SeekFrom::Start(0))?;
    let mut prefix = Vec::new();
    reader.take(64).read_to_end(&mut prefix)?;
    let signature = if prefix.starts_with(b"ID3")
        && prefix.len() >= 10
        && prefix[6..10].iter().all(|x| *x < 128)
    {
        let size = 10
            + ((prefix[6] as u64) << 21)
            + ((prefix[7] as u64) << 14)
            + ((prefix[8] as u64) << 7)
            + prefix[9] as u64
            + if prefix[5] & 16 != 0 { 10 } else { 0 };
        let length = reader.seek(SeekFrom::End(0))?;
        ensure!(size <= length, "ID3 元数据长度超出文件");
        reader.seek(SeekFrom::Start(size))?;
        let mut data = Vec::new();
        reader.take(64).read_to_end(&mut data)?;
        data
    } else {
        prefix
    };
    let format = if signature.starts_with(b"OggS") {
        if signature.windows(8).any(|v| v == b"OpusHead") {
            "OPUS"
        } else {
            "OGG"
        }
    } else if signature.starts_with(b"fLaC") {
        "FLAC"
    } else if signature.starts_with(b"wvpk") {
        "WV"
    } else if signature.starts_with(b"caff") {
        "CAF"
    } else if signature.starts_with(b"MAC ") {
        "APE"
    } else if signature.starts_with(b"RIFF") && signature.get(8..12) == Some(b"WAVE") {
        "WAV"
    } else if signature.starts_with(&[
        0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0, 0xaa, 0, 0x62, 0xce, 0x6c,
    ]) {
        "WMA"
    } else if signature.starts_with(b"FORM")
        && matches!(signature.get(8..12), Some(b"AIFF" | b"AIFC"))
    {
        if declared == "AIF" {
            "AIF"
        } else {
            "AIFF"
        }
    } else if signature.get(4..8) == Some(b"ftyp") {
        "M4A"
    } else if signature.len() >= 4
        && signature[0] == 0xff
        && signature[1] & 0xe0 == 0xe0
        && signature[1] & 6 == 2
    {
        "MP3"
    } else if signature.len() >= 4 && signature[0] == 0xff && signature[1] & 0xf6 == 0xf0 {
        "AAC"
    } else {
        declared
    };
    reader.seek(SeekFrom::Start(0))?;
    Ok(format.into())
}
pub fn read(reader: &mut (impl Read + Seek), format: &str) -> Result<Facts> {
    reader.seek(SeekFrom::Start(0))?;
    match format {
        "FLAC" => {
            let b = take::<42>(reader)?;
            ensure!(
                &b[..4] == b"fLaC" && b[4] & 127 == 0 && b[5..8] == [0, 0, 34],
                "FLAC STREAMINFO 头无效"
            );
            let packed = u64::from_be_bytes(b[18..26].try_into()?);
            let rate = ((packed >> 44) & 0xfffff) as u32;
            ensure!((8000..=384000).contains(&rate), "FLAC 采样率异常");
            Ok(Facts {
                sample_rate: rate,
                bits_per_sample: Some(((packed >> 36) & 31) as u16 + 1),
                channels: ((packed >> 41) & 7) as u16 + 1,
                classic_pcm_wav: true,
            })
        }
        "WAV" => {
            let b = take::<12>(reader)?;
            ensure!(&b[..4] == b"RIFF", "WAV RIFF 头无效");
            ensure!(&b[8..] == b"WAVE", "WAV WAVE 头无效");
            let length = reader.seek(SeekFrom::End(0))?;
            reader.seek(SeekFrom::Start(12))?;
            while reader.stream_position()? + 8 <= length {
                let h = take::<8>(reader)?;
                let size = u32::from_le_bytes(h[4..].try_into()?) as u64;
                let start = reader.stream_position()?;
                ensure!(size <= length - start, "WAV chunk 长度异常");
                if &h[..4] == b"fmt " {
                    ensure!((16..=512).contains(&size), "WAV fmt 长度异常");
                    let mut data = vec![0; size as usize];
                    reader.read_exact(&mut data)?;
                    let tag = u16::from_le_bytes(data[..2].try_into()?);
                    let pcm_guid = [1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113];
                    ensure!(
                        tag == 1 || (tag == 0xfffe && size >= 40 && data[24..40] == pcm_guid),
                        "设备快选仅接受 PCM WAV；此 WAV 编码不是 PCM"
                    );
                    let sample_rate = u32::from_le_bytes(data[4..8].try_into()?);
                    ensure!(
                        sample_rate > 0 && sample_rate <= i32::MAX as u32,
                        "WAV 采样率异常"
                    );
                    return Ok(Facts {
                        sample_rate,
                        bits_per_sample: Some(u16::from_le_bytes(data[14..16].try_into()?)),
                        channels: u16::from_le_bytes(data[2..4].try_into()?),
                        classic_pcm_wav: tag == 1 && size == 16,
                    });
                }
                reader.seek(SeekFrom::Start(start + size + (size & 1)))?;
            }
            bail!("WAV 缺少 fmt chunk")
        }
        "MP3" => {
            let length = reader.seek(SeekFrom::End(0))?;
            reader.seek(SeekFrom::Start(0))?;
            let mut prefix = [0; 10];
            let mut offset = 0;
            if length >= 10 {
                reader.read_exact(&mut prefix)?;
            }
            if &prefix[..3] == b"ID3" {
                ensure!(prefix[6..10].iter().all(|b| *b < 128), "MP3 ID3 长度异常");
                offset = 10
                    + ((prefix[6] as u64) << 21)
                    + ((prefix[7] as u64) << 14)
                    + ((prefix[8] as u64) << 7)
                    + prefix[9] as u64
                    + if prefix[5] & 16 != 0 { 10 } else { 0 };
            }
            ensure!(offset <= length, "MP3 ID3 长度超出文件");
            reader.seek(SeekFrom::Start(offset))?;
            let mut scan = vec![0; (length - offset).min(65536) as usize];
            reader.read_exact(&mut scan)?;
            for h in scan.windows(4) {
                if h[0] != 255 || h[1] & 224 != 224 {
                    continue;
                }
                let version = (h[1] >> 3) & 3;
                let layer = (h[1] >> 1) & 3;
                let rate_index = (h[2] >> 2) & 3;
                let bitrate = (h[2] >> 4) & 15;
                if version == 1 || layer != 1 || rate_index == 3 || bitrate == 0 || bitrate == 15 {
                    continue;
                }
                let base = [44100, 48000, 32000][rate_index as usize];
                return Ok(Facts {
                    sample_rate: base
                        / match version {
                            3 => 1,
                            2 => 2,
                            _ => 4,
                        },
                    bits_per_sample: None,
                    channels: if (h[3] >> 6) & 3 == 3 { 1 } else { 2 },
                    classic_pcm_wav: true,
                });
            }
            bail!("MP3 帧头未找到，无法确认采样率")
        }
        _ => bail!("尚未实现 .{} 源规格探测", format.to_lowercase()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[test]
    fn actual_container_wins_over_wrong_extension_without_losing_aif_alias() {
        for (bytes, expected) in [
            (b"OggS\0\0\0\0OpusHead".as_slice(), "OPUS"),
            (b"OggS\0\0\0\0\x01vorbis".as_slice(), "OGG"),
            (b"fLaC\0\0\0\0".as_slice(), "FLAC"),
            (b"RIFF\0\0\0\0WAVE".as_slice(), "WAV"),
            (b"FORM\0\0\0\0AIFF".as_slice(), "AIFF"),
            (b"\0\0\0\x20ftypM4A ".as_slice(), "M4A"),
            ([0xff, 0xfb, 0x90, 0].as_slice(), "MP3"),
            ([0xff, 0xf1, 0x50, 0].as_slice(), "AAC"),
        ] {
            let mut input = Cursor::new(bytes);
            assert_eq!(container(&mut input, "WMA").unwrap(), expected);
            assert_eq!(input.position(), 0);
        }
        assert_eq!(
            container(&mut Cursor::new(b"FORM\0\0\0\0AIFF"), "AIF").unwrap(),
            "AIF"
        );
        assert_eq!(
            container(
                &mut Cursor::new(b"ID3\x04\0\0\0\0\0\0\xff\xfb\x90\0"),
                "WAV"
            )
            .unwrap(),
            "MP3"
        );
        assert!(container(&mut Cursor::new(b"ID3\x04\0\0\x7f\x7f\x7f\x7f"), "MP3").is_err());
    }
    #[test]
    fn flac_rate_bits_and_channels() {
        let mut bytes = vec![0; 42];
        bytes[..8].copy_from_slice(b"fLaC\x80\0\0\x22");
        let packed = (96000u64 << 44) | (1 << 41) | (23 << 36);
        bytes[18..26].copy_from_slice(&packed.to_be_bytes());
        assert_eq!(
            read(&mut Cursor::new(&bytes), "FLAC").unwrap(),
            Facts {
                sample_rate: 96000,
                bits_per_sample: Some(24),
                channels: 2,
                classic_pcm_wav: true
            }
        );
        for n in 0..42 {
            assert!(read(&mut Cursor::new(&bytes[..n]), "FLAC").is_err());
        }
    }
    #[test]
    fn mp3_id3_bounds_and_frame_versions() {
        for (header, rate) in [(0xfb, 44100), (0xf3, 22050), (0xe3, 11025)] {
            assert_eq!(
                read(&mut Cursor::new(vec![255, header, 0x90, 0xc0]), "MP3")
                    .unwrap()
                    .sample_rate,
                rate
            );
        }
        assert!(read(&mut Cursor::new(b"ID3\x04\0\0\x7f\x7f\x7f\x7f"), "MP3").is_err());
        assert!(read(&mut Cursor::new(vec![255, 0xfb, 0x9c, 0]), "MP3").is_err());
    }
    #[test]
    fn wav_classic_extended_and_bad_lengths() {
        for size in [16u32, 40] {
            let mut bytes = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
            bytes.extend(size.to_le_bytes());
            let mut data = vec![0; size as usize];
            data[..2].copy_from_slice(&(if size == 16 { 1u16 } else { 0xfffe }).to_le_bytes());
            data[2..4].copy_from_slice(&2u16.to_le_bytes());
            data[4..8].copy_from_slice(&48000u32.to_le_bytes());
            data[14..16].copy_from_slice(&24u16.to_le_bytes());
            if size == 40 {
                data[24..]
                    .copy_from_slice(&[1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]);
            }
            bytes.extend(data);
            let facts = read(&mut Cursor::new(&bytes), "WAV").unwrap();
            assert_eq!(facts.classic_pcm_wav, size == 16);
            if size == 40 {
                let mut wrong_guid = bytes.clone();
                wrong_guid[44] = 3;
                assert!(read(&mut Cursor::new(wrong_guid), "WAV").is_err());
            }
            let mut corrupt = bytes.clone();
            corrupt[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(read(&mut Cursor::new(corrupt), "WAV").is_err());
            bytes.pop();
            assert!(read(&mut Cursor::new(bytes), "WAV").is_err());
        }
    }
}
