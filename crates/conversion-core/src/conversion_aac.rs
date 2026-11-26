//! ID3/APIC ahead of ADTS, with bounded metadata and unchanged audio/tail bytes.
use crate::{conversion_artwork as art, conversion_cancel as cancel};
use anyhow::{ensure, Context, Result};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};
const MAX_TAG: usize = 32 * 1024 * 1024;
#[derive(Clone)]
struct Frame {
    id: [u8; 4],
    flags: [u8; 2],
    data: Vec<u8>,
}
struct Tag {
    version: u8,
    flags: u8,
    frames: Vec<Frame>,
    audio: u64,
}
fn size(bytes: &[u8]) -> Result<usize> {
    ensure!(
        bytes.len() == 4 && bytes.iter().all(|v| v & 0x80 == 0),
        "ID3 长度无效"
    );
    Ok(bytes.iter().fold(0, |n, b| (n << 7) | *b as usize))
}
#[cfg(test)]
fn syncsafe(n: usize) -> [u8; 4] {
    [
        (n >> 21) as u8 & 127,
        (n >> 14) as u8 & 127,
        (n >> 7) as u8 & 127,
        n as u8 & 127,
    ]
}
fn unsync(bytes: &[u8], encode: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        out.push(b);
        if b == 255 {
            if encode && bytes.get(i + 1).is_none_or(|v| *v == 0 || *v >= 224) {
                out.push(0);
            } else if !encode && bytes.get(i + 1) == Some(&0) {
                i += 1;
            }
        }
        i += 1;
    }
    out
}
fn leased(path: &Path) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(1);
    }
    Ok(opts.open(path)?)
}
fn read_tag(file: &mut File) -> Result<Tag> {
    cancel::checkpoint()?;
    file.seek(SeekFrom::Start(0))?;
    let mut header = [0; 10];
    file.read_exact(&mut header).context("AAC 头被截断")?;
    let mut tag = Tag {
        version: 3,
        flags: 0,
        frames: Vec::new(),
        audio: 0,
    };
    if &header[..3] == b"ID3" {
        ensure!(
            matches!(header[3], 3 | 4) && header[4] == 0,
            "暂不支持此 AAC ID3 版本，请保留原文件"
        );
        let known = if header[3] == 3 { 0xe0 } else { 0xf0 };
        ensure!(header[5] & !known == 0, "ID3 未知头标记");
        ensure!(
            header[5] & 0x40 == 0,
            "暂不改写带扩展头/CRC 的 AAC ID3 标签"
        );
        let n = size(&header[6..10])?;
        ensure!(n <= MAX_TAG, "AAC ID3 超过 32 MiB");
        let mut bytes = vec![0; n];
        file.read_exact(&mut bytes).context("AAC ID3 被截断")?;
        tag.version = header[3];
        tag.flags = header[5];
        tag.audio = 10 + n as u64;
        if tag.version == 4 && tag.flags & 0x10 != 0 {
            let mut footer = [0; 10];
            file.read_exact(&mut footer).context("ID3 尾标被截断")?;
            ensure!(
                &footer[..3] == b"3DI" && footer[3..] == header[3..],
                "ID3 尾标不匹配"
            );
            tag.audio += 10;
        }
        if tag.version == 3 && tag.flags & 0x80 != 0 {
            bytes = unsync(&bytes, false);
        }
        let mut p = 0;
        while p < bytes.len() {
            cancel::checkpoint()?;
            if bytes[p] == 0 {
                ensure!(bytes[p..].iter().all(|b| *b == 0), "ID3 填充区无效");
                break;
            }
            ensure!(tag.frames.len() < 4096, "ID3 帧数量超限");
            let h = bytes.get(p..p + 10).context("ID3 帧头被截断")?;
            ensure!(
                h[..4]
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
                "ID3 帧名称无效"
            );
            let n = if tag.version == 3 {
                u32::from_be_bytes(h[4..8].try_into()?) as usize
            } else {
                size(&h[4..8])?
            };
            ensure!(n > 0, "ID3 空帧无效");
            let data = bytes.get(p + 10..p + 10 + n).context("ID3 帧被截断")?;
            let mask = if tag.version == 3 {
                [0xe0, 0xe0]
            } else {
                [0x70, 0x4f]
            };
            ensure!(
                h[8] & !mask[0] == 0 && h[9] & !mask[1] == 0,
                "ID3 帧未知标记"
            );
            tag.frames.push(Frame {
                id: h[..4].try_into()?,
                flags: h[8..10].try_into()?,
                data: data.to_vec(),
            });
            p += 10 + n;
        }
    }
    file.seek(SeekFrom::Start(tag.audio))?;
    let mut adts = [0; 2];
    file.read_exact(&mut adts).context("AAC 音频头缺失")?;
    ensure!(
        adts[0] == 255 && adts[1] & 0xf6 == 0xf0,
        "AAC 封面写入只接受 ADTS 音频"
    );
    file.seek(SeekFrom::Start(tag.audio))?;
    Ok(tag)
}
fn payload(frame: &Frame, tag: &Tag) -> Result<Vec<u8>> {
    let flags = frame.flags[1];
    ensure!(
        flags & if tag.version == 3 { 0xc0 } else { 0x0c } == 0,
        "暂不读取压缩/加密的 AAC 标签帧"
    );
    let mut bytes = if tag.version == 4 && (flags & 2 != 0 || tag.flags & 0x80 != 0) {
        unsync(&frame.data, false)
    } else {
        frame.data.clone()
    };
    let mut p = usize::from(flags & if tag.version == 3 { 0x20 } else { 0x40 } != 0);
    if tag.version == 4 && flags & 1 != 0 {
        let n = size(bytes.get(p..p + 4).context("ID3 图片长度指示被截断")?)?;
        p += 4;
        ensure!(n == bytes.len() - p, "ID3 图片长度指示不匹配");
    }
    bytes = bytes.get(p..).context("ID3 标签附加头被截断")?.to_vec();
    Ok(bytes)
}
fn picture(frame: &Frame, tag: &Tag) -> Result<(u8, Vec<u8>)> {
    let bytes = payload(frame, tag)?;
    let encoding = *bytes.first().context("ID3 图片帧为空")?;
    ensure!(
        encoding <= 3 && (tag.version == 4 || encoding <= 1),
        "ID3 图片编码无效"
    );
    let mime_end = bytes
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, b)| **b == 0)
        .map(|(i, _)| i)
        .context("ID3 图片 MIME 缺少终止符")?;
    let kind = *bytes.get(mime_end + 1).context("ID3 图片类型缺失")?;
    let start = mime_end + 2;
    let image_start = if matches!(encoding, 1 | 2) {
        let n = bytes
            .get(start..)
            .context("ID3 图片描述被截断")?
            .chunks_exact(2)
            .position(|b| b == [0, 0])
            .context("ID3 图片 Unicode 描述缺少终止符")?;
        start + 2 * n + 2
    } else {
        start
            + bytes
                .get(start..)
                .context("ID3 图片描述被截断")?
                .iter()
                .position(|b| *b == 0)
                .context("ID3 图片描述缺少终止符")?
            + 1
    };
    let image = bytes.get(image_start..).context("ID3 图片内容被截断")?;
    ensure!(
        image.len() <= art::MAX_IMAGE && art::image(image),
        "AAC 图片不是 JPEG/PNG 或超过 20 MiB"
    );
    Ok((kind, image.to_vec()))
}
pub(crate) fn read_front(path: &Path) -> Result<Option<Vec<u8>>> {
    let tag = read_tag(&mut leased(path)?)?;
    let mut chosen = None;
    for f in &tag.frames {
        if &f.id == b"APIC" {
            let (kind, image) = picture(f, &tag)?;
            if kind == 3 {
                ensure!(
                    chosen.as_ref().is_none_or(|v| *v == image),
                    "AAC 有不同的多张正面封面，请明确原图后重试"
                );
                chosen = Some(image);
            }
        }
    }
    Ok(chosen)
}
pub(crate) fn read_tags(path: &Path) -> Result<crate::conversion_metadata::Tags> {
    let tag = read_tag(&mut leased(path)?)?;
    let mut result = crate::conversion_metadata::Tags::new();
    let mut total = 0;
    for f in &tag.frames {
        let key = match &f.id {
            b"TIT2" => "title",
            b"TPE1" => "artist",
            b"TALB" => "album",
            b"TSRC" => "isrc",
            b"TXXX" => "__user_text",
            b"TRCK" => "track",
            b"TCON" => "genre",
            b"TDRC" | b"TYER" => "date",
            _ => continue,
        };
        if f.flags[1] & if tag.version == 3 { 0xc0 } else { 0x0c } != 0 {
            continue;
        }
        let b = payload(f, &tag)?;
        let encoding = *b.first().context("AAC 文本标签为空")?;
        let text = &b[1..];
        total += text.len();
        ensure!(total <= 4 * 1024 * 1024, "AAC 文本标签超过 4 MiB");
        let value = match encoding {
            0 => text.iter().map(|b| char::from(*b)).collect::<String>(),
            1 | 2 => {
                let (bytes, little) = if encoding == 2 {
                    (text, false)
                } else if text.starts_with(&[255, 254]) {
                    (&text[2..], true)
                } else {
                    ensure!(text.starts_with(&[254, 255]), "AAC Unicode 文本缺少 BOM");
                    (&text[2..], false)
                };
                ensure!(bytes.len() % 2 == 0, "AAC Unicode 文本被截断");
                let words: Vec<_> = bytes
                    .chunks_exact(2)
                    .map(|b| {
                        if little {
                            u16::from_le_bytes([b[0], b[1]])
                        } else {
                            u16::from_be_bytes([b[0], b[1]])
                        }
                    })
                    .collect();
                String::from_utf16(&words).context("AAC Unicode 文本无效")?
            }
            3 => {
                ensure!(tag.version == 4, "AAC ID3v2.3 文本编码无效");
                String::from_utf8(text.to_vec()).context("AAC UTF-8 文本无效")?
            }
            _ => anyhow::bail!("AAC 文本编码不支持"),
        }
        .trim_end_matches('\0')
        .to_owned();
        let (key, value) = if key == "__user_text" {
            let (description, text) = value
                .split_once('\0')
                .context("ID3 user text description missing")?;
            ensure!(!description.is_empty(), "ID3 user text description empty");
            (description.to_lowercase(), text.replace('\0', "/"))
        } else {
            (key.to_owned(), value.replace('\0', "/"))
        };
        if key == "date" {
            result.entry(key).or_insert(value);
        } else {
            ensure!(
                result.get(&key).is_none_or(|old| old == &value),
                "AAC 含有冲突的重复文本标签"
            );
            result.insert(key, value);
        }
    }
    Ok(result)
}
/// The ordinary rewriter supports text fields and one front artwork payload.
/// Reject opaque frames instead of silently discarding private/binary metadata.
pub(crate) fn validate_rewrite(path: &Path) -> Result<()> {
    let tag = read_tag(&mut leased(path)?)?;
    ensure!(tag.flags == 0, "unsupported_aac_id3_tag_flags_for_rewrite");
    for frame in &tag.frames {
        ensure!(
            frame.flags == [0, 0],
            "unsupported_aac_id3_frame_flags_for_rewrite"
        );
        ensure!(
            matches!(
                &frame.id,
                b"TIT2"
                    | b"TPE1"
                    | b"TALB"
                    | b"TSRC"
                    | b"TXXX"
                    | b"TRCK"
                    | b"TCON"
                    | b"TDRC"
                    | b"TYER"
                    | b"APIC"
            ),
            "unsupported_aac_id3_frame_for_rewrite"
        );
        if &frame.id == b"APIC" {
            ensure!(
                picture(frame, &tag)?.0 == 3,
                "unsupported_non_front_aac_artwork_for_rewrite"
            );
        }
    }
    Ok(())
}
#[cfg(test)]
fn build(tag: &Tag, image: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        image.len() <= art::MAX_IMAGE && art::image(image),
        "封面不是 JPEG/PNG 或超过 20 MiB"
    );
    let mut frames = Vec::new();
    for f in &tag.frames {
        ensure!(
            !matches!(
                &f.id,
                b"SEEK" | b"ASPI" | b"MLLT" | b"CHAP" | b"CTOC" | b"SIGN" | b"RBUF"
            ),
            "AAC 包含偏移/签名标签，暂不改写以保留原数据"
        );
        let alter = if tag.version == 3 { 0x80 } else { 0x40 };
        ensure!(
            f.flags[0] & alter == 0,
            "AAC 标签要求修改时丢弃，暂不改写以保留原数据"
        );
        if &f.id == b"APIC" && picture(f, tag)?.0 == 3 {
            let readonly = if tag.version == 3 { 0x20 } else { 0x10 };
            ensure!(
                f.flags[0] & readonly == 0
                    && f.flags[1] & if tag.version == 3 { 0x20 } else { 0x40 } == 0,
                "AAC 正面封面是只读或分组帧，暂不替换"
            );
            continue;
        }
        frames.push(f.clone());
    }
    let mime = if art::extension(image) == ".png" {
        b"image/png\0".as_slice()
    } else {
        b"image/jpeg\0".as_slice()
    };
    let mut data = vec![0];
    data.extend_from_slice(mime);
    data.extend_from_slice(&[3, 0]);
    data.extend_from_slice(image);
    let mut flags = [0, 0];
    if tag.version == 4 && tag.flags & 0x80 != 0 {
        data = unsync(&data, true);
        flags[1] = 2;
    }
    frames.push(Frame {
        id: *b"APIC",
        flags,
        data,
    });
    let mut body = Vec::new();
    for f in frames {
        cancel::checkpoint()?;
        body.extend_from_slice(&f.id);
        body.extend_from_slice(&if tag.version == 3 {
            (f.data.len() as u32).to_be_bytes()
        } else {
            syncsafe(f.data.len())
        });
        body.extend_from_slice(&f.flags);
        body.extend_from_slice(&f.data);
        ensure!(body.len() <= MAX_TAG, "写入后 AAC ID3 超过 32 MiB");
    }
    // Normalize v2.3 tag-level unsynchronisation: retained frame payloads were
    // decoded above; plain frames avoid FFmpeg's per-frame v2.3 parsing mismatch.
    ensure!(body.len() <= MAX_TAG, "写入后 AAC ID3 超过 32 MiB");
    let mut h = b"ID3".to_vec();
    h.extend_from_slice(&[
        tag.version,
        0,
        if tag.version == 3 {
            tag.flags & !0x80
        } else {
            tag.flags
        },
    ]);
    h.extend_from_slice(&syncsafe(body.len()));
    let mut out = h.clone();
    out.extend_from_slice(&body);
    if tag.version == 4 && tag.flags & 0x10 != 0 {
        h[..3].copy_from_slice(b"3DI");
        out.extend_from_slice(&h);
    }
    Ok(out)
}
#[cfg(test)]
pub(crate) fn embed(source: &Path, target: &Path, image: &[u8]) -> Result<()> {
    cancel::checkpoint()?;
    let mut from = leased(source)?;
    let tag = read_tag(&mut from)?;
    let header = build(&tag, image)?;
    let mut to = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(target)?;
    let result = (|| {
        to.write_all(&header)?;
        let mut buffer = vec![0; 1024 * 1024];
        loop {
            cancel::checkpoint()?;
            let n = from.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            to.write_all(&buffer[..n])?;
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

pub(crate) fn write_id3(source: &Path, target: &Path, tag_bytes: &[u8]) -> Result<()> {
    cancel::checkpoint()?;
    let mut from = leased(source)?;
    let tag = read_tag(&mut from)?;
    from.seek(SeekFrom::Start(tag.audio))?;
    let mut to = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(target)?;
    let result = (|| -> Result<()> {
        to.write_all(tag_bytes)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    fn image() -> Vec<u8> {
        vec![255, 216, 255, 224, 0, 0, 1]
    }
    fn fixture(version: u8, flags: u8) -> Tag {
        Tag {
            version,
            flags,
            frames: vec![
                Frame {
                    id: *b"TIT2",
                    flags: [0, 0],
                    data: b"\0Purchased".to_vec(),
                },
                Frame {
                    id: *b"XABC",
                    flags: [0, 0],
                    data: vec![9, 8, 7],
                },
            ],
            audio: 0,
        }
    }
    #[test]
    fn synchsafe_bounds_and_unsync_roundtrip() {
        assert!(size(&[0, 128, 0, 0]).is_err());
        for n in [0, 127, 128, 32768, MAX_TAG] {
            assert_eq!(size(&syncsafe(n)).unwrap(), n);
        }
        let raw = [0, 255, 0, 255, 224, 255];
        assert_eq!(unsync(&unsync(&raw, true), false), raw);
    }
    #[test]
    fn versions_preserve_unknown_frames_footer_audio_and_back() {
        for (v, flags) in [(3, 0), (3, 128), (4, 0), (4, 16), (4, 128)] {
            let dir = std::env::temp_dir().join(crate::unique_id());
            fs::create_dir(&dir).unwrap();
            let src = dir.join("in.aac");
            let dst = dir.join("out.aac");
            let t = fixture(v, flags);
            let mut bytes = build(&t, &image()).unwrap();
            bytes.extend_from_slice(&[255, 241, 1, 2, 3, 4]);
            fs::write(&src, &bytes).unwrap();
            let mut parsed = read_tag(&mut leased(&src).unwrap()).unwrap();
            parsed.frames.last_mut().unwrap().data[12] = 4;
            let back = parsed.frames.last().unwrap().clone();
            let mut combined = build(&parsed, &image()).unwrap();
            combined.extend_from_slice(&[255, 241, 1, 2, 3, 4]);
            fs::write(&src, &combined).unwrap();
            embed(&src, &dst, &image()).unwrap();
            let result = read_tag(&mut leased(&dst).unwrap()).unwrap();
            assert_eq!(result.frames.iter().filter(|f| &f.id == b"APIC").count(), 2);
            assert!(result
                .frames
                .iter()
                .any(|f| f.id == back.id && f.data == back.data));
            assert_eq!(result.frames[0].data, t.frames[0].data);
            assert_eq!(result.frames[1].data, t.frames[1].data);
            assert_eq!(read_front(&dst).unwrap().unwrap(), image());
            assert!(fs::read(&dst).unwrap().ends_with(&[255, 241, 1, 2, 3, 4]));
            fs::remove_dir_all(dir).unwrap();
        }
    }
    #[test]
    fn unsafe_tags_refuse_without_replacing_source() {
        let dir = std::env::temp_dir().join(crate::unique_id());
        fs::create_dir(&dir).unwrap();
        let src = dir.join("in.aac");
        let dst = dir.join("out.aac");
        let mut t = fixture(4, 0);
        t.frames.push(Frame {
            id: *b"SEEK",
            flags: [0, 0],
            data: vec![0; 4],
        });
        assert!(build(&t, &image()).is_err());
        t.frames.pop();
        let mut bytes = build(&t, &image()).unwrap();
        bytes[5] |= 0x40;
        bytes.extend_from_slice(&[255, 241, 1, 2]);
        fs::write(&src, &bytes).unwrap();
        assert!(embed(&src, &dst, &image()).is_err());
        assert!(!dst.exists());
        assert_eq!(fs::read(&src).unwrap(), bytes);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn truncated_oversized_cancelled_and_existing_targets_refuse() {
        let dir = std::env::temp_dir().join(crate::unique_id());
        fs::create_dir(&dir).unwrap();
        let src = dir.join("in.aac");
        let dst = dir.join("out.aac");
        fs::write(&src, [255, 241, 0, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        fs::write(&dst, b"keep").unwrap();
        assert!(embed(&src, &dst, &image()).is_err());
        assert_eq!(fs::read(&dst).unwrap(), b"keep");
        fs::remove_file(&dst).unwrap();
        let marker = dir.join("cancel");
        fs::write(&marker, []).unwrap();
        {
            let _scope = cancel::Scope::new(Some(marker));
            assert!(embed(&src, &dst, &image())
                .unwrap_err()
                .is::<cancel::Cancelled>());
            assert!(!dst.exists());
        }
        let mut h = b"ID3\x03\0\0".to_vec();
        h.extend_from_slice(&syncsafe(MAX_TAG + 1));
        fs::write(&src, h).unwrap();
        assert!(embed(&src, &dst, &image()).is_err());
        fs::write(&src, b"ID3\x03\0\0\0\0\0\x7f").unwrap();
        assert!(embed(&src, &dst, &image()).is_err());
        assert!(!dst.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
