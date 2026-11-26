//! NetEase CloudMusic `.ncm` container decoder (audio stream only).
//!
//! Layout (all lengths are little-endian u32), cross-checked against
//! ncmdump-go `ncmcrypt.go`, the local C++ `ncmdump/src/ncmcrypt.cpp` and
//! Lin-M11/MusicUnlock `NcmDecoder.kt`:
//!   magic `CTENFDAM` + 2 version bytes
//!   keyLen; key block          (XOR 0x64, AES-128-ECB `CORE_KEY`, prefix
//!                               `neteasecloudmusic` + RC4-like stream key)
//!   metaLen; metadata block    (not needed for the audio bytes; skipped here)
//!   5 reserved bytes; frameLen; imageLen; image; (frameLen - imageLen) bytes
//!   audio                      XOR with the fixed key box (standard KSA,
//!                              position starts at 0 and advances per byte)
//!
//! Metadata/cover parsing belongs to the callers that need tags (conversion
//! core); this decoder only produces the exact audio stream. Every failure is
//! explicit and no key material is ever echoed.
use crate::sniff::sniff;
use aes::Aes128;
use cipher::{BlockDecrypt, KeyInit};
use std::io::{Read, Seek, SeekFrom, Write};

pub(crate) const MAGIC: &[u8; 8] = b"CTENFDAM";
const BLOCK: usize = 65536;
const KEY_BLOCK_LIMIT: usize = 1024 * 1024;
const META_LIMIT: usize = 4 * 1024 * 1024;
const COVER_LIMIT: usize = 20 * 1024 * 1024;
const CORE_KEY: &[u8; 16] = b"hzHRAmso5kInbaxW";
const KEY_PREFIX: &[u8; 17] = b"neteasecloudmusic";

fn check(cancelled: &mut impl FnMut() -> bool) -> Result<(), String> {
    if cancelled() { Err("CANCELLED".into()) } else { Ok(()) }
}

/// Content probe used by the container dispatcher: does this stream start with
/// the NCM magic? Short/empty inputs are simply "no" (planning reports them).
pub(crate) fn has_magic<R: Read + Seek>(source: &mut R) -> Result<bool, String> {
    source.seek(SeekFrom::Start(0)).map_err(|e| format!("INPUT_IO: {e}"))?;
    let mut head = [0u8; 8];
    match source.read_exact(&mut head) {
        Ok(()) => Ok(&head == MAGIC),
        Err(_) => Ok(false),
    }
}

fn read_exact<R: Read>(source: &mut R, buf: &mut [u8]) -> Result<(), String> {
    source.read_exact(buf).map_err(|_| "INVALID_CONTAINER: NCM 文件不完整（可能没有下载完）".to_string())
}

fn read_u32<R: Read>(source: &mut R) -> Result<usize, String> {
    let mut raw = [0u8; 4];
    read_exact(source, &mut raw)?;
    Ok(u32::from_le_bytes(raw) as usize)
}

fn skip_exact<R: Read>(source: &mut R, mut count: usize) -> Result<(), String> {
    let mut scratch = [0u8; 4096];
    while count > 0 {
        let n = count.min(scratch.len());
        read_exact(source, &mut scratch[..n])?;
        count -= n;
    }
    Ok(())
}

/// AES-128-ECB decrypt + PKCS#7 validation (the client pads the key block).
fn cipher_key(block: &[u8]) -> Result<Vec<u8>, String> {
    if block.is_empty() || block.len() % 16 != 0 {
        return Err("INVALID_CONTAINER: NCM key block length".into());
    }
    let cipher = Aes128::new_from_slice(CORE_KEY).unwrap();
    let mut data = block.to_vec();
    for chunk in data.chunks_exact_mut(16) {
        cipher.decrypt_block(chunk.into());
    }
    let pad = data.last().copied().unwrap_or(0) as usize;
    if pad == 0 || pad > 16 || data.len() < pad || !data[data.len() - pad..].iter().all(|b| *b as usize == pad) {
        return Err("INVALID_CONTAINER: NCM key padding".into());
    }
    data.truncate(data.len() - pad);
    if !data.starts_with(KEY_PREFIX) {
        return Err("INVALID_CONTAINER: NCM key prefix".into());
    }
    Ok(data[KEY_PREFIX.len()..].to_vec())
}

