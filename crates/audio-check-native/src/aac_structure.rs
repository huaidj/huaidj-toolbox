//! Conservative structural checks; never substitutes for complete decoder/PCM checks.
use crate::error;
use huaidj_job_core::{ErrorCode, JobError};
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::time::Instant;
type Result<T> = std::result::Result<T, JobError>;
fn check(ok: bool, detail: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(error(ErrorCode::IntegrityFailure, detail))
    }
}
fn unsupported(detail: &str) -> JobError {
    error(ErrorCode::Unknown, detail)
}
fn checkpoint(deadline: Instant, cancel: &mut impl FnMut() -> bool) -> Result<()> {
    if cancel() {
        return Err(error(
            ErrorCode::Cancelled,
            "cancelled during AAC container structure",
        ));
    }
    if Instant::now() >= deadline {
        return Err(error(
            ErrorCode::Timeout,
            "AAC structure item deadline exhausted",
        ));
    }
    Ok(())
}
fn read<const N: usize>(f: &mut (impl Read + Seek), offset: u64) -> Result<[u8; N]> {
    f.seek(SeekFrom::Start(offset))
        .map_err(|_| error(ErrorCode::Io, "structure seek failed"))?;
    let mut b = [0; N];
    f.read_exact(&mut b)
        .map_err(|_| error(ErrorCode::IntegrityFailure, "container header truncated"))?;
    Ok(b)
}
fn adts(
    f: &mut (impl Read + Seek),
    length: u64,
    deadline: Instant,
    cancel: &mut impl FnMut() -> bool,
) -> Result<Value> {
    let mut offset = 0;
    let mut id3 = 0;
    let h = read::<10>(f, 0)?;
    if &h[..3] == b"ID3" {
        check(
            matches!(h[3], 3 | 4) && h[4] == 0 && h[6..10].iter().all(|b| b & 128 == 0),
            "invalid leading ADTS ID3 header",
        )?;
        let body = h[6..10].iter().fold(0u64, |n, b| (n << 7) | u64::from(*b));
        check(body <= 32 * 1024 * 1024, "ADTS ID3 metadata bound exceeded")?;
        offset = 10 + body;
        if h[3] == 4 && h[5] & 16 != 0 {
            let footer = read::<10>(f, offset)?;
            check(
                &footer[..3] == b"3DI" && footer[3..] == h[3..],
                "ADTS ID3 footer mismatch",
            )?;
            offset += 10;
        }
        check(offset < length, "ADTS ID3 exceeds file")?;
        id3 = offset;
    }
    let mut frames = 0;
    let mut config = None;
    while offset < length {
        checkpoint(deadline, cancel)?;
        if frames >= 2_000_000 {
            return Err(error(
                ErrorCode::LimitExceeded,
                "ADTS frame count bound exceeded",
            ));
        }
        check(length - offset >= 7, "ADTS trailing partial frame header")?;
        let h = read::<7>(f, offset)?;
        check(
            h[0] == 255 && h[1] & 0xf6 == 0xf0,
            "ADTS sync/layer invalid or unparsed tail",
        )?;
        if h[1] & 1 == 0 || h[6] & 3 != 0 {
            return Err(unsupported(
                "unsupported ADTS CRC-protected or multiple raw-data-block form",
            ));
        }
        let profile = h[2] >> 6;
        let rate = (h[2] >> 2) & 15;
        let channels = ((h[2] & 1) << 2) | (h[3] >> 6);
        if profile != 1 || !matches!(rate, 3 | 4) || !matches!(channels, 1 | 2) {
            return Err(unsupported(
                "unsupported ADTS profile/rate/channel configuration",
            ));
        }
        let current = (profile, rate, channels);
        check(
            config.is_none_or(|v| v == current),
            "ADTS stream configuration changes mid-file",
        )?;
        config = Some(current);
        let size = (u64::from(h[3] & 3) << 11) | (u64::from(h[4]) << 3) | u64::from(h[5] >> 5);
        check(
            size > 7 && size <= length - offset,
            "ADTS frame payload truncated or empty",
        )?;
        offset += size;
        frames += 1;
    }
    check(frames > 0, "ADTS contains no complete frames")?;
    let (_, rate, channels) = config.ok_or_else(|| unsupported("ADTS configuration missing"))?;
    let sample_rate_hz = if rate == 3 {48000} else {44100};
    Ok(
        json!({"kind":"adts","status":"passed","frames":frames,"samples_per_frame":1024,"sample_rate_hz":sample_rate_hz,"channels":channels,"audio_bytes":length-id3,"id3_bytes":id3,"profile":"LC","crc":"not_present","payload_integrity":"requires_full_strict_decode"}),
    )
}
#[derive(Clone, Copy)]
struct Atom<'a> {
    kind: [u8; 4],
    payload: &'a [u8],
}
fn atoms(mut bytes: &[u8]) -> Result<Vec<Atom<'_>>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        if out.len() >= 8192 {
            return Err(error(
                ErrorCode::LimitExceeded,
                "moov child atom count exceeded",
            ));
        }
        check(bytes.len() >= 8, "moov child header truncated")?;
        let short = u32::from_be_bytes(bytes[..4].try_into().unwrap());
        let (header, n) = if short == 1 {
            check(bytes.len() >= 16, "wide atom header truncated")?;
            (16, u64::from_be_bytes(bytes[8..16].try_into().unwrap()))
        } else {
            (8, u64::from(short))
        };
        check(
            n >= header as u64 && n <= bytes.len() as u64,
            "moov atom bounds invalid",
        )?;
        out.push(Atom {
            kind: bytes[4..8].try_into().unwrap(),
            payload: &bytes[header..n as usize],
        });
        bytes = &bytes[n as usize..];
    }
    Ok(out)
}
fn child<'a>(bytes: &'a [u8], kind: &[u8; 4]) -> Result<&'a [u8]> {
    let list = atoms(bytes)?;
    let mut matches = list.iter().filter(|a| &a.kind == kind);
    let first = matches.next().ok_or_else(|| {
        error(
            ErrorCode::IntegrityFailure,
            "required M4A sample atom missing",
        )
    })?;
    check(matches.next().is_none(), "duplicate M4A sample atom")?;
    Ok(first.payload)
}
fn word(bytes: &[u8], at: usize) -> Result<u32> {
    let b = bytes
        .get(at..at + 4)
        .ok_or_else(|| error(ErrorCode::IntegrityFailure, "M4A sample table truncated"))?;
    Ok(u32::from_be_bytes(b.try_into().unwrap()))
}
fn table(bytes: &[u8], stride: usize, max: usize) -> Result<(usize, &[u8])> {
    check(
        word(bytes, 0)? == 0,
        "unsupported M4A sample table version/flags",
    )?;
    let n = word(bytes, 4)? as usize;
    if n > max {
        return Err(error(
            ErrorCode::LimitExceeded,
            "M4A sample table count exceeded",
        ));
    }
    check(
        bytes.len() == 8 + n * stride,
        "M4A sample table size mismatch",
    )?;
    Ok((n, &bytes[8..]))
}
fn bmff(
    f: &mut (impl Read + Seek),
    length: u64,
    deadline: Instant,
    cancel: &mut impl FnMut() -> bool,
) -> Result<Value> {
    let mut position = 0;
    let mut count = 0;
    let mut moov = None;
    let mut mdat = Vec::new();
    let mut brand = None;
    while position < length {
        checkpoint(deadline, cancel)?;
        count += 1;
        if count > 8192 {
            return Err(error(
                ErrorCode::LimitExceeded,
                "top-level M4A atom bound exceeded",
            ));
        }
        check(length - position >= 8, "M4A top-level header truncated")?;
        let h = read::<8>(f, position)?;
        let short = u32::from_be_bytes(h[..4].try_into().unwrap());
        let (header, n) = if short == 1 {
            check(length - position >= 16, "M4A wide header truncated")?;
            (16, u64::from_be_bytes(read::<8>(f, position + 8)?))
        } else {
            (8, u64::from(short))
        };
        check(
            n >= header && n <= length - position,
            "M4A top-level atom exceeds file",
        )?;
        match &h[4..] {
            b"ftyp" => {
                check(brand.is_none() && n >= header + 8, "M4A ftyp invalid")?;
                let b = read::<4>(f, position + header)?;
                if !matches!(&b, b"M4A " | b"isom" | b"mp41" | b"mp42") {
                    return Err(unsupported("unsupported M4A major brand"));
                }
                brand = Some(b);
            }
            b"mdat" => mdat.push((position + header, position + n)),
            b"moof" => return Err(unsupported("fragmented M4A unsupported")),
            b"moov" => {
                check(moov.is_none(), "multiple M4A moov atoms")?;
                if n - header > 32 * 1024 * 1024 {
                    return Err(error(ErrorCode::LimitExceeded, "M4A moov exceeds 32MiB"));
                }
                f.seek(SeekFrom::Start(position + header))
                    .map_err(|_| error(ErrorCode::Io, "moov seek failed"))?;
                let mut b = vec![0; (n - header) as usize];
                f.read_exact(&mut b)
                    .map_err(|_| error(ErrorCode::IntegrityFailure, "moov truncated"))?;
                moov = Some(b);
            }
            _ => {}
        }
        position += n;
    }
    check(brand.is_some() && !mdat.is_empty(), "M4A ftyp/mdat missing")?;
    let moov = moov.ok_or_else(|| error(ErrorCode::IntegrityFailure, "M4A moov missing"))?;
    let roots = atoms(&moov)?;
    if roots.iter().any(|a| &a.kind == b"mvex") {
        return Err(unsupported("fragmented M4A movie extension unsupported"));
    }
    let mut audio = None;
    for track in roots.iter().filter(|a| &a.kind == b"trak") {
        let mdia = child(track.payload, b"mdia")?;
        let hdlr = child(mdia, b"hdlr")?;
        check(hdlr.len() >= 12, "M4A handler truncated")?;
        if &hdlr[8..12] == b"soun" {
            check(audio.is_none(), "multiple M4A audio tracks")?;
            audio = Some(child(child(mdia, b"minf")?, b"stbl")?);
        }
    }
    let stbl = audio.ok_or_else(|| {
        error(
            ErrorCode::IntegrityFailure,
            "M4A audio sample table missing",
        )
    })?;
    let sizes = child(stbl, b"stsz")?;
    check(word(sizes, 0)? == 0, "unsupported M4A sample-size version")?;
    let constant = word(sizes, 4)?;
    let total = word(sizes, 8)? as usize;
    if total > 2_000_000 {
        return Err(error(ErrorCode::LimitExceeded, "M4A sample count exceeded"));
    }
    check(
        total > 0 && sizes.len() == 12 + if constant == 0 { total * 4 } else { 0 },
        "M4A sample sizes invalid",
    )?;
    let sc = child(stbl, b"stsc")?;
    let (n_sc, sc) = table(sc, 12, 8192)?;
    check(
        n_sc > 0 && word(sc, 0)? == 1,
        "M4A chunk map must start at chunk 1",
    )?;
    let entries = atoms(stbl)?;
    let offsets: Vec<_> = entries
        .iter()
        .filter(|a| matches!(&a.kind, b"stco" | b"co64"))
        .collect();
    check(offsets.len() == 1, "M4A chunk offsets missing/ambiguous")?;
    let wide = &offsets[0].kind == b"co64";
    let stride = if wide { 8 } else { 4 };
    let (chunks, offsets) = table(offsets[0].payload, stride, 2_000_000)?;
    for i in 0..n_sc {
        let first = word(sc, i * 12)?;
        check(
            first > 0
                && first as usize <= chunks
                && word(sc, i * 12 + 4)? > 0
                && word(sc, i * 12 + 8)? == 1,
            "M4A chunk mapping invalid",
        )?;
        if i > 0 {
            check(
                first > word(sc, (i - 1) * 12)?,
                "M4A chunk mapping not ordered",
            )?;
        }
    }
    let mut index = 0;
    let mut row = 0;
    let mut audio_bytes = 0u64;
    for chunk in 0..chunks {
        checkpoint(deadline, cancel)?;
        while row + 1 < n_sc && word(sc, (row + 1) * 12)? as usize <= chunk + 1 {
            row += 1;
        }
        let samples = word(sc, row * 12 + 4)? as usize;
        check(
            samples <= total - index,
            "M4A chunk claims excessive samples",
        )?;
        let mut bytes = 0u64;
        for _ in 0..samples {
            let n = if constant == 0 {
                word(sizes, 12 + index * 4)?
            } else {
                constant
            };
            check(n > 0, "M4A empty audio sample")?;
            bytes = bytes
                .checked_add(u64::from(n))
                .ok_or_else(|| error(ErrorCode::IntegrityFailure, "sample length overflow"))?;
            index += 1;
        }
        let start = if wide {
            u64::from_be_bytes(offsets[chunk * 8..chunk * 8 + 8].try_into().unwrap())
        } else {
            u64::from(word(offsets, chunk * 4)?)
        };
        let end = start
            .checked_add(bytes)
            .ok_or_else(|| error(ErrorCode::IntegrityFailure, "chunk length overflow"))?;
        check(
            mdat.iter().any(|(a, b)| start >= *a && end <= *b),
            "M4A audio sample extent outside mdat",
        )?;
        audio_bytes += bytes;
    }
    check(index == total, "M4A sample table undercounts samples")?;
    let (times, time) = table(child(stbl, b"stts")?, 8, 2_000_000)?;
    let mut samples = 0u64;
    for i in 0..times {
        check(word(time, i * 8 + 4)? > 0, "M4A zero sample duration")?;
        samples += u64::from(word(time, i * 8)?);
    }
    check(
        samples == total as u64,
        "M4A timestamp/sample count mismatch",
    )?;
    Ok(
        json!({"kind":"m4a","status":"passed","samples":total,"chunks":chunks,"audio_bytes":audio_bytes,"mdat_ranges":mdat,"profile":"LC","sample_bounds":"inside_declared_mdat","payload_integrity":"requires_full_strict_decode"}),
    )
}
pub(crate) fn inspect(
    f: &mut (impl Read + Seek),
    length: u64,
    container: &str,
    deadline: Instant,
    cancel: &mut impl FnMut() -> bool,
) -> Result<Value> {
    checkpoint(deadline, cancel)?;
    if container == "aac" {
        adts(f, length, deadline, cancel)
    } else {
        bmff(f, length, deadline, cancel)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::time::Duration;
    #[test]
    fn adts_full_frame_and_truncated_tail() {
        let frame = [255, 241, 76, 64, 1, 31, 252, 0];
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut bytes = frame.repeat(2);
        assert_eq!(
            inspect(
                &mut Cursor::new(&bytes),
                bytes.len() as u64,
                "aac",
                deadline,
                &mut || false
            )
            .unwrap()["frames"],
            2
        );
        bytes.pop();
        assert!(
            inspect(
                &mut Cursor::new(&bytes),
                bytes.len() as u64,
                "aac",
                deadline,
                &mut || false
            )
            .is_err()
        );
    }
    #[test]
    fn adts_cancel_does_not_pass() {
        assert_eq!(
            inspect(
                &mut Cursor::new([0; 10]),
                10,
                "aac",
                Instant::now() + Duration::from_secs(1),
                &mut || true
            )
            .unwrap_err()
            .code,
            ErrorCode::Cancelled
        );
    }
    #[test]
    fn bmff_truncated_atom_rejected() {
        let mut b = 16u32.to_be_bytes().to_vec();
        b.extend(b"ftypM4A ");
        assert!(
            inspect(
                &mut Cursor::new(&b),
                b.len() as u64,
                "m4a",
                Instant::now() + Duration::from_secs(1),
                &mut || false
            )
            .is_err()
        );
    }
}
