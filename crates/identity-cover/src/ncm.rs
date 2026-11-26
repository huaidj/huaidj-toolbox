//! Header-only adaptation of v45 ncm.rs and ncmdump-go 1.7.5 (MIT).
//! No audio key decrypt, keybox, stream cipher, conversion, or remote request.
use crate::{Metadata, ResolveError, SourceFacts};
use aes::{
    cipher::{BlockDecrypt, KeyInit},
    Aes128,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};
pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
struct Bounded<'a, R> {
    r: &'a mut R,
    at: u64,
    len: u64,
    hash: Sha256,
}
impl<R: Read> Bounded<'_, R> {
    fn take(&mut self, n: usize, max: usize) -> Result<Vec<u8>, String> {
        if n > max || (n as u64) > self.len.saturating_sub(self.at) {
            return Err("invalid_length_or_truncated".into());
        }
        let mut b = vec![0; n];
        self.r
            .read_exact(&mut b)
            .map_err(|_| "truncated_or_io".to_string())?;
        self.at += n as u64;
        self.hash.update(&b);
        Ok(b)
    }
    fn u32(&mut self) -> Result<usize, String> {
        Ok(u32::from_le_bytes(self.take(4, 4)?.try_into().unwrap()) as usize)
    }
    fn discard(&mut self, mut n: usize, max: usize) -> Result<(), String> {
        if n > max {
            return Err("invalid_length".into());
        }
        while n > 0 {
            let m = n.min(65536);
            self.take(m, m)?;
            n -= m;
        }
        Ok(())
    }
}
fn decrypt(mut data: Vec<u8>) -> Result<Vec<u8>, String> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err("metadata_aes_length".into());
    }
    let c = Aes128::new_from_slice(b"#14ljk_!\\]&0U<'(").unwrap();
    for b in data.chunks_exact_mut(16) {
        c.decrypt_block(b.into());
    }
    let p = *data.last().unwrap() as usize;
    if p == 0 || p > 16 || !data[data.len() - p..].iter().all(|b| *b as usize == p) {
        return Err("metadata_padding".into());
    }
    data.truncate(data.len() - p);
    Ok(data)
}
fn metadata(mut data: Vec<u8>) -> Result<Metadata, String> {
    for b in &mut data {
        *b ^= 0x63;
    }
    if !data.starts_with(b"163 key(Don't modify):") {
        return Err("metadata_prefix".into());
    }
    // Prefix is 22 bytes, exactly as fixed upstream reader.
    let encoded: Vec<_> = data[22..]
        .iter()
        .copied()
        .filter(|b| !matches!(b, b'\r' | b'\n'))
        .collect();
    let plain = decrypt(STANDARD.decode(encoded).map_err(|_| "metadata_base64")?)?;
    if !plain.starts_with(b"music:") {
        return Err("metadata_payload".into());
    }
    let v: serde_json::Value = serde_json::from_slice(&plain[6..]).map_err(|_| "metadata_json")?;
    if !v.is_object() {
        return Err("metadata_object".into());
    }
    let text = |k: &str| v[k].as_str().filter(|s| s.len() <= 4096).map(str::to_owned);
    let id = |v: &serde_json::Value| {
        v.as_u64().map(|n| n.to_string()).or_else(|| {
            v.as_str()
                .filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_digit()))
                .map(str::to_owned)
        })
    };
    let rows = v["artist"].as_array();
    Ok(Metadata {
        id_namespace: Some("netease_music".into()),
        title: text("musicName"),
        album: text("album"),
        version: text("version"),
        music_id: id(&v["musicId"]),
        album_id: id(&v["albumId"]),
        duration_ms: v["duration"].as_u64(),
        artists: rows
            .map(|rs| {
                rs.iter()
                    .filter_map(|r| {
                        r.get(0)?
                            .as_str()
                            .filter(|s| s.len() <= 4096)
                            .map(str::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default(),
        artist_ids: rows
            .map(|rs| rs.iter().filter_map(|r| id(r.get(1)?)).collect())
            .unwrap_or_default(),
        // URL is provenance only. Strip query/fragment; never log token material.
        album_pic_url: text("albumPic").and_then(|u| {
            let authority = u
                .split_once("://")
                .map(|(_, rest)| rest.split('/').next().unwrap_or(""));
            if (u.starts_with("https://") || u.starts_with("http://"))
                && !u.chars().any(char::is_control)
                && authority.is_some_and(|a| !a.is_empty() && !a.contains('@'))
            {
                Some(u.split(['?', '#']).next().unwrap().to_owned())
            } else {
                None
            }
        }),
    })
}
pub fn inspect_ncm(reader: &mut (impl Read + Seek), len: u64) -> Result<SourceFacts, ResolveError> {
    reader.seek(SeekFrom::Start(0)).map_err(|_| "seek_failed")?;
    let mut r = Bounded {
        r: reader,
        at: 0,
        len,
        hash: Sha256::new(),
    };
    if r.take(8, 8)? != b"CTENFDAM" {
        return Err("invalid_magic".into());
    }
    r.take(2, 2)?;
    let keylen = r.u32()?;
    r.discard(keylen, 1024 * 1024)?; // never decrypt the audio key
    let metalen = r.u32()?;
    let raw = r.take(metalen, 4 * 1024 * 1024)?;
    let (meta, meta_status) = if raw.is_empty() {
        (Metadata::default(), "missing")
    } else {
        match metadata(raw) {
            Ok(m) => (m, "decoded"),
            Err(_) => (Metadata::default(), "corrupt"),
        }
    };
    r.take(5, 5)?;
    let reserved = r.u32()?;
    let actual = r.u32()?;
    if actual > reserved || reserved > 20 * 1024 * 1024 {
        return Err("invalid_cover_lengths".into());
    }
    let image = r.take(actual, 20 * 1024 * 1024)?;
    r.discard(reserved - actual, 20 * 1024 * 1024)?;
    let mut f = SourceFacts {
        provider: "ncm_local".into(),
        format: "ncm".into(),
        source_len: len,
        audio_offset: r.at,
        prefix_sha256: format!("{:x}", r.hash.finalize()),
        metadata: meta,
        metadata_status: meta_status.into(),
        network: "not_run".into(),
        ..Default::default()
    };
    if actual == 0 {
        f.status = "no_cover".into();
        f.cover_validation = "absent".into();
    } else if let Some((mime, w, h)) = crate::image_decode::validate(&image) {
        f.status = "cover_found".into();
        f.cover_sha256 = Some(sha256(&image));
        f.cover_mime = Some(mime);
        f.cover_width = Some(w);
        f.cover_height = Some(h);
        f.cover_bytes = image;
        f.cover_validation = "decoded_bounded_windows_gdiplus".into();
    } else {
        f.status = "corrupt_cover".into();
        f.cover_validation = "rejected_header".into();
    }
    if meta_status == "corrupt" {
        f.reasons.push("metadata_corrupt_identity_unbound".into());
    }
    Ok(f)
}
