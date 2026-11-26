//! Test-only generator: NCM wrappers, negative samples, and disguised names.
//!
//! Same rules as `synthetic_files.rs`: only self-generated audio and invented
//! keys; it never downloads music, never reads a client profile/credential
//! store, and never prints key material. Every produced file is decoded again
//! through the public library API and must either round-trip byte-exactly or
//! be rejected with an explicit error code (negative samples).
#![allow(dead_code)]
#[path = "../src/ncm.rs"]
mod ncm;
#[path = "../src/sniff.rs"]
mod sniff;
#[path = "../vendor/qmc2.rs"]
mod qmc2;
use base64::{engine::general_purpose::STANDARD, Engine};
use md5::{Digest, Md5};
use std::{fs, path::Path};

fn write(root: &Path, name: &str, bytes: &[u8]) {
    let p = root.join(name);
    assert!(!p.exists(), "refusing to overwrite {name}");
    fs::write(p, bytes).unwrap();
}

fn lcg(len: usize, seed: u32) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1103515245).wrapping_add(12345);
            (state >> 16) as u8
        })
        .collect()
}

fn kg_md5(bytes: &[u8]) -> [u8; 16] {
    let digest = Md5::digest(bytes);
    let mut out = [0; 16];
    for i in (0..16).step_by(2) {
        out[i] = digest[14 - i];
        out[i + 1] = digest[15 - i];
    }
    out
}

/// Realistic NCM metadata block: AES-128-ECB(meta_key, "music:" + json), base64,
/// prefixed and XOR 0x63 (the decoder skips it, but fixtures should look real).
fn ncm_metadata_block(json: &str) -> Vec<u8> {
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
    let mut block = b"163 key(Don't modify):".to_vec();
    block.extend(STANDARD.encode(&plain).as_bytes());
    for b in &mut block {
        *b ^= 0x63;
    }
    block
}

fn kgm_v3_wrap(plain: &[u8]) -> Vec<u8> {
    let magic = [
        0x7c, 0xd5, 0x32, 0xeb, 0x86, 0x02, 0x7f, 0x4b, 0xa8, 0xaf, 0xa6, 0x8e, 0x0f, 0xff, 0x99,
        0x14,
    ];
    let mut header = vec![0; 128];
    header[..16].copy_from_slice(&magic);
    header[0x10..0x14].copy_from_slice(&128u32.to_le_bytes());
    header[0x14..0x18].copy_from_slice(&3u32.to_le_bytes());
    header[0x18..0x1c].copy_from_slice(&1u32.to_le_bytes());
    header[0x2c..0x3c].fill(9);
    let mut key = [0; 17];
    key[..16].copy_from_slice(&kg_md5(&header[0x2c..0x3c]));
    key[16] = 0x6b;
    let slot = kg_md5(&[0x6c, 0x2c, 0x2f, 0x27]);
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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    assert_eq!(args.len(), 2, "usage: platform_fixtures <plain-audio> <new-out-dir>");
    let plain = fs::read(&args[0]).unwrap();
    let out = Path::new(&args[1]);
    assert!(out.is_absolute() && !out.exists());
    fs::create_dir(out).unwrap();

    let stream_key = lcg(16, 0x5a);
    let cover = b"\x89PNG\r\n\x1a\nSyntheticCoverFixture".to_vec();
    let mut verified = 0u32;

    let mut check = |name: &str, file: &[u8], ekey: Option<&str>, expect_ok: bool| {
        let result = dj_audio_bridge::decrypt(file, name, ekey);
        match (result, expect_ok) {
            (Ok(audio), true) => {
                assert_eq!(audio.bytes, plain, "{name}: bytes differ");
                println!(
                    "{{\"file\":\"{name}\",\"status\":\"ok\",\"extension\":\"{}\",\"bytes\":{}}}",
                    audio.extension,
                    audio.bytes.len()
                );
                verified += 1;
            }
            (Err(e), false) => {
                let code = e.split(':').next().unwrap_or(&e).trim();
                println!("{{\"file\":\"{name}\",\"status\":\"rejected\",\"code\":\"{code}\"}}");
                verified += 1;
            }
            (Ok(_), false) => panic!("{name}: expected rejection, got a decode"),
            (Err(e), true) => panic!("{name}: {e}"),
        }
    };

    // Positive: canonical NCM layout (metadata + cover + 4-byte frame trailer).
    let ncm_file = ncm::build(
        &plain,
        Some(&ncm_metadata_block(
            r#"{"musicName":"Synthetic","artist":[["Tester"]],"album":"A","format":"lossless"}"#,
        )),
        &stream_key,
        Some(&cover),
        4,
    );
    write(out, "ncm.flac", &ncm_file);
    check("ncm.flac", &ncm_file, None, true);

    // Positive: no metadata, no cover, no trailing slot (layout variant).
    let bare = ncm::build(&plain, None, &stream_key, None, 0);
    write(out, "ncm-nocover.ncm", &bare);
    check("ncm-nocover.ncm", &bare, None, true);

    // Positive: NCM bytes under a foreign name — content must win.
    write(out, "renamed-ncm.mflac", &ncm_file);
    check("renamed-ncm.mflac", &ncm_file, None, true);

    // Positive: KGM v3 under an unknown extension — magic must win.
    let v3 = kgm_v3_wrap(&plain);
    write(out, "renamed-kgm.bin", &v3);
    check("renamed-kgm.bin", &v3, None, true);

    // Negative set.
    write(out, "truncated.ncm", &ncm_file[..40]);
    check("truncated.ncm", &ncm_file[..40], None, false);
    let mut bad_key = ncm_file.clone();
    bad_key[14] ^= 0xff;
    write(out, "badkey.ncm", &bad_key);
    check("badkey.ncm", &bad_key, None, false);
    write(out, "empty.ncm", &[]);
    check("empty.ncm", &[], None, false);
    let ekey = STANDARD.encode(lcg(8, 3));
    let mut encrypted = plain.clone();
    qmc2::Qmc2Crypto::from_ekey(&ekey).unwrap().decrypt(0, &mut encrypted);
    let mut stag = encrypted.clone();
    stag.extend(b"STag");
    write(out, "stag.mflac", &stag);
    check("stag.mflac", &stag, None, false);
    let mut musicex = encrypted.clone();
    musicex.extend(16u32.to_le_bytes());
    musicex.extend(1u32.to_le_bytes());
    musicex.extend(b"musicex\0");
    write(out, "musicex.mflac", &musicex);
    check("musicex.mflac", &musicex, None, false);
    check("musicex.mflac(ekey)", &musicex, Some(&ekey), true);
    write(out, "public-synthetic-ekey.txt", ekey.as_bytes());

    println!(
        "{{\"status\":\"GENERATED_PLATFORM_FIXTURES\",\"plaintext_bytes\":{},\"checked\":{}}}",
        plain.len(),
        verified
    );
}
