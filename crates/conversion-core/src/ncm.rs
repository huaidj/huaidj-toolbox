//! Bounded streaming NCM reader, adapted from ncmdump-go 1.7.5 (MIT).
//! Format keys below are public file-format constants, never account credentials.
use crate::cover_sync as guard;
use aes::{
    cipher::{BlockDecrypt, KeyInit},
    Aes128,
};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
const CORE_KEY: [u8; 16] = *b"hzHRAmso5kInbaxW";
const META_KEY: [u8; 16] = *b"#14ljk_!\\]&0U<'(";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Metadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_pic_url: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Receipt {
    pub(crate) schema: String,
    pub(crate) source_path: PathBuf,
    pub(crate) source_sha256: String,
    pub(crate) audio_path: PathBuf,
    pub(crate) audio_sha256: String,
    pub(crate) format: String,
    pub(crate) metadata: Option<Metadata>,
    pub(crate) original_cover_path: Option<PathBuf>,
    pub(crate) original_cover_sha256: Option<String>,
}
fn write_json_new(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(&serde_json::to_vec(value)?)?;
    f.sync_all()?;
    Ok(())
}
pub fn receipt(path: &Path) -> Result<Receipt> {
    let f = File::open(path)?;
    ensure!(f.metadata()?.len() < 1024 * 1024, "NCM receipt limit");
    Ok(serde_json::from_reader(f)?)
}
/// Independently recompute decrypted original hash from pinned encrypted source.
/// Does not create any output. The caller owns/pins the saved receipt and raw file.
pub fn verify(source: &Path, expected: &Receipt) -> Result<()> {
    guard::no_links(source)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let f = options.open(source)?;
    let len = f.metadata()?.len();
    let mut r = Reader {
        stream: f,
        remaining: len,
        hash: Sha256::new(),
    };
    let h = header(&mut r)?;
    let (format, audio_hash) = stream(&mut r, &mut std::io::sink(), &h.box_, 65536)?;
    ensure!(
        expected.schema == "mixtape.ncm-unpack.v1"
            && expected.source_path == source
            && expected.source_sha256 == format!("{:x}", r.hash.finalize())
            && expected.format == format
            && expected.audio_sha256 == audio_hash
            && serde_json::to_value(&expected.metadata)? == serde_json::to_value(&h.metadata)?
            && expected.original_cover_sha256
                == h.cover
                    .as_deref()
                    .map(|v| format!("{:x}", Sha256::digest(v))),
        "NCM decrypted receipt replay mismatch"
    );
    ensure!(
        guard::sha256(&expected.audio_path)? == audio_hash,
        "NCM raw audio changed"
    );
    if let Some(p) = &expected.original_cover_path {
        ensure!(
            guard::sha256(p)? == expected.original_cover_sha256.as_deref().unwrap_or(""),
            "NCM raw cover changed"
        );
    }
    Ok(())
}
struct Reader<R> {
    stream: R,
    remaining: u64,
    hash: Sha256,
}
impl<R: Read> Reader<R> {
    fn take(&mut self, count: usize, limit: usize, label: &str) -> Result<Vec<u8>> {
        ensure!(
            count <= limit && count as u64 <= self.remaining,
            "invalid {label} length"
        );
        let mut data = vec![0; count];
        for block in data.chunks_mut(65536) {
            crate::conversion_cancel::checkpoint()?;
            self.stream
                .read_exact(block)
                .with_context(|| format!("truncated {label}"))?;
            self.remaining -= block.len() as u64;
            self.hash.update(block);
        }
        Ok(data)
    }
    fn u32(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.take(4, 4, "length")?.try_into().unwrap()) as usize)
    }
    fn skip(&mut self, mut count: usize) -> Result<()> {
        ensure!(
            count as u64 <= self.remaining,
            "reserved cover exceeds file"
        );
        while count > 0 {
            let n = count.min(65536);
            self.take(n, n, "reserved cover")?;
            count -= n;
        }
        Ok(())
    }
}
fn decrypt(mut data: Vec<u8>, key: &[u8; 16]) -> Result<Vec<u8>> {
    ensure!(
        !data.is_empty() && data.len() % 16 == 0,
        "invalid AES block length"
    );
    let cipher = Aes128::new_from_slice(key).unwrap();
    for chunk in data.chunks_exact_mut(16) {
        cipher.decrypt_block(chunk.into());
    }
    let pad = *data.last().unwrap() as usize;
    ensure!(
        pad > 0 && pad <= 16 && data[data.len() - pad..].iter().all(|b| *b as usize == pad),
        "invalid AES padding"
    );
    data.truncate(data.len() - pad);
    Ok(data)
}
fn keybox(key: &[u8]) -> Result<[u8; 256]> {
    ensure!(
        !key.is_empty() && key.len() <= 256,
        "unsupported NCM stream key length"
    );
    let mut box_ = [0u8; 256];
    for (i, b) in box_.iter_mut().enumerate() {
        *b = i as u8;
    }
    let mut last = 0u8;
    for i in 0..256 {
        let swap = box_[i];
        let c = swap.wrapping_add(last).wrapping_add(key[i % key.len()]);
        box_.swap(i, c as usize);
        last = c;
    }
    Ok(box_)
}
fn crypt(data: &mut [u8], box_: &[u8; 256], offset: u64) {
    for (i, b) in data.iter_mut().enumerate() {
        let j = ((offset + i as u64 + 1) & 255) as usize;
        let a = box_[j] as usize;
        *b ^= box_[box_[j].wrapping_add(box_[(a + j) & 255]) as usize];
    }
}
struct Header {
    box_: [u8; 256],
    metadata: Option<Metadata>,
    cover: Option<Vec<u8>>,
}
fn header<R: Read>(reader: &mut Reader<R>) -> Result<Header> {
    ensure!(
        reader.take(8, 8, "magic")? == b"CTENFDAM",
        "invalid NCM magic"
    );
    reader.take(2, 2, "version")?;
    let len = reader.u32()?;
    let mut encrypted = reader.take(len, 1024 * 1024, "key")?;
    for b in &mut encrypted {
        *b ^= 0x64;
    }
    let key = decrypt(encrypted, &CORE_KEY)?;
    ensure!(
        key.starts_with(b"neteasecloudmusic"),
        "invalid NCM key prefix"
    );
    let box_ = keybox(&key[b"neteasecloudmusic".len()..])?;
    let len = reader.u32()?;
    let mut encrypted = reader.take(len, 4 * 1024 * 1024, "metadata")?;
    let metadata = if encrypted.is_empty() {
        None
    } else {
        for b in &mut encrypted {
            *b ^= 0x63;
        }
        ensure!(
            encrypted.starts_with(b"163 key(Don't modify):"),
            "invalid metadata prefix"
        );
        let encoded: Vec<_> = encrypted[22..]
            .iter()
            .copied()
            .filter(|b| !matches!(b, b'\n' | b'\r'))
            .collect();
        let plain = decrypt(
            STANDARD
                .decode(encoded)
                .context("invalid metadata base64")?,
            &META_KEY,
        )?;
        ensure!(plain.starts_with(b"music:"), "invalid metadata payload");
        let v: serde_json::Value =
            serde_json::from_slice(&plain[6..]).context("invalid metadata JSON")?;
        ensure!(v.is_object(), "metadata object required");
        let text = |key: &str| v[key].as_str().unwrap_or("").to_owned();
        let artists = v["artist"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|a| a.get(0)?.as_str())
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .unwrap_or_default();
        Some(Metadata {
            title: text("musicName"),
            artist: artists,
            album: text("album"),
            album_pic_url: None, // No remote fetch or token-bearing URL in receipts.
        })
    };
    reader.take(5, 5, "CRC/gap")?;
    let reserved = reader.u32()?;
    let actual = reader.u32()?;
    ensure!(
        actual <= reserved && reserved as u64 <= reader.remaining,
        "invalid reserved/actual cover length"
    );
    let image = reader.take(actual, 20 * 1024 * 1024, "cover")?;
    ensure!(
        image.is_empty() || huaidj_identity_cover::validate_image(&image).is_some(),
        "invalid NCM image signature"
    );
    reader.skip(reserved - actual)?;
    ensure!(reader.remaining >= 4, "NCM audio truncated");
    Ok(Header {
        box_,
        metadata,
        cover: if image.is_empty() { None } else { Some(image) },
    })
}
fn stream<R: Read, W: Write>(
    reader: &mut Reader<R>,
    output: &mut W,
    box_: &[u8; 256],
    chunk_size: usize,
) -> Result<(String, String)> {
    ensure!(
        chunk_size > 0 && chunk_size <= 1024 * 1024,
        "invalid stream buffer size"
    );
    let mut buffer = vec![0; chunk_size];
    let mut offset = 0;
    let mut audio_hash = Sha256::new();
    let mut prefix = Vec::new();
    while reader.remaining > 0 {
        crate::conversion_cancel::checkpoint()?;
        let max = buffer.len().min(reader.remaining as usize);
        let n = reader.stream.read(&mut buffer[..max])?;
        ensure!(n > 0, "audio truncated during read");
        reader.remaining -= n as u64;
        reader.hash.update(&buffer[..n]);
        crypt(&mut buffer[..n], box_, offset);
        offset += n as u64;
        if prefix.len() < 4 {
            prefix.extend_from_slice(&buffer[..n.min(4 - prefix.len())]);
        }
        audio_hash.update(&buffer[..n]);
        output.write_all(&buffer[..n])?;
    }
    let format = if prefix.starts_with(b"fLaC") {
        "flac"
    } else if prefix.starts_with(b"ID3")
        || (prefix.len() >= 2 && prefix[0] == 255 && prefix[1] & 0xe0 == 0xe0)
    {
        "mp3"
    } else {
        anyhow::bail!("unsupported decrypted audio signature")
    };
    Ok((format.into(), format!("{:x}", audio_hash.finalize())))
}
struct Pending {
    directory: PathBuf,
    committed: bool,
}
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.committed && guard::no_links(&self.directory).is_ok() {
            for name in [
                "audio.part",
                "audio.mp3",
                "audio.flac",
                "cover.jpg",
                "cover.png",
                "result.json",
            ] {
                let _ = fs::remove_file(self.directory.join(name));
            }
            let _ = fs::remove_dir(&self.directory);
        }
    }
}
pub fn unpack(source: &Path, out: &Path) -> Result<PathBuf> {
    let source =
        huaidj_identity_cover::source_index::local_absolute(source).map_err(anyhow::Error::msg)?;
    guard::no_links(out)?;
    ensure!(!out.exists(), "new NCM output directory required");
    huaidj_identity_cover::source_index::local_absolute(
        out.parent().context("NCM 工作目录父级不存在")?,
    )
    .map_err(anyhow::Error::msg)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let file = options.open(&source)?;
    let len = file.metadata()?.len();
    let mut reader = Reader {
        stream: file,
        remaining: len,
        hash: Sha256::new(),
    };
    let h = header(&mut reader)?;
    fs::create_dir(out)?;
    let out =
        huaidj_identity_cover::source_index::local_absolute(out).map_err(anyhow::Error::msg)?;
    let mut pending = Pending {
        directory: out.clone(),
        committed: false,
    };
    let partial = out.join("audio.part");
    let mut audio = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&partial)?;
    let (format, audio_sha256) = stream(&mut reader, &mut audio, &h.box_, 65536)?;
    audio.sync_all()?;
    drop(audio);
    let audio_path = out.join(format!("audio.{format}"));
    fs::rename(partial, &audio_path)?;
    let (original_cover_path, original_cover_sha256) = if let Some(image) = h.cover {
        let ext = if image.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]) {
            "png"
        } else {
            "jpg"
        };
        let path = out.join(format!("cover.{ext}"));
        let hash = format!("{:x}", Sha256::digest(&image));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(&image)?;
        file.sync_all()?;
        (Some(path), Some(hash))
    } else {
        (None, None)
    };
    let result = out.join("result.json");
    write_json_new(
        &result,
        &Receipt {
            schema: "mixtape.ncm-unpack.v1".into(),
            source_path: source,
            source_sha256: format!("{:x}", reader.hash.finalize()),
            audio_path,
            audio_sha256,
            format,
            metadata: h.metadata,
            original_cover_path,
            original_cover_sha256,
        },
    )?;
    pending.committed = true;
    Ok(result)
}
