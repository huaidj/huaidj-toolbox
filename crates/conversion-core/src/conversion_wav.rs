//! Classic PCM RIFF rewrap: preserve all audio, metadata chunks and padding.
//! Port of v14 C# EnsureClassicPcmWav/RewrapClassicPcmWav.
use anyhow::{ensure, Result};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

fn header(reader: &mut File) -> Result<([u8; 4], u32)> {
    let mut bytes = [0; 8];
    reader.read_exact(&mut bytes)?;
    Ok((
        bytes[..4].try_into()?,
        u32::from_le_bytes(bytes[4..].try_into()?),
    ))
}
#[cfg(test)]
mod metadata_sync_tests {
    use super::*;
    fn chunk(out: &mut Vec<u8>, id: &[u8; 4], raw: &[u8]) {
        out.extend(id);
        out.extend((raw.len() as u32).to_le_bytes());
        out.extend(raw);
        if raw.len() % 2 != 0 {
            out.push(0x42);
        }
    }
    fn fixture() -> Vec<u8> {
        let mut info = b"INFO".to_vec();
        chunk(&mut info, b"INAM", b"Old title\0");
        chunk(&mut info, b"IART", b"Old artist\0");
        chunk(&mut info, b"IPRD", b"Untouched album\0");
        chunk(&mut info, b"ICMT", b"Untouched comment\0");
        chunk(&mut info, b"ZXYZ", b"opaque\0");
        let mut wav = b"RIFF\0\0\0\0WAVE".to_vec();
        let mut fmt = Vec::new();
        fmt.extend(1u16.to_le_bytes());
        fmt.extend(1u16.to_le_bytes());
        fmt.extend(44100u32.to_le_bytes());
        fmt.extend(88200u32.to_le_bytes());
        fmt.extend(2u16.to_le_bytes());
        fmt.extend(16u16.to_le_bytes());
        chunk(&mut wav, b"fmt ", &fmt);
        chunk(&mut wav, b"LIST", &info);
        chunk(&mut wav, b"JUNK", b"must keep padding");
        chunk(&mut wav, b"data", &[1, 2, 3, 4]);
        let size = (wav.len() - 8) as u32;
        wav[4..8].copy_from_slice(&size.to_le_bytes());
        wav
    }
    #[test]
    fn metadata_id3_is_before_pcm_not_hidden_after_audio() {
        let dir =
            std::env::temp_dir().join(format!("wav-metadata-position-{}", crate::unique_id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("source.wav");
        let out = dir.join("edited.wav");
        fs::write(&source, fixture()).unwrap();
        write_id3(
            &source,
            &out,
            b"ID3\x04\0\0\0\0\0\0",
            &crate::metadata::Tags::new(),
        )
        .unwrap();
        let raw = fs::read(&out).unwrap();
        let id3 = raw.windows(4).position(|b| b == b"id3 ").unwrap();
        let data = raw.windows(4).position(|b| b == b"data").unwrap();
        assert!(
            id3 < data,
            "RIFF ID3 must be visible before the first PCM packet"
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn info_updates_requested_fields_and_keeps_unknown_bytes_and_pcm() {
        let dir = std::env::temp_dir().join(format!("wav-info-sync-{}", crate::unique_id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("source.wav");
        let out = dir.join("edited.wav");
        let before = fixture();
        fs::write(&source, &before).unwrap();
        let tags = crate::metadata::Tags::from([
            ("title".into(), "新的 title".into()),
            ("artist".into(), "New artist".into()),
        ]);
        write_id3(&source, &out, b"ID3\x04\0\0\0\0\0\0", &tags).unwrap();
        let raw = fs::read(&out).unwrap();
        assert!(!raw.windows(9).any(|b| b == b"Old title"));
        assert!(raw
            .windows("新的 title".len())
            .any(|b| b == "新的 title".as_bytes()));
        for bytes in [
            b"Untouched album\0".as_slice(),
            b"Untouched comment\0",
            b"ZXYZ\x07\0\0\0opaque\0\x42",
            b"JUNK\x11\0\0\0must keep padding\x42",
            b"data\x04\0\0\0\x01\x02\x03\x04",
        ] {
            assert!(raw.windows(bytes.len()).any(|b| b == bytes));
        }
        assert_eq!(fs::read(&source).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn truncated_info_is_rejected_without_guessing_fields() {
        assert!(
            synchronized_info(b"INFOINAM\x08\0\0\0bad", &crate::metadata::Tags::new()).is_err()
        );
    }
}
/// Port of v17 WavArtworkWriter. Preserves PCM, RIFF INFO and every other chunk
/// byte/padding; replaces only the old ID3 cover chunk in a NEW private output.
#[cfg(test)]
pub fn embed_front(source_path: &Path, target_path: &Path, jpeg: &[u8]) -> Result<()> {
    ensure!(
        jpeg.len() >= 4
            && jpeg.len() <= crate::conversion_artwork::MAX_IMAGE
            && jpeg.starts_with(&[0xff, 0xd8, 0xff]),
        "WAV 封面不是有效 JPEG 或尺寸过大"
    );
    let payload_len = jpeg.len() + 14;
    let frame_len = payload_len + 10;
    let mut tag = vec![0u8; frame_len + 10];
    tag[..3].copy_from_slice(b"ID3");
    tag[3] = 3;
    for i in 0..4 {
        tag[6 + i] = ((frame_len >> ((3 - i) * 7)) & 0x7f) as u8;
    }
    tag[10..14].copy_from_slice(b"APIC");
    tag[14..18].copy_from_slice(&(payload_len as u32).to_be_bytes());
    tag[21..32].copy_from_slice(b"image/jpeg\0");
    tag[32] = 3;
    tag[34..].copy_from_slice(jpeg);
    let mut source = File::open(source_path)?;
    let length = source.metadata()?.len();
    let mut prefix = [0; 12];
    source.read_exact(&mut prefix)?;
    ensure!(
        &prefix[..4] == b"RIFF"
            && &prefix[8..] == b"WAVE"
            && u64::from(u32::from_le_bytes(prefix[4..8].try_into()?)) + 8 == length,
        "WAV RIFF 长度与文件不符，未改动源文件"
    );
    let mut target = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(target_path)?;
    let result = (|| -> Result<()> {
        target.write_all(&prefix)?;
        let (mut format, mut data) = (false, false);
        while source.stream_position()? < length {
            let (id, size) = header(&mut source)?;
            let padded = u64::from(size) + (u64::from(size) & 1);
            ensure!(
                padded <= length - source.stream_position()?,
                "WAV chunk 长度错误"
            );
            format |= &id == b"fmt ";
            data |= &id == b"data";
            if &id == b"id3 " || &id == b"ID3 " {
                source.seek(SeekFrom::Current(padded as i64))?;
            } else {
                target.write_all(&id)?;
                target.write_all(&size.to_le_bytes())?;
                ensure!(
                    std::io::copy(&mut (&mut source).take(padded), &mut target)? == padded,
                    "WAV chunk 短读"
                );
            }
        }
        ensure!(format && data, "WAV 缺少音频或 fmt chunk");
        target.write_all(b"id3 ")?;
        target.write_all(&(tag.len() as u32).to_le_bytes())?;
        target.write_all(&tag)?;
        if !tag.len().is_multiple_of(2) {
            target.write_all(&[0])?;
        }
        let end = target.stream_position()?;
        ensure!(end - 8 <= u32::MAX as u64, "WAV 超过 RIFF 4 GiB 上限");
        target.seek(SeekFrom::Start(4))?;
        target.write_all(&((end - 8) as u32).to_le_bytes())?;
        target.sync_all()?;
        Ok(())
    })();
    drop(target);
    if result.is_err() {
        let _ = fs::remove_file(target_path);
    }
    result
}
pub fn ensure_classic(path: &Path) -> Result<()> {
    let mut source = File::open(path)?;
    let length = source.metadata()?.len();
    let mut prefix = [0; 12];
    source.read_exact(&mut prefix)?;
    ensure!(
        &prefix[..4] == b"RIFF" && &prefix[8..] == b"WAVE",
        "WAV 缺少 RIFF/WAVE 头"
    );
    let mut found = false;
    while source.stream_position()? + 8 <= length {
        let (id, size) = header(&mut source)?;
        let start = source.stream_position()?;
        ensure!(u64::from(size) <= length - start, "WAV chunk 长度错误");
        if &id == b"fmt " {
            ensure!((16..=512).contains(&size), "WAV fmt 长度错误");
            let mut format = vec![0; size as usize];
            source.read_exact(&mut format)?;
            let tag = u16::from_le_bytes(format[..2].try_into()?);
            if tag == 1 && size == 16 {
                return Ok(());
            }
            ensure!(
                matches!(tag, 1 | 0xfffe)
                    && size == 40
                    && u16::from_le_bytes(format[16..18].try_into()?) == 22
                    && format[18..20] == format[14..16],
                "WAV 不是有效扩展 PCM"
            );
            ensure!(
                format[24..40] == [1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113],
                "WAV 扩展头不是 PCM 子格式"
            );
            found = true;
            break;
        }
        source.seek(SeekFrom::Start(
            start + u64::from(size) + (u64::from(size) & 1),
        ))?;
    }
    ensure!(found, "WAV 缺少 fmt chunk");
    ensure!(
        u64::from(u32::from_le_bytes(prefix[4..8].try_into()?)) + 8 == length,
        "WAV RIFF 结构不完整"
    );
    // Caller owns this new private audio output. Never rewrite the user's input.
    let pending = path.with_file_name(format!(
        "{}.{}.classic.tmp",
        path.file_name().unwrap().to_string_lossy(),
        crate::unique_id()
    ));
    let mut created = false;
    let result = (|| -> Result<()> {
        let mut target = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&pending)?;
        created = true;
        source.seek(SeekFrom::Start(12))?;
        target.write_all(b"RIFF\0\0\0\0WAVE")?;
        let (mut formats, mut data) = (0, 0);
        while source.stream_position()? + 8 <= length {
            let (id, size) = header(&mut source)?;
            let padded = u64::from(size) + (u64::from(size) & 1);
            ensure!(
                padded <= length - source.stream_position()?,
                "WAV chunk 长度错误"
            );
            target.write_all(&id)?;
            if &id == b"fmt " {
                formats += 1;
                ensure!(formats == 1 && size == 40, "WAV fmt chunk 重复或长度变化");
                let mut format = [0; 40];
                source.read_exact(&mut format)?;
                format[..2].copy_from_slice(&1u16.to_le_bytes());
                target.write_all(&16u32.to_le_bytes())?;
                target.write_all(&format[..16])?;
            } else {
                if &id == b"data" {
                    data += 1;
                }
                target.write_all(&size.to_le_bytes())?;
                ensure!(
                    std::io::copy(&mut (&mut source).take(padded), &mut target)? == padded,
                    "WAV chunk 短读"
                );
            }
        }
        let out_length = target.stream_position()?;
        ensure!(
            source.stream_position()? == length
                && formats == 1
                && data == 1
                && out_length - 8 <= u32::MAX as u64,
            "WAV 缺少必要 chunk 或超过 RIFF 容量"
        );
        target.seek(SeekFrom::Start(4))?;
        target.write_all(&((out_length - 8) as u32).to_le_bytes())?;
        target.sync_all()?;
        drop(target);
        drop(source);
        fs::rename(&pending, path)?;
        Ok(())
    })();
    if created && pending.exists() {
        let _ = fs::remove_file(&pending);
    }
    result
}

/// Keep existing INFO and ID3 representations consistent; unknown INFO fields/padding stay exact.
fn synchronized_info(raw: &[u8], tags: &crate::metadata::Tags) -> Result<Vec<u8>> {
    ensure!(
        raw.starts_with(b"INFO") && raw.len() <= 4 * 1024 * 1024,
        "WAV INFO metadata limit"
    );
    let mut out = b"INFO".to_vec();
    let mut at = 4;
    while at < raw.len() {
        ensure!(raw.len() - at >= 8, "WAV INFO header truncated");
        let id = &raw[at..at + 4];
        let size = u32::from_le_bytes(raw[at + 4..at + 8].try_into()?) as usize;
        let padded = size + (size & 1);
        ensure!(padded <= raw.len() - at - 8, "WAV INFO field truncated");
        let key = match id {
            b"INAM" => "title",
            b"IART" => "artist",
            b"IPRD" => "album",
            b"ICMT" => "comment",
            b"ICRD" => "date",
            b"IGNR" => "genre",
            b"ITRK" => "track",
            _ => "",
        };
        let previous = &raw[at + 8..at + 8 + size];
        if let Some(value) = tags
            .get(key)
            .filter(|v| previous.strip_suffix(&[0]).unwrap_or(previous) != v.as_bytes())
        {
            let mut bytes = value.as_bytes().to_vec();
            bytes.push(0);
            out.extend(id);
            out.extend((bytes.len() as u32).to_le_bytes());
            out.extend(&bytes);
            if bytes.len() % 2 != 0 {
                out.push(0);
            }
        } else {
            out.extend(&raw[at..at + 8 + padded]);
        }
        at += 8 + padded;
    }
    ensure!(
        out.len() <= 8 * 1024 * 1024,
        "WAV updated INFO metadata limit"
    );
    Ok(out)
}
pub(crate) fn write_id3(
    source_path: &Path,
    target_path: &Path,
    tag: &[u8],
    tags: &crate::metadata::Tags,
) -> Result<()> {
    let mut source = File::open(source_path)?;
    let length = source.metadata()?.len();
    let mut prefix = [0; 12];
    source.read_exact(&mut prefix)?;
    ensure!(
        &prefix[..4] == b"RIFF"
            && &prefix[8..] == b"WAVE"
            && u64::from(u32::from_le_bytes(prefix[4..8].try_into()?)) + 8 == length,
        "WAV RIFF 长度与文件不符，未改动源文件"
    );
    let mut target = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(target_path)?;
    let result = (|| -> Result<()> {
        target.write_all(&prefix)?;
        let (mut format, mut data, mut written) = (false, false, false);
        while source.stream_position()? < length {
            crate::conversion_cancel::checkpoint()?;
            let (id, size) = header(&mut source)?;
            let padded = u64::from(size) + (u64::from(size) & 1);
            ensure!(
                padded <= length - source.stream_position()?,
                "WAV chunk 长度错误"
            );
            format |= &id == b"fmt ";
            data |= &id == b"data";
            if &id == b"data" && !written {
                ensure!(tag.len() <= 32 * 1024 * 1024, "WAV ID3 metadata limit");
                target.write_all(b"id3 ")?;
                target.write_all(&(tag.len() as u32).to_le_bytes())?;
                target.write_all(tag)?;
                if tag.len() % 2 != 0 {
                    target.write_all(&[0])?;
                }
                written = true;
            }
            if id.eq_ignore_ascii_case(b"id3 ") {
                source.seek(SeekFrom::Current(padded as i64))?;
                continue;
            }
            if &id == b"LIST" && size >= 4 {
                let start = source.stream_position()?;
                let mut kind = [0; 4];
                source.read_exact(&mut kind)?;
                if &kind == b"INFO" {
                    ensure!(size <= 4 * 1024 * 1024, "WAV INFO metadata limit");
                    let mut raw = vec![0; size as usize];
                    raw[..4].copy_from_slice(&kind);
                    source.read_exact(&mut raw[4..])?;
                    if size % 2 != 0 {
                        source.seek(SeekFrom::Current(1))?;
                    }
                    let updated = synchronized_info(&raw, tags)?;
                    target.write_all(&id)?;
                    target.write_all(&(updated.len() as u32).to_le_bytes())?;
                    target.write_all(&updated)?;
                    if updated.len() % 2 != 0 {
                        target.write_all(&[0])?;
                    }
                    continue;
                }
                source.seek(SeekFrom::Start(start))?;
            }
            target.write_all(&id)?;
            target.write_all(&size.to_le_bytes())?;
            ensure!(
                std::io::copy(&mut (&mut source).take(padded), &mut target)? == padded,
                "WAV chunk 短读"
            );
        }
        ensure!(format && data && written, "WAV 缺少音频或 fmt chunk");
        let end = target.stream_position()?;
        ensure!(end - 8 <= u32::MAX as u64, "WAV 超过 RIFF 4 GiB 上限");
        target.seek(SeekFrom::Start(4))?;
        target.write_all(&((end - 8) as u32).to_le_bytes())?;
        target.sync_all()?;
        Ok(())
    })();
    drop(target);
    if result.is_err() {
        let _ = fs::remove_file(target_path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cover_only_replaces_id3_preserving_every_other_byte_and_pcm() {
        let dir = std::env::temp_dir().join(format!("huaidj-wav-art-{}", crate::unique_id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("source.wav");
        let target = dir.join("target.wav");
        let mut before = wave(1, false);
        before.extend(b"ID3 \x03\0\0\0old\x42");
        let len = before.len() as u32 - 8;
        before[4..8].copy_from_slice(&len.to_le_bytes());
        fs::write(&source, &before).unwrap();
        let jpeg = [0xff, 0xd8, 0xff, 1, 2, 3, 4];
        embed_front(&source, &target, &jpeg).unwrap();
        let after = fs::read(&target).unwrap();
        assert_eq!(fs::read(&source).unwrap(), before);
        assert_eq!(
            &after[12..before.len() - 12],
            &before[12..before.len() - 12]
        );
        let start = before.len() - 12;
        assert_eq!(&after[start..start + 4], b"id3 ");
        let tag = &after[start + 8..];
        assert_eq!(&tag[..6], b"ID3\x03\0\0");
        assert_eq!(&tag[10..14], b"APIC");
        assert_eq!(u32::from_be_bytes(tag[14..18].try_into().unwrap()), 21);
        assert_eq!(&tag[20..34], b"\0image/jpeg\0\x03\0");
        assert_eq!(&tag[34..41], &jpeg);
        assert_eq!(
            u32::from_le_bytes(after[4..8].try_into().unwrap()) as usize + 8,
            after.len()
        );
        assert!(embed_front(&source, &target, &jpeg).is_err());
        assert_eq!(fs::read(&target).unwrap(), after);
        let bad = dir.join("bad.wav");
        before.pop();
        fs::write(&source, &before).unwrap();
        assert!(embed_front(&source, &bad, &jpeg).is_err());
        assert!(!bad.exists());
        fs::remove_dir_all(dir).unwrap();
    }
    fn wave(tag: u16, bad: bool) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WAVE".to_vec();
        let mut format = [0; 40];
        format[..2].copy_from_slice(&tag.to_le_bytes());
        format[2..4].copy_from_slice(&2u16.to_le_bytes());
        format[4..8].copy_from_slice(&48000u32.to_le_bytes());
        format[8..12].copy_from_slice(&288000u32.to_le_bytes());
        format[12..14].copy_from_slice(&6u16.to_le_bytes());
        format[14..16].copy_from_slice(&24u16.to_le_bytes());
        format[16..18].copy_from_slice(&22u16.to_le_bytes());
        format[18..20].copy_from_slice(&24u16.to_le_bytes());
        format[24..].copy_from_slice(&[1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]);
        if bad {
            format[24] = 3;
        }
        for (id, chunk) in [
            (b"JUNK", vec![9, 8, 7]),
            (b"fmt ", format.to_vec()),
            (b"data", vec![1, 2, 3, 4, 5, 6]),
            (b"LIST", vec![11, 12, 13]),
        ] {
            bytes.extend(id);
            bytes.extend((chunk.len() as u32).to_le_bytes());
            bytes.extend(&chunk);
            if chunk.len() % 2 == 1 {
                bytes.push(0x7a);
            }
        }
        let size = bytes.len() as u32 - 8;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        bytes
    }
    #[test]
    fn preserves_every_non_format_chunk_and_padding() {
        let dir = std::env::temp_dir().join(format!("huaidj-classic-{}", crate::unique_id()));
        fs::create_dir(&dir).unwrap();
        for tag in [1, 0xfffe] {
            let path = dir.join(format!("{tag}.wav"));
            let before = wave(tag, false);
            fs::write(&path, &before).unwrap();
            ensure_classic(&path).unwrap();
            let after = fs::read(&path).unwrap();
            assert_eq!(after.len() + 24, before.len());
            let fmt = before.windows(4).position(|b| b == b"fmt ").unwrap();
            assert_eq!(&after[12..fmt], &before[12..fmt]);
            assert_eq!(&after[fmt + 24..], &before[fmt + 48..]);
            assert_eq!(&after[fmt + 8..fmt + 10], &[1, 0]);
            ensure_classic(&path).unwrap();
            assert_eq!(fs::read(&path).unwrap(), after);
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn invalid_guid_and_truncation_preserve_original() {
        let dir = std::env::temp_dir().join(format!("huaidj-classic-{}", crate::unique_id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("bad.wav");
        let mut bad = wave(0xfffe, true);
        fs::write(&path, &bad).unwrap();
        assert!(ensure_classic(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), bad);
        bad = wave(0xfffe, false);
        bad.pop();
        fs::write(&path, &bad).unwrap();
        assert!(ensure_classic(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), bad);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
