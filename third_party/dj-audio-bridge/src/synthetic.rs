//! Test-only encrypt side + round-trip/negative fixtures for every container.
//!
//! The builders below are the inverse of the decoders: given plain audio and
//! invented, test-only keys they produce files with the exact on-disk layout of
//! each platform container, so `cargo test -p dj-audio-bridge` proves the
//! decryption byte-for-byte without any copyrighted or client-derived file.
//!
//! Key material used here is invented byte sequences (never read from a client,
//! never printed); nothing in this module ships in the product binary.
#![allow(dead_code)]
use crate::qmc2::Qmc2Crypto;
use crate::{legacy_kgm, ncm, qmc1};
use base64::{engine::general_purpose::STANDARD, Engine};
use md5::{Digest, Md5};
use std::collections::HashMap;

const KGM_MAGIC: [u8; 16] = [
    0x7c, 0xd5, 0x32, 0xeb, 0x86, 0x02, 0x7f, 0x4b, 0xa8, 0xaf, 0xa6, 0x8e, 0x0f, 0xff, 0x99, 0x14,
];
const VPR_MAGIC: [u8; 16] = [
    0x05, 0x28, 0xbc, 0x96, 0xe9, 0xe4, 0x5a, 0x43, 0x91, 0xaa, 0xbd, 0xd0, 0x7a, 0xf5, 0x36, 0x31,
];

// ---------------------------------------------------------------- audio stubs

fn lcg(len: usize, seed: u32) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1103515245).wrapping_add(12345);
            (state >> 16) as u8
        })
        .collect()
}

/// Recognizable plain audio: RIFF/WAVE header + deterministic payload.
pub(crate) fn wav_audio(len: usize) -> Vec<u8> {
    assert!(len >= 44);
    let mut v = b"RIFF".to_vec();
    v.extend(((len - 8) as u32).to_le_bytes());
    v.extend(b"WAVE");
    v.extend(lcg(len - 12, 0x51));
    v
}

/// Lossless-looking stub (FLAC magic) and lossy-looking stub (ID3 magic).
pub(crate) fn flac_audio(len: usize) -> Vec<u8> {
    let mut v = b"fLaC".to_vec();
    v.extend(lcg(len - 4, 0x71));
    v
}
pub(crate) fn mp3_audio(len: usize) -> Vec<u8> {
    let mut v = b"ID3".to_vec();
    v.extend(lcg(len - 3, 0x91));
    v
}

// ------------------------------------------------------------- QMC containers

fn map_ekey(key: &[u8]) -> String {
    STANDARD.encode(key)
}

/// Same construction as the public historical vectors: a 515-byte raw key makes
/// TC-TEA decoding fail structurally, so the whole decoded blob is the key.
fn rc4_ekey() -> String {
    let raw: Vec<u8> = (0..515u32).map(|i| ((i * 31 + 23) % 251 + 1) as u8).collect();
    STANDARD.encode(raw)
}

fn qmc2_encrypt(plain: &[u8], ekey: &str) -> Vec<u8> {
    let mut v = plain.to_vec();
    Qmc2Crypto::from_ekey(ekey).unwrap().decrypt(0, &mut v);
    v
}

/// qmc0: static cipher, no key, no trailer. The trailing u32 must read >= 0x400
/// or the planner would look for a key there, so the last ciphertext byte is
/// forced non-zero (the returned plaintext matches the produced file).
pub(crate) fn qmc0(plain: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut clean = plain.to_vec();
    let last = clean.len() - 1;
    let mut one = [0u8];
    qmc1::decrypt_at(last, &mut one);
    clean[last] = one[0] ^ 0x01; // ciphertext last byte becomes 0x01 -> u32 >= 0x400
    let mut file = clean.clone();
    qmc1::decrypt_at(0, &mut file);
    (file, clean)
}

/// mflac/mgg old style: encrypted audio + ekey text + LE u32 key length.
pub(crate) fn qmc_ekey_tail(plain: &[u8], ekey: &str) -> Vec<u8> {
    let mut out = qmc2_encrypt(plain, ekey);
    out.extend(ekey.as_bytes());
    out.extend((ekey.len() as u32).to_le_bytes());
    out
}

/// QTag trailer: `key,fields...` + BE u32 size + "QTag" (size excludes the tag).
pub(crate) fn qmc_qtag(plain: &[u8], ekey: &str) -> Vec<u8> {
    let mut out = qmc2_encrypt(plain, ekey);
    let tag = format!("{ekey},synthetic-song-id,2,测试");
    out.extend(tag.as_bytes());
    out.extend((tag.len() as u32).to_be_bytes());
    out.extend(b"QTag");
    out
}

