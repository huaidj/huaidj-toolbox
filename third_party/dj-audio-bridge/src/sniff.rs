//! Decrypted-audio sniffing shared by the container decoders.
//!
//! Magic bytes only: each decrypted payload must start with a recognizable
//! audio header, otherwise the decode is an error (a wrong key must never
//! silently produce a corrupt file).
pub(crate) fn sniff(data: &[u8]) -> Result<&'static str, String> {
    let ext = if data.starts_with(b"fLaC") { "flac" }
    else if data.starts_with(b"ID3") { "mp3" }
    else if data.starts_with(b"OggS") { "ogg" }
    else if data.starts_with(b"RIFF") && data.get(8..12)==Some(b"WAVE".as_slice()) { "wav" }
    else if data.starts_with(b"FORM") && matches!(data.get(8..12),Some(b"AIFF"|b"AIFC")) { "aif" }
    else if data.get(4..8)==Some(b"ftyp".as_slice()) { "m4a" }
    else if data.starts_with(b"MAC ") { "ape" }
    else if data.starts_with(b"wvpk") { "wv" }
    else if data.starts_with(&[0x30,0x26,0xb2,0x75]) { "wma" }
    else if data.starts_with(b"FRM8") { "dff" }
    else if data.len()>=2 && data[0]==0xff && data[1]&0xf6==0xf0 { "aac" }
    else if data.len()>=2 && data[0]==0xff && data[1]&0xe0==0xe0 { "mp3" }
    else { return Err("INVALID_AUDIO: decrypted header is not recognized（密钥不匹配或文件损坏，未写出任何音频）".into()); };
    Ok(ext)
}