/// Fixed key box: standard RC4 KSA; the XOR stream is generated with the
/// ncm-specific output variant (see [`crypt`]).
fn key_box(key: &[u8]) -> Result<[u8; 256], String> {
    if key.is_empty() || key.len() > 256 {
        return Err("INVALID_CONTAINER: NCM stream key length".into());
    }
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

/// In-place stream XOR. `offset` is the position inside the audio payload; the
/// same function encrypts and decrypts. Byte-exact port of the ncmdump family
/// (`j = (offset + i + 1) & 0xff`, no S-box swap during output).
pub(crate) fn crypt(data: &mut [u8], box_: &[u8; 256], offset: u64) {
    for (i, b) in data.iter_mut().enumerate() {
        let j = ((offset + i as u64 + 1) & 255) as usize;
        let a = box_[j] as usize;
        *b ^= box_[box_[j].wrapping_add(box_[(a + j) & 255]) as usize];
    }
}

/// Decode one `.ncm` stream. Returns the sniffed audio extension and the exact
/// number of audio bytes written.
pub(crate) fn decrypt_stream<R: Read + Seek, W: Write>(
    source: &mut R,
    output: &mut W,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<(String, u64), String> {
    check(cancelled)?;
    let len = source.seek(SeekFrom::End(0)).map_err(|e| format!("INPUT_IO: {e}"))?;
    if len < 18 {
        return Err("INVALID_CONTAINER: NCM 文件不完整（可能没有下载完）".into());
    }
    source.seek(SeekFrom::Start(0)).map_err(|e| format!("INPUT_IO: {e}"))?;
    let mut head = [0u8; 10];
    read_exact(source, &mut head)?;
    if &head[..8] != MAGIC {
        return Err("INVALID_CONTAINER: NCM magic（不是网易云加密文件，或文件已损坏）".into());
    }
    let mut remaining = len - 10;
    let key_len = read_u32(source)?;
    remaining -= 4;
    if key_len == 0 || key_len > KEY_BLOCK_LIMIT || key_len as u64 + 4 > remaining {
        return Err("INVALID_CONTAINER: NCM key block".into());
    }
    let mut key_block = vec![0u8; key_len];
    read_exact(source, &mut key_block)?;
    remaining -= key_len as u64;
    for b in &mut key_block {
        *b ^= 0x64;
    }
    let key = cipher_key(&key_block)?;
    let box_ = key_box(&key)?;
    check(cancelled)?;

    let meta_len = read_u32(source)?;
    remaining -= 4;
    if meta_len > META_LIMIT || meta_len as u64 > remaining {
        return Err("INVALID_CONTAINER: NCM metadata length".into());
    }
    // Metadata is irrelevant to the audio stream and never parsed here.
    skip_exact(source, meta_len)?;
    remaining -= meta_len as u64;

    if remaining < 13 {
        return Err("INVALID_CONTAINER: NCM cover frame（文件不完整）".into());
    }
    let mut reserved5 = [0u8; 5];
    read_exact(source, &mut reserved5)?;
    let frame_len = read_u32(source)?;
    let image_len = read_u32(source)?;
    remaining -= 13;
    if image_len > COVER_LIMIT || frame_len < image_len || frame_len as u64 > remaining {
        return Err("INVALID_CONTAINER: NCM cover frame lengths".into());
    }
    skip_exact(source, frame_len)?; // image + (frameLen - imageLen) trailing bytes
    remaining -= frame_len as u64;

    let mut block = vec![0u8; BLOCK];
    let mut offset = 0u64;
    let mut extension = None;
    while remaining > 0 {
        check(cancelled)?;
        let n = remaining.min(BLOCK as u64) as usize;
        read_exact(source, &mut block[..n])?;
        crypt(&mut block[..n], &box_, offset);
        if extension.is_none() {
            extension = Some(sniff(&block[..n])?.to_string());
        }
        check(cancelled)?;
        output.write_all(&block[..n]).map_err(|e| format!("OUTPUT_IO: {e}"))?;
        offset += n as u64;
        remaining -= n as u64;
    }
    let extension = extension.ok_or("INVALID_AUDIO: NCM 没有音频数据")?;
    Ok((extension, offset))
}

/// Encrypt-side counterpart of [`decrypt_stream`], used only by synthetic
/// fixtures/tests. `trailing` is the number of bytes between the cover image
/// and the audio (`4` matches the common crc32 slot; `0` matches files that
/// put the audio right after the image, e.g. the local `generated-cover.ncm`).
/// Fixture builder used by the test suite and the synthetic-fixture examples.
/// It is crate-private and unreachable from the decoding path; it exists so the
/// round-trip tests and the audit generator can build real container bytes
/// without any copyrighted sample or client key store.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn build(
    audio: &[u8],
    metadata_block: Option<&[u8]>,
    stream_key: &[u8],
    cover: Option<&[u8]>,
    trailing: usize,
) -> Vec<u8> {
    use cipher::BlockEncrypt;
    let mut out = MAGIC.to_vec();
    out.extend([0u8, 0u8]);
    let mut key_plain = KEY_PREFIX.to_vec();
    key_plain.extend(stream_key);
    let pad = 16 - key_plain.len() % 16;
    key_plain.extend(vec![pad as u8; pad]);
    let cipher = Aes128::new_from_slice(CORE_KEY).unwrap();
    let mut key_block = key_plain;
    for chunk in key_block.chunks_exact_mut(16) {
        cipher.encrypt_block(chunk.into());
    }
    for b in &mut key_block {
        *b ^= 0x64;
    }
    out.extend((key_block.len() as u32).to_le_bytes());
    out.extend(&key_block);
    match metadata_block {
        Some(block) => {
            out.extend((block.len() as u32).to_le_bytes());
            out.extend(block);
        }
        None => out.extend(0u32.to_le_bytes()),
    }
    out.extend([0u8; 5]);
    let image = cover.unwrap_or(&[]);
    out.extend(((image.len() + trailing) as u32).to_le_bytes());
    out.extend((image.len() as u32).to_le_bytes());
    out.extend(image);
    out.extend(vec![0u8; trailing]);
    let mut audio = audio.to_vec();
    crypt(&mut audio, &key_box(stream_key).unwrap(), 0);
    out.extend(audio);
    out
}
