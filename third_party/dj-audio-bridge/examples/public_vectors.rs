//! Public test data: a generated PCM tone and invented test-only keys.
//! The round trip does not replace the independent historical golden oracle.
#![allow(dead_code)]
#[path = "../vendor/qmc1.rs"]
mod qmc1;
#[path = "../vendor/qmc2.rs"]
mod qmc2;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

fn save(root: &Path, name: &str, data: &[u8], facts: &mut Vec<serde_json::Value>) {
    let path = root.join(name);
    assert!(!path.exists(), "preserve existing fixture: {name}");
    fs::write(&path, data).unwrap();
    facts.push(json!({"path":name,"bytes":data.len(),"sha256":format!("{:x}",Sha256::digest(data))}));
}
fn tone() -> Vec<u8> {
    let count = 44100_u32 * 3;
    let data_bytes = count * 2;
    let mut bytes = Vec::with_capacity(data_bytes as usize + 44);
    bytes.extend(b"RIFF"); bytes.extend((data_bytes + 36).to_le_bytes());
    bytes.extend(b"WAVEfmt "); bytes.extend(16_u32.to_le_bytes());
    bytes.extend(1_u16.to_le_bytes()); bytes.extend(1_u16.to_le_bytes());
    bytes.extend(44100_u32.to_le_bytes()); bytes.extend(88200_u32.to_le_bytes());
    bytes.extend(2_u16.to_le_bytes()); bytes.extend(16_u16.to_le_bytes());
    bytes.extend(b"data"); bytes.extend(data_bytes.to_le_bytes());
    // Integer triangle tone: deterministic on all platforms, no recordings.
    for i in 0..count {
        let phase = (i % 100) as i32;
        let sample = if phase < 50 { phase * 400 - 10000 } else { 30000 - phase * 400 };
        bytes.extend((sample as i16).to_le_bytes());
    }
    bytes
}
fn main() {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    assert_eq!(args.len(), 1, "public_vectors ABS_NEW_DIRECTORY");
    let root = Path::new(&args[0]);
    assert!(root.is_absolute() && !root.exists(), "use a new absolute data directory");
    fs::create_dir(root).unwrap();
    let plain = tone();
    let mut facts = Vec::new();
    let mut static_bytes = plain.clone(); qmc1::decrypt(&mut static_bytes);
    save(root, "qmc0_static_raw.bin", &static_bytes, &mut facts);
    save(root, "qmc0_static_suffix.bin", &[], &mut facts);
    save(root, "qmc0_static_target.bin", &plain, &mut facts);
    for (index, name) in ["mflac_map", "mgg_map", "mflac_rc4", "mflac0_rc4"].iter().enumerate() {
        // Length 515 makes TC-TEA decoding fail structurally, selecting its
        // existing raw test-key contract; 8-byte map keys have no TEA body.
        let length = if name.contains("rc4") { 515 } else { 8 };
        let raw_key = (0..length).map(|i| ((i * 31 + index * 17 + 23) % 251 + 1) as u8).collect::<Vec<_>>();
        let ekey = STANDARD.encode(&raw_key);
        let mut encrypted = plain.clone();
        qmc2::Qmc2Crypto::from_ekey(&ekey).unwrap().decrypt(0, &mut encrypted);
        let mut suffix = ekey.as_bytes().to_vec(); suffix.extend((ekey.len() as u32).to_le_bytes());
        for (kind, bytes) in [("raw", encrypted.as_slice()), ("suffix", suffix.as_slice()),
                             ("target", plain.as_slice()), ("key", raw_key.as_slice()), ("key_raw", ekey.as_bytes())] {
            save(root, &format!("{name}_{kind}.bin"), bytes, &mut facts);
        }
    }
    fs::write(root.join("PROVENANCE.json"), serde_json::to_vec_pretty(&json!({
        "schema":"mixtape.public-synthetic-qmc.v1","license":"GPL-3.0-or-later",
        "audio":"generated integer triangle PCM16 tone; 3 seconds, 44100 Hz, mono",
        "client_credentials":false,"recorded_music":false,"keys":"invented test-only byte sequences",
        "independent_historical_oracle":false,"artifacts":facts
    })).unwrap()).unwrap();
    println!("generated {} public synthetic files", facts.len());
}
