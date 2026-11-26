//! One-off audit helper (not shipped): decode one encrypted sample and write
//! the audio next to it. Prints status facts only — never key material.
//!
//! Usage: sample_decode <input-file> <out-file> [--ekey-file f] [--keys-db f]
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    assert!(args.len() >= 2, "usage: sample_decode <input> <out> [--ekey-file f] [--keys-db f]");
    let input = &args[0];
    let out = PathBuf::from(&args[1]);
    let mut ekey: Option<String> = None;
    let mut db: Option<PathBuf> = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--ekey-file" => {
                ekey = Some(std::fs::read_to_string(&args[i + 1]).unwrap());
                i += 2;
            }
            "--keys-db" => {
                db = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            other => panic!("unknown argument {other}"),
        }
    }
    let bytes = std::fs::read(input).unwrap();
    let keys: HashMap<String, String> = match &db {
        Some(p) => dj_audio_bridge::load_kugou_keys(p).unwrap(),
        None => HashMap::new(),
    };
    let name = Path::new(input)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("sample.bin");
    match dj_audio_bridge::decrypt_with_keys(&bytes, name, ekey.as_deref(), &keys) {
        Ok(audio) => {
            std::fs::write(&out, &audio.bytes).unwrap();
            println!(
                "{{\"status\":\"ok\",\"extension\":\"{}\",\"bytes\":{}}}",
                audio.extension,
                audio.bytes.len()
            );
        }
        Err(e) => {
            let code = e.split(':').next().unwrap_or(&e).trim();
            println!("{{\"status\":\"error\",\"code\":\"{code}\"}}");
            std::process::exit(2);
        }
    }
}
