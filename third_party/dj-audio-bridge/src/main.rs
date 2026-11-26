use dj_audio_bridge::{decrypt_with_keys, load_kugou_keys};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::PathBuf,
};

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Receipt {
    schema: &'static str,
    input_path: String,
    input_sha256: String,
    audio_path: String,
    audio_sha256: String,
    audio_bytes: usize,
    format: String,
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn run() -> Result<Receipt, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("unpack") {
        return Err("Usage: dj-audio-bridge unpack --input FILE --out NEW_DIRECTORY [--key-file FILE] [--database FILE]".into());
    }
    let mut input = None;
    let mut output = None;
    let mut keyfile = None;
    let mut database = None;
    let mut iter = args[1..].iter();
    while let Some(arg) = iter.next() {
        let value = iter.next().ok_or("MISSING_ARGUMENT")?;
        let slot = match arg.as_str() {
            "--input" => &mut input,
            "--out" => &mut output,
            "--key-file" => &mut keyfile,
            "--database" => &mut database,
            _ => return Err("UNKNOWN_ARGUMENT".into()),
        };
        if slot.is_some() {
            return Err("DUPLICATE_ARGUMENT".into());
        }
        *slot = Some(PathBuf::from(value));
    }
    let input = input
        .ok_or("INPUT_REQUIRED")?
        .canonicalize()
        .map_err(|_| "INPUT_NOT_FOUND")?;
    let output = output.ok_or("OUTPUT_REQUIRED")?;
    if !output.is_absolute() || output.exists() {
        return Err("OUTPUT_MUST_BE_A_NEW_ABSOLUTE_DIRECTORY".into());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let mut source = options.open(&input).map_err(|_| "INPUT_UNREADABLE")?;
    let size = source.metadata().map_err(|_| "INPUT_UNREADABLE")?.len();
    if size > 512 * 1024 * 1024 {
        return Err("INPUT_TOO_LARGE".into());
    }
    let mut bytes = Vec::new();
    source
        .read_to_end(&mut bytes)
        .map_err(|_| "INPUT_READ_FAILED")?;
    if bytes.len() as u64 != size {
        return Err("SOURCE_CHANGED".into());
    }
    let key = keyfile
        .map(|p| {
            let size = fs::metadata(&p).map_err(|_| "KEY_FILE_UNREADABLE")?.len();
            if size > 32768 {
                return Err("KEY_FILE_TOO_LARGE");
            }
            fs::read_to_string(p).map_err(|_| "KEY_FILE_UNREADABLE")
        })
        .transpose()?;
    let keys = database
        .map(|p| load_kugou_keys(&p))
        .transpose()?
        .unwrap_or_else(HashMap::new);
    let name = input
        .file_name()
        .ok_or("INPUT_NAME_INVALID")?
        .to_string_lossy();
    let decoded = decrypt_with_keys(&bytes, &name, key.as_deref(), &keys)?;
    fs::create_dir(&output).map_err(|_| "OUTPUT_CREATE_FAILED")?;
    let audio_path = output.join(format!("audio.{}", decoded.extension));
    let mut temp = tempfile::NamedTempFile::new_in(&output).map_err(|_| "OUTPUT_CREATE_FAILED")?;
    temp.write_all(&decoded.bytes)
        .map_err(|_| "OUTPUT_WRITE_FAILED")?;
    temp.as_file()
        .sync_all()
        .map_err(|_| "OUTPUT_SYNC_FAILED")?;
    temp.persist_noclobber(&audio_path)
        .map_err(|_| "OUTPUT_COLLISION")?;
    Ok(Receipt {
        schema: "mixtape.dj-audio-unpack.v1",
        input_path: input.to_string_lossy().to_string(),
        input_sha256: hash(&bytes),
        audio_path: audio_path.to_string_lossy().to_string(),
        audio_sha256: hash(&decoded.bytes),
        audio_bytes: decoded.bytes.len(),
        format: decoded.extension,
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 7
        && args[0] == "quality"
        && args[1] == "--input"
        && args[3] == "--ffmpeg"
        && args[5] == "--ffprobe"
    {
        match dj_audio_bridge::quality::inspect(
            std::path::Path::new(&args[2]),
            std::path::Path::new(&args[4]),
            std::path::Path::new(&args[6]),
        ) {
            Ok(report) => println!("{}", serde_json::to_string(&report).unwrap()),
            Err(error) => {
                println!("{}", serde_json::json!({"Error":error.to_string()}));
                std::process::exit(1);
            }
        }
        return;
    }
    match run() {
        Ok(receipt) => println!("{}", serde_json::to_string(&receipt).unwrap()),
        Err(error) => {
            println!(
                "{}",
                serde_json::json!({"Error":error,"Schema":"mixtape.dj-audio-unpack.v1"})
            );
            std::process::exit(1);
        }
    }
}
