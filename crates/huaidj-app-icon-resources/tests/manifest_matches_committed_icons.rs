// SPDX-License-Identifier: GPL-3.0-or-later
//! The committed app icons must match `assets/huaidj-app-icons-v1/manifest.json`
//! exactly: the manifest is what the per-crate `build.rs` files and the release
//! report cite as evidence, so a silent byte drift has to fail here.
//!
//! No Chromium needed: this verifies the committed ICO files (frame inventory,
//! PNG frames, hashes) and the delivered source bytes they were derived from.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256(path: &PathBuf) -> String {
    hex(&Sha256::digest(fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))))
}

/// [(size, raw frame bytes)] of an ICO container, PNG frames expected.
fn ico_frames(raw: &[u8]) -> Vec<(usize, Vec<u8>)> {
    assert_eq!(&raw[0..4], &[0, 0, 1, 0], "not an ICO container");
    let count = u16::from_le_bytes([raw[4], raw[5]]) as usize;
    let mut frames = Vec::new();
    for index in 0..count {
        let entry = 6 + index * 16;
        let width = raw[entry] as usize;
        let height = raw[entry + 1] as usize;
        let width = if width == 0 { 256 } else { width };
        assert_eq!(width, if height == 0 { 256 } else { height },
                   "frame {index} is not square");
        let size = width;
        let bytes = u32::from_le_bytes(raw[entry + 8..entry + 12].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(raw[entry + 12..entry + 16].try_into().unwrap()) as usize;
        frames.push((size, raw[offset..offset + bytes].to_vec()));
    }
    frames
}

const FRAMES: [usize; 8] = [16, 20, 24, 32, 48, 64, 128, 256];

#[test]
fn every_exe_has_the_delivered_frame_set_and_matches_the_manifest() {
    let root = repo_root();
    let manifest: Value = serde_json::from_str(
        &fs::read_to_string(root.join("assets/huaidj-app-icons-v1/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(manifest["frames"], serde_json::json!(FRAMES));
    let icons = manifest["icons"].as_array().expect("icons[]");
    assert_eq!(icons.len(), 19, "every product EXE carries an icon");
    let mut bins: Vec<&str> = Vec::new();
    for row in icons {
        let bin = row["bin"].as_str().unwrap();
        bins.push(bin);
        let ico = root.join(row["ico"].as_str().unwrap());
        assert_eq!(sha256(&ico), row["ico_sha256"].as_str().unwrap(), "{bin}: ico hash");
        let frames = ico_frames(&fs::read(&ico).unwrap());
        assert_eq!(
            frames.iter().map(|(size, _)| *size).collect::<Vec<_>>(),
            FRAMES.to_vec(),
            "{bin}: frame sizes"
        );
        for ((size, blob), recorded) in frames.iter().zip(row["frames"].as_array().unwrap()) {
            assert_eq!(*size, recorded["size"].as_u64().unwrap() as usize,
                       "{bin}: manifest frame order");
            assert_eq!(&blob[..8], b"\x89PNG\r\n\x1a\n", "{bin}: frame {size} is PNG");
            assert_eq!(hex(&Sha256::digest(blob)), recorded["sha256"].as_str().unwrap(),
                       "{bin}: frame {size} bytes");
        }
        let source = &row["source"];
        let delivered = root.join(source["file"].as_str().unwrap());
        assert_eq!(sha256(&delivered), source["sha256"].as_str().unwrap(),
                   "{bin}: delivered source bytes");
        if source["kind"] == "delivered_brand_icon" {
            assert_eq!(sha256(&ico), sha256(&delivered), "{bin}: brand icon is the delivered file");
        } else {
            assert_eq!(source["plate"], "#080A08");
            assert_eq!(source["glyph_color"], "#B6FF3B");
            assert_eq!(source["footprint"], 0.75);
        }
    }
    assert_eq!(bins.len(), bins.iter().collect::<std::collections::BTreeSet<_>>().len(),
               "one icon per EXE, no duplicates");
}