/// MusicEx trailer: footer size + version + magic; the key is NOT in the file.
pub(crate) fn qmc_musicex(plain_encrypted: &[u8]) -> Vec<u8> {
    let mut out = plain_encrypted.to_vec();
    out.extend(16u32.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    out.extend(b"musicex\0");
    out
}

// ------------------------------------------------------------ KGM/VPR/KGG

fn kugou_md5(input: &[u8]) -> [u8; 16] {
    let digest = Md5::digest(input);
    let mut out = [0; 16];
    for i in (0..16).step_by(2) {
        out[i] = digest[14 - i];
        out[i + 1] = digest[15 - i];
    }
    out
}

/// v2 (legacy) and VPR: affine nibble transform with a 16-byte key at 0x1c.
pub(crate) fn kgm_legacy(plain: &[u8], key: &[u8; 16], vpr: bool) -> Vec<u8> {
    let mut header = vec![0u8; 128];
    header[..16].copy_from_slice(if vpr { &VPR_MAGIC } else { &KGM_MAGIC });
    header[0x10..0x14].copy_from_slice(&128u32.to_le_bytes());
    header[0x14..0x18].copy_from_slice(&2u32.to_le_bytes());
    header[0x1c..0x2c].copy_from_slice(key);
    let cipher = legacy_kgm::Cipher::new(&header, vpr).unwrap();
    // Invert the published decrypt: out = T(ct^key) ^ T(mask); with T linear
    // this yields exactly the historical generator's construction.
    let mut mask_stream = vec![0u8; plain.len()];
    cipher.decrypt_at(0, &mut mask_stream);
    let bytes = plain
        .iter()
        .zip(mask_stream)
        .map(|(b, c)| {
            let value = b ^ c;
            value ^ (value & 0x0f).wrapping_shl(4)
        })
        .collect::<Vec<_>>();
    header.extend(bytes);
    header
}

/// v3: slot-key cipher; file key material lives at 0x2c..0x3c.
pub(crate) fn kgm_v3(plain: &[u8]) -> Vec<u8> {
    let mut header = vec![0u8; 128];
    header[..16].copy_from_slice(&KGM_MAGIC);
    header[0x10..0x14].copy_from_slice(&128u32.to_le_bytes());
    header[0x14..0x18].copy_from_slice(&3u32.to_le_bytes());
    header[0x18..0x1c].copy_from_slice(&1u32.to_le_bytes());
    header[0x2c..0x3c].fill(9);
    let mut key = [0u8; 17];
    key[..16].copy_from_slice(&kugou_md5(&header[0x2c..0x3c]));
    key[16] = 0x6b;
    let slot = kugou_md5(&[0x6c, 0x2c, 0x2f, 0x27]);
    let bytes = plain
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let p = i as u32;
            let x = b ^ slot[i % 16] ^ p as u8 ^ (p >> 8) as u8 ^ (p >> 16) as u8 ^ (p >> 24) as u8;
            (x ^ x.wrapping_shl(4)) ^ key[i % 17]
        })
        .collect::<Vec<_>>();
    header.extend(bytes);
    header
}

/// v5 / KGG: header hash id + QMC2-encrypted audio (key from the client DB).
pub(crate) fn kgm_v5(plain: &[u8], ekey: &str, song_id: &str) -> Vec<u8> {
    let encrypted = qmc2_encrypt(plain, ekey);
    let mut file = vec![0u8; 128];
    file[..16].copy_from_slice(&KGM_MAGIC);
    file[0x10..0x14].copy_from_slice(&128u32.to_le_bytes());
    file[0x14..0x18].copy_from_slice(&5u32.to_le_bytes());
    file[0x44..0x48].copy_from_slice(&(song_id.len() as u32).to_le_bytes());
    file[0x48..0x48 + song_id.len()].copy_from_slice(song_id.as_bytes());
    file.extend(encrypted);
    file
}

// -------------------------------------------------------------------- Kuwo

