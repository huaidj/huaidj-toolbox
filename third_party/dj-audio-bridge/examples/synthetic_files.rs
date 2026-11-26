//! Test-only generator: self-generated audio, historical public cipher modules.
//! It never downloads music or reads a client profile/credential store.
#![allow(dead_code)]
#[path = "../src/legacy_kgm.rs"]
mod legacy_kgm;
#[path = "../vendor/qmc1.rs"]
mod qmc1;
#[path = "../vendor/qmc2.rs"]
mod qmc2;
use base64::{engine::general_purpose::STANDARD, Engine};
use md5::{Digest, Md5};
use std::{fs, path::Path};
fn write(root: &Path, name: &str, bytes: &[u8]) {
    let p = root.join(name);
    assert!(!p.exists());
    fs::write(p, bytes).unwrap();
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
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    assert_eq!(args.len(), 2);
    let plain = fs::read(&args[0]).unwrap();
    let out = Path::new(&args[1]);
    assert!(out.is_absolute() && !out.exists());
    fs::create_dir(out).unwrap();
    let mut bytes = plain.clone();
    qmc1::decrypt(&mut bytes);
    write(out, "static.qmc0", &bytes);
    for (name, fixture) in [("map", "mflac_map"), ("rc4", "mflac_rc4")] {
        let raw = fs::read(
            std::env::var_os("MIXTAPE_QMC_TEST_FIXTURES").map(std::path::PathBuf::from).unwrap_or_else(||
                Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/synthetic-qmc"))
                .join(format!("{fixture}_key_raw.bin")),
        )
        .unwrap();
        let key = String::from_utf8(raw.clone()).unwrap();
        let mut bytes = plain.clone();
        qmc2::Qmc2Crypto::from_ekey(&key)
            .unwrap()
            .decrypt(0, &mut bytes);
        let mut embedded = bytes.clone();
        embedded.extend(&raw);
        embedded.extend((raw.len() as u32).to_le_bytes());
        write(out, &format!("{name}.mflac"), &embedded);
        if name == "map" {
            let tag = format!("{key},synthetic-song-id,2");
            let mut qtag = bytes.clone();
            qtag.extend(tag.as_bytes());
            qtag.extend((tag.len() as u32).to_be_bytes());
            qtag.extend(b"QTag");
            write(out, "qtag.mflac", &qtag);
            let mut musicex = bytes.clone();
            musicex.extend(16u32.to_le_bytes());
            musicex.extend(1u32.to_le_bytes());
            musicex.extend(b"musicex\0");
            write(out, "musicex.mflac", &musicex);
            write(out, "public-synthetic.key", key.as_bytes());
            let mut header = vec![0; 128];
            header[..16].copy_from_slice(&[
                0x7c, 0xd5, 0x32, 0xeb, 0x86, 0x02, 0x7f, 0x4b, 0xa8, 0xaf, 0xa6, 0x8e, 0x0f, 0xff,
                0x99, 0x14,
            ]);
            header[0x10..0x14].copy_from_slice(&128u32.to_le_bytes());
            header[0x14..0x18].copy_from_slice(&5u32.to_le_bytes());
            let id = b"synthetic-song-id";
            header[0x44..0x48].copy_from_slice(&(id.len() as u32).to_le_bytes());
            header[0x48..0x48 + id.len()].copy_from_slice(id);
            header.extend(bytes);
            write(out, "version5.kgg", &header);
        }
    }
    let magic = [
        0x7c, 0xd5, 0x32, 0xeb, 0x86, 0x02, 0x7f, 0x4b, 0xa8, 0xaf, 0xa6, 0x8e, 0x0f, 0xff, 0x99,
        0x14,
    ];
    for vpr in [false, true] {
        let mut header = vec![0; 128];
        header[..16].copy_from_slice(if vpr {
            &[
                0x05, 0x28, 0xbc, 0x96, 0xe9, 0xe4, 0x5a, 0x43, 0x91, 0xaa, 0xbd, 0xd0, 0x7a, 0xf5,
                0x36, 0x31,
            ]
        } else {
            &magic
        });
        header[0x10..0x14].copy_from_slice(&128u32.to_le_bytes());
        header[0x14..0x18].copy_from_slice(&2u32.to_le_bytes());
        header[0x1c..0x2c].fill(7);
        let cipher = legacy_kgm::Cipher::new(&header, vpr).unwrap();
        let mut zeros = vec![0; plain.len()];
        cipher.decrypt_at(0, &mut zeros);
        // Invert the legacy affine nibble transform using its published implementation.
        let bytes = plain
            .iter()
            .zip(zeros)
            .map(|(b, c)| {
                let value = b ^ c;
                value ^ (value & 0x0f).wrapping_shl(4)
            })
            .collect::<Vec<_>>();
        header.extend(bytes);
        write(out, if vpr { "legacy.vpr" } else { "legacy.kgm" }, &header);
    }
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
    write(out, "version3.kgm", &header);
    let number = 123456789u64;
    let key = number.to_string();
    let pre = b"MoOtOiTvINGwd2E6n0E1i7L5t2IoOoNk";
    let mut header = vec![0; 0x400];
    header[..16].copy_from_slice(b"yeelion-kuwo-tme");
    header[0x18..0x20].copy_from_slice(&number.to_le_bytes());
    header.extend(
        plain
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ pre[i % 32] ^ key.as_bytes()[(i % 32) % key.len()]),
    );
    write(out, "local.kwm", &header);
    println!(
        "{{\"status\":\"GENERATED_OWN_AUDIO_WRAPPERS\",\"plaintext_bytes\":{}}}",
        plain.len()
    );
}
