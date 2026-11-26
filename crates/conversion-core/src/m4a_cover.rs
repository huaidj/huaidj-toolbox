//! Append an Apple artwork metadata box to a private FFmpeg mdta output.
//! Audio offsets stay unchanged: only a bounded final moov atom is enlarged.
use anyhow::{ensure, Context, Result};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};
fn atom(kind: &[u8; 4], bytes: &[u8]) -> Result<Vec<u8>> {
    let n = u32::try_from(bytes.len() + 8)?;
    let mut out = n.to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(bytes);
    Ok(out)
}
pub(crate) fn append(source: &Path, target: &Path, image: &[u8]) -> Result<()> {
    let mut input = File::open(source)?;
    let length = input.metadata()?.len();
    let mut position = 0;
    let mut moov = None;
    while position < length {
        crate::conversion_cancel::checkpoint()?;
        input.seek(SeekFrom::Start(position))?;
        let mut h = [0; 8];
        input.read_exact(&mut h)?;
        let n = u32::from_be_bytes(h[..4].try_into()?) as u64;
        ensure!(
            n >= 8 && position.checked_add(n).is_some_and(|end| end <= length),
            "unsupported_m4a_atom_size"
        );
        if &h[4..] == b"moov" {
            ensure!(
                moov.is_none() && position + n == length && n <= 32 * 1024 * 1024,
                "m4a_moov_must_be_bounded_final_atom"
            );
            moov = Some((position, n));
        }
        position += n;
    }
    let (start, size) = moov.context("m4a_moov_missing")?;
    input.seek(SeekFrom::Start(start + 8))?;
    let mut body = vec![0; size as usize - 8];
    input.read_exact(&mut body)?;
    let mut data = if crate::conversion_artwork::extension(image) == ".png" {
        13u32
    } else {
        14u32
    }
    .to_be_bytes()
    .to_vec();
    data.extend([0; 4]);
    data.extend(image);
    let covr = atom(b"covr", &atom(b"data", &data)?)?;
    let ilst = atom(b"ilst", &covr)?;
    let mut handler = vec![0; 8];
    handler.extend(b"mdir");
    handler.extend(b"appl");
    handler.extend([0; 9]);
    let mut meta = vec![0; 4];
    meta.extend(atom(b"hdlr", &handler)?);
    meta.extend(ilst);
    body.extend(atom(b"udta", &atom(b"meta", &meta)?)?);
    let enlarged = atom(b"moov", &body)?;
    input.seek(SeekFrom::Start(0))?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    let mut remaining = start;
    let mut buffer = [0; 65536];
    while remaining > 0 {
        crate::conversion_cancel::checkpoint()?;
        let n = input.read(&mut buffer[..remaining.min(65536) as usize])?;
        ensure!(n > 0, "m4a_copy_truncated");
        output.write_all(&buffer[..n])?;
        remaining -= n as u64;
    }
    output.write_all(&enlarged)?;
    output.sync_all()?;
    Ok(())
}