pub(crate) fn kwm(plain: &[u8], number: u64, tme_magic: bool) -> Vec<u8> {
    let key = number.to_string();
    let pre = b"MoOtOiTvINGwd2E6n0E1i7L5t2IoOoNk";
    let mut out = vec![0u8; 0x400];
    if tme_magic {
        out[..16].copy_from_slice(b"yeelion-kuwo-tme");
    } else {
        out[..16].copy_from_slice(b"yeelion-kuwo\0\0\0\0");
    }
    out[0x18..0x20].copy_from_slice(&number.to_le_bytes());
    out.extend(plain.iter().enumerate().map(|(i, b)| {
        b ^ pre[i % 32] ^ key.as_bytes()[(i % 32) % key.len()]
    }));
    out
}

// -------------------------------------------------------------------- NCM

/// A structurally valid metadata block (the bridge skips it; the layout still
/// matches the real container so the fixture can be inspected by other tools).
pub(crate) fn ncm_metadata_block(json: &str) -> Vec<u8> {
    use aes::Aes128;
    use cipher::{BlockEncrypt, KeyInit};
    let meta_key: &[u8; 16] = b"#14ljk_!\\]&0U<'(";
    let mut plain = b"music:".to_vec();
    plain.extend(json.as_bytes());
    let pad = 16 - plain.len() % 16;
    plain.extend(vec![pad as u8; pad]);
    let cipher = Aes128::new_from_slice(meta_key).unwrap();
    for chunk in plain.chunks_exact_mut(16) {
        cipher.encrypt_block(chunk.into());
    }
    let encoded = STANDARD.encode(&plain);
    let mut block = b"163 key(Don't modify):".to_vec();
    block.extend(encoded.as_bytes());
    for b in &mut block {
        *b ^= 0x63;
    }
    block
}

// ------------------------------------------------------------------ helpers

fn dec(data: &[u8], name: &str, ekey: Option<&str>) -> Result<(Vec<u8>, String), String> {
    crate::decrypt(data, name, ekey).map(|d| (d.bytes, d.extension))
}

fn dec_keys(data: &[u8], name: &str, keys: &HashMap<String, String>) -> Result<(Vec<u8>, String), String> {
    crate::decrypt_with_keys(data, name, None, keys).map(|d| (d.bytes, d.extension))
}

fn assert_roundtrip(file: &[u8], name: &str, ekey: Option<&str>, plain: &[u8], ext: &str) {
    let (bytes, detected) = dec(file, name, ekey).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(bytes, plain, "{name}: decrypted bytes differ from the original audio");
    assert_eq!(detected, ext, "{name}: sniffed extension");
}

// ===================================================================== tests

// --------------------------------------------------- F1: normal fixtures

#[test]
fn f1_ncm_flac_with_metadata_and_cover() {
    let plain = flac_audio(200_000);
    let key = lcg(16, 7);
    let file = ncm::build(
        &plain,
        Some(&ncm_metadata_block(r#"{"musicName":"Synthetic","artist":[["Tester"]],"album":"A","format":"flac"}"#)),
        &key,
        Some(b"\x89PNG\r\n\x1a\n synthetic cover bytes"),
        4,
    );
    assert_roundtrip(&file, "song.ncm", None, &plain, "flac");
}

#[test]
fn f1_ncm_mp3_without_cover_matches_local_generated_layout() {
    // trailing == 0 mirrors the local generated-cover.ncm (audio right after the
    // image, frameLen == imageLen).
    let plain = mp3_audio(150_000);
    let key = lcg(16, 11);
    let file = ncm::build(&plain, None, &key, None, 0);
    assert_roundtrip(&file, "song.ncm", None, &plain, "mp3");
    // and the same content under a wrong, disguised name still decodes
    assert_roundtrip(&file, "renamed.mflac", None, &plain, "mp3");
}

#[test]
fn f1_qmc_static_qmc0_v1() {
    let plain = mp3_audio(120_000);
    let (file, clean) = qmc0(&plain);
    assert_roundtrip(&file, "song.qmc0", None, &clean, "mp3");
}

#[test]
fn f1_qmc_map_and_rc4_ekey_tails_v2() {
    let plain = flac_audio(180_000);
    let map_key = map_ekey(&lcg(8, 3));
    assert_roundtrip(&qmc_ekey_tail(&plain, &map_key), "song.mflac", None, &plain, "flac");
    let rc4_key = rc4_ekey();
    assert_roundtrip(&qmc_ekey_tail(&plain, &rc4_key), "song.mgg", None, &plain, "flac");
}

#[test]
fn f1_qmc_qtag_and_musicex() {
    let plain = mp3_audio(90_000);
    let map_key = map_ekey(&lcg(8, 5));
    assert_roundtrip(&qmc_qtag(&plain, &map_key), "song.mflac", None, &plain, "mp3");
    // MusicEx embeds no key: explicit key file required, and then it decodes.
    let musicex = qmc_musicex(&qmc2_encrypt(&plain, &map_key));
    let err = dec(&musicex, "song.mflac", None).unwrap_err();
    assert!(err.starts_with("NEEDS_QQ_KEY"), "{err}");
    assert_roundtrip(&musicex, "song.mflac", Some(&map_key), &plain, "mp3");
}

#[test]
fn f1_kgm_versions_and_vpr() {
    let plain = flac_audio(100_000);
    let key16: [u8; 16] = lcg(16, 13).try_into().unwrap();
    assert_roundtrip(&kgm_legacy(&plain, &key16, false), "song.kgm", None, &plain, "flac");
    let mp3 = mp3_audio(70_000);
    assert_roundtrip(&kgm_legacy(&mp3, &key16, true), "song.vpr", None, &mp3, "mp3");
    assert_roundtrip(&kgm_v3(&plain), "song.kgma", None, &plain, "flac");
    // v5 needs the client key database; the key map is the in-memory equivalent.
    let ekey = map_ekey(&lcg(8, 17));
    let mut keys = HashMap::new();
    keys.insert("synthetic-song-id".to_string(), ekey.clone());
    let file = kgm_v5(&plain, &ekey, "synthetic-song-id");
    let (bytes, ext) = dec_keys(&file, "song.kgg", &keys).unwrap();
    assert_eq!(bytes, plain);
    assert_eq!(ext, "flac");
    // Without any key material the failure must be explicit Chinese guidance.
    let err = dec(&file, "song.kgg", None).unwrap_err();
    assert!(err.starts_with("NEEDS_KUGOU_KEY"), "{err}");
    assert!(err.contains("酷狗"), "{err}");
}

#[test]
fn f1_kwm_both_magics() {
    let plain = wav_audio(140_000);
    assert_roundtrip(&kwm(&plain, 123456789, true), "song.kwm", None, &plain, "wav");
    assert_roundtrip(&kwm(&plain, u64::MAX, false), "song.kwm", None, &plain, "wav");
}

// ------------------------- ported MusicUnlock algorithm vectors (独立向量)

#[test]
fn qmc_static_cipher_matches_musicunlock_vectors() {
    // Ported from Lin-M11/MusicUnlock QmcAlgorithmTest.kt (staticCipherOffset0,
    // staticCipherOffset0x7ff8) — independent expected bytes, not a round trip.
    let mut buf = [0u8; 16];
    qmc1::decrypt_at(0, &mut buf);
    assert_eq!(
        buf,
        [0xC3, 0x4A, 0xD6, 0xCA, 0x90, 0x67, 0xF7, 0x52, 0xD8, 0xA1, 0x66, 0x62, 0x9F, 0x5B, 0x09, 0x00]
    );
    let mut buf = [0u8; 16];
    qmc1::decrypt_at(0x7ff8, &mut buf);
    assert_eq!(
        buf,
        [0xD8, 0x52, 0xF7, 0x67, 0x90, 0xCA, 0xD6, 0x4A, 0x4A, 0xD6, 0xCA, 0x90, 0x67, 0xF7, 0x52, 0xD8]
    );
    // The 0x7fff boundary is inside the first period (Kotlin: `if (off > 0x7FFF)`).
    let mut one = [0u8; 1];
    qmc1::decrypt_at(0x7fff, &mut one);
    assert_eq!(one[0], 0x4A);
}

#[test]
fn qmc2_eight_byte_map_key_matches_published_formula() {
    // 8-byte raw key -> map branch (same path MusicUnlock's MapCipher uses).
    // Expected bytes recomputed from the published formula, transcribed from
    // Lin-M11/MusicUnlock QmcCipher.kt:74-86 (idx = (off*off + 71214) % n,
    // rotate(key[idx], idx & 7)), so the real entry point is cross-checked
    // against the Kotlin source rather than against itself.
    let key_bytes = [0xf1u8, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8];
    let ekey = STANDARD.encode(key_bytes);
    let crypto = Qmc2Crypto::from_ekey(&ekey).unwrap();
    let mut zeros = [0u8; 16];
    crypto.decrypt(0, &mut zeros);
    let expected: Vec<u8> = (0..16)
        .map(|i: usize| {
            let idx = (i * i + 71214) % key_bytes.len();
            let bits = (idx + 4) % 8;
            let value = key_bytes[idx] as u32;
            ((value << bits | value >> bits) & 0xff) as u8
        })
        .collect();
    assert_eq!(&zeros[..], &expected[..]);
}

// ------------------------------------------- F2/F3: truncation & wrong key

#[test]
fn f3_truncated_containers_are_explicit_errors() {
    // Structural truncation (magic/version/key block/size fields/tail markers)
    // must always be an explicit error. A cut inside a raw audio payload whose
    // length is defined as "rest of file" (NCM, QMC) cannot be distinguished by
    // the container itself — the decoder must then return exactly the surviving
    // prefix (never invented bytes); rejecting such a file is the caller's
    // audio-decode/receipt check, asserted explicitly below.
    let plain = flac_audio(60_000);
    let ncm_file = ncm::build(&plain, None, &lcg(16, 19), Some(b"cover"), 4);
    for cut in [0usize, 5, 12, 30, 70, 78, 86] {
        assert!(dec(&ncm_file[..cut], "trunc.ncm", None).is_err(), "ncm cut {cut}");
    }
    let cut = ncm_file.len() / 2;
    let (bytes, _) = dec(&ncm_file[..cut], "trunc.ncm", None).unwrap();
    assert!(bytes.len() < plain.len(), "mid-audio cut must not fill in bytes");
    assert_eq!(&bytes[..], &plain[..bytes.len()], "survivors must be an exact prefix");
    let map_file = qmc_ekey_tail(&plain, &map_ekey(&lcg(8, 21)));
    for cut in [0usize, 3, 50, map_file.len() - 1] {
        assert!(dec(&map_file[..cut], "trunc.mflac", None).is_err(), "qmc cut {cut}");
    }
    let v3 = kgm_v3(&plain);
    for cut in [0usize, 10, 60] {
        assert!(dec(&v3[..cut], "trunc.kgm", None).is_err(), "kgm cut {cut}");
    }
    let kwm_file = kwm(&plain, 42, true);
    for cut in [0usize, 0x100, 0x3ff] {
        assert!(dec(&kwm_file[..cut], "trunc.kwm", None).is_err(), "kwm cut {cut}");
    }
    // Payload-tail truncation: the container stores no audio length, so the only
    // defensible behavior is the exact surviving prefix — never invented bytes.
    for (file, name) in [
        (&ncm_file, "trunc.ncm"),
        (&v3, "trunc.kgm"),
        (&kwm_file, "trunc.kwm"),
    ] {
        let cut = file.len() / 2;
        let (bytes, _) = dec(&file[..cut], name, None)
            .unwrap_or_else(|e| panic!("{name} cut {cut}: {e}"));
        assert!(bytes.len() < plain.len(), "{name} cut {cut}");
        assert_eq!(&bytes[..], &plain[..bytes.len()], "{name} cut {cut}");
    }
}

#[test]
fn f3_wrong_key_never_silently_succeeds() {
    let plain = flac_audio(80_000);
    let good = map_ekey(&lcg(8, 23));
    let bad = map_ekey(&lcg(8, 29));
    let file = qmc_ekey_tail(&plain, &good);
    // Explicitly supplied wrong key wins over the embedded one -> must fail.
    let err = dec(&file, "song.mflac", Some(&bad)).unwrap_err();
    assert!(err.starts_with("INVALID_AUDIO") || err.starts_with("INVALID_KEY"), "{err}");
    // Corrupted key block in NCM must be rejected, never decoded as noise.
    let mut ncm_file = ncm::build(&plain, None, &lcg(16, 31), None, 0);
    ncm_file[14] ^= 0xff;
    assert!(dec(&ncm_file, "corrupt.ncm", None).is_err());
    // Wrong key map for KGM v5 surfaces guidance, not a bad file.
    let ekey = map_ekey(&lcg(8, 37));
    let file = kgm_v5(&plain, &ekey, "song-a");
    let mut keys = HashMap::new();
    keys.insert("some-other-song".to_string(), ekey.clone());
    let err = dec_keys(&file, "song.kgg", &keys).unwrap_err();
    assert!(err.starts_with("NEEDS_KUGOU_KEY"), "{err}");
    // KWM with flipped key bytes: decrypted header check must reject it.
    let mut kwm_file = kwm(&plain, 777, true);
    kwm_file[0x18] ^= 0x01;
    assert!(dec(&kwm_file, "bad.kwm", None).is_err());
}

#[test]
fn f3_disguised_extensions_decode_by_content() {
    let plain = wav_audio(50_000);
    // Kugou content under a random name.
    let (bytes, ext) = dec(&kgm_v3(&plain), "renamed.bin", None).unwrap();
    assert_eq!(bytes, plain);
    assert_eq!(ext, "wav");
    // Kuwo content under a random name.
    let (bytes, ext) = dec(&kwm(&plain, 99, true), "renamed.dat", None).unwrap();
    assert_eq!(bytes, plain);
    assert_eq!(ext, "wav");
    // QTag trailer under a random name.
    let map_key = map_ekey(&lcg(8, 41));
    let (bytes, ext) = dec(&qmc_qtag(&plain, &map_key), "renamed.unknown", None).unwrap();
    assert_eq!(bytes, plain);
    assert_eq!(ext, "wav");
}

#[test]
fn f3_empty_tiny_and_junk_files_never_produce_audio() {
    for ext in ["ncm", "qmc0", "mflac", "mgg", "kgg", "kgm", "kgma", "vpr", "kwm"] {
        assert!(dec(&[], &format!("x.{ext}"), None).is_err(), "empty {ext}");
        assert!(dec(&[0u8; 7], &format!("x.{ext}"), None).is_err(), "tiny {ext}");
        assert!(dec(&[0x41u8; 200], &format!("x.{ext}"), None).is_err(), "junk {ext}");
    }
}

#[test]
fn f3_stag_and_musicex_render_plain_language_guidance() {
    let mut stag = mp3_audio(10_000);
    stag.extend(b"STag");
    let err = dec(&stag, "song.mflac", None).unwrap_err();
    assert!(err.starts_with("NEEDS_QQ_KEY"), "{err}");
    assert!(err.contains("QQ 音乐") && err.contains("重新下载"), "{err}");
    assert!(!err.contains("请提供密钥"), "{err}");
    let musicex = qmc_musicex(&mp3_audio(10_000));
    let err = dec(&musicex, "song.mflac", None).unwrap_err();
    assert!(err.starts_with("NEEDS_QQ_KEY"), "{err}");
    assert!(err.contains("QQ 音乐") && err.contains("重新下载"), "{err}");
    assert!(!err.contains("请提供密钥"), "{err}");
}

// --------------------------------------------------- F4: metadata variants

#[test]
fn f4_ncm_metadata_and_cover_variants_keep_the_audio_exact() {
    let plain = flac_audio(64_000);
    let key = lcg(16, 43);
    let cover = b"\x89PNG\r\n\x1a\n0123456789";
    // Corrupt/non-UTF8 metadata bytes: the audio stream must still decode
    // byte-for-byte (tag repair is a separate, non-destructive step).
    let variants: [(Option<Vec<u8>>, Option<&[u8]>, usize); 4] = [
        (
            Some(ncm_metadata_block(
                r#"{"musicName":"标题","artist":[["艺人"]]}"#,
            )),
            Some(&cover[..]),
            4,
        ),
        (None, Some(&cover[..]), 4),
        (Some(vec![0x63, 0xff, 0xfe, 0x80, 0x00]), None, 0),
        (Some(ncm_metadata_block(r#"{"musicName":""}"#)), None, 4),
    ];
    for (index, (meta, img, trailing)) in variants.iter().enumerate() {
        let file = ncm::build(&plain, meta.as_deref(), &key, *img, *trailing);
        let (bytes, ext) =
            dec(&file, "variant.ncm", None).unwrap_or_else(|e| panic!("variant {index}: {e}"));
        assert_eq!(bytes, plain, "variant {index}");
        assert_eq!(ext, "flac", "variant {index}");
    }
}

// ---------------------------------------------------- key hygiene (sentinel)

#[test]
fn key_material_never_leaks_into_error_strings() {
    let plain = flac_audio(40_000);
    let sentinel = map_ekey(&lcg(8, 47));
    // Failure paths that involve the key: wrong-key and truncated containers.
    let file = qmc_ekey_tail(&plain, &sentinel);
    let err = dec(&file, "song.mflac", Some(&rc4_ekey())).unwrap_err();
    assert!(!err.contains(&sentinel), "{err}");
    let mut truncated = file.clone();
    truncated.truncate(file.len() - 1);
    if let Err(err) = dec(&truncated, "song.mflac", None) {
        assert!(!err.contains(&sentinel), "{err}");
    }
    // The plain-language copy never contains the key either.
    assert!(!crate::messages::QQ_MUSICEX_REDOWNLOAD_ZH.contains(&sentinel));
}
