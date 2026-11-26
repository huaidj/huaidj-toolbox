// SPDX-License-Identifier: GPL-3.0-or-later
use std::io::{self, Read, Seek, SeekFrom};

pub const MAX_TAG: usize = 24 * 1024 * 1024;
const MAX_IMAGE: usize = 20 * 1024 * 1024;
const MAX_CHUNKS: usize = 4096;
const MAX_FRAMES: usize = 4096;
const MAX_TAGS: usize = 4;

#[derive(Debug)]
pub struct Artwork {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub front: bool,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn synchsafe(b: &[u8]) -> io::Result<usize> {
    if b.len() != 4 || b.iter().any(|v| v & 128 != 0) {
        return Err(invalid("invalid ID3 synchsafe size"));
    }
    Ok(b.iter().fold(0, |n, v| (n << 7) | *v as usize))
}
fn deunsync(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut at = 0;
    while at < b.len() {
        out.push(b[at]);
        at += 1;
        if out.last() == Some(&255) && b.get(at) == Some(&0) {
            at += 1;
        }
    }
    out
}
fn picture(b: &[u8], v22: bool) -> Option<Artwork> {
    let encoding = *b.first()?;
    if encoding > 3 { return None; }
    let (mime, role_at) = if v22 {
        let mime = match b.get(1..4)? { b"JPG" => "image/jpeg", b"PNG" => "image/png", _ => return None };
        (mime, 4)
    } else {
        let end = b.get(1..)?.iter().position(|v| *v == 0)? + 1;
        let mime = std::str::from_utf8(b.get(1..end)?).ok()?;
        if mime != "image/jpeg" && mime != "image/png" { return None; }
        (mime, end + 1)
    };
    let role = *b.get(role_at)?;
    // Covers only: do not use artist portraits, icons or arbitrary embedded art.
    if role != 0 && role != 3 { return None; }
    let description = role_at + 1;
    let image_at = if encoding == 1 || encoding == 2 {
        let tail = b.get(description..)?;
        let index = tail.chunks_exact(2).position(|pair| pair == [0, 0])?;
        description + index * 2 + 2
    } else {
        description + b.get(description..)?.iter().position(|v| *v == 0)? + 1
    };
    let bytes = b.get(image_at..)?;
    if bytes.len() > MAX_IMAGE { return None; }
    let (actual, width, height) = huaidj_identity_cover::inspect_image_header(bytes)?;
    if actual != mime { return None; }
    Some(Artwork { bytes: bytes.to_vec(), width, height, front: role == 3 })
}

fn read_tag(raw: &[u8]) -> io::Result<Option<Artwork>> {
    if raw.len() < 10 || &raw[..3] != b"ID3" || !matches!(raw[3], 2..=4) {
        return Err(invalid("unsupported ID3 header"));
    }
    let version = raw[3];
    let flags = raw[5];
    let supported_flags = match version { 2 => 0x80, 3 => 0xe0, _ => 0xf0 };
    if flags & !supported_flags != 0 { return Err(invalid("unknown ID3 flags")); }
    let size = synchsafe(&raw[6..10])?;
    if size > MAX_TAG || size + 10 > raw.len() { return Err(invalid("truncated or oversized ID3")); }
    let mut body = raw[10..10 + size].to_vec();
    if version != 4 && flags & 0x80 != 0 { body = deunsync(&body); }
    let mut at = 0;
    if version >= 3 && flags & 0x40 != 0 {
        let ext = body.get(..4).ok_or_else(|| invalid("truncated extended header"))?;
        at = if version == 3 { u32::from_be_bytes(ext.try_into().unwrap()) as usize + 4 } else { synchsafe(ext)? };
        if at < 6 || at > body.len() { return Err(invalid("invalid extended header")); }
    }
    let mut best = None;
    for _ in 0..MAX_FRAMES {
        if at == body.len() || body[at] == 0 { return Ok(best); }
        let header_size = if version == 2 { 6 } else { 10 };
        let head = body.get(at..at + header_size).ok_or_else(|| invalid("truncated frame header"))?;
        let id_size = if version == 2 { 3 } else { 4 };
        if !head[..id_size].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
            return Err(invalid("invalid frame ID"));
        }
        let n = if version == 2 { ((head[3] as usize) << 16) | ((head[4] as usize) << 8) | head[5] as usize }
            else if version == 3 { u32::from_be_bytes(head[4..8].try_into().unwrap()) as usize }
            else { synchsafe(&head[4..8])? };
        let start = at + header_size;
        let end = start.checked_add(n).ok_or_else(|| invalid("frame length overflow"))?;
        let mut data = body.get(start..end).ok_or_else(|| invalid("truncated frame"))?;
        at = end;
        let picture_id: &[u8] = if version == 2 { b"PIC" } else { b"APIC" };
        if &head[..id_size] != picture_id { continue; }
        let unsynced;
        if version == 3 && head[9] & 0xe0 != 0 { continue; }
        if version == 4 {
            if head[9] & 0x4c != 0 { continue; } // grouped/compressed/encrypted
            if head[9] & 0x01 != 0 {
                if data.len() < 4 { return Err(invalid("missing data length indicator")); }
                synchsafe(&data[..4])?;
                data = &data[4..];
            }
            if flags & 0x80 != 0 || head[9] & 0x02 != 0 { unsynced = deunsync(data); data = &unsynced; }
        }
        if let Some(candidate) = picture(data, version == 2) {
            if candidate.front { return Ok(Some(candidate)); }
            if best.is_none() { best = Some(candidate); }
        }
    }
    Err(invalid("too many ID3 frames"))
}

/// Seek across PCM without reading it. Retain at most one bounded embedded image.
pub fn read_wave_image<R: Read + Seek>(input: &mut R) -> io::Result<Option<Artwork>> {
    let length = input.seek(SeekFrom::End(0))?;
    input.seek(SeekFrom::Start(0))?;
    let mut header = [0; 12];
    input.read_exact(&mut header)?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" { return Err(invalid("requires RIFF WAVE")); }
    let end = u32::from_le_bytes(header[4..8].try_into().unwrap()) as u64 + 8;
    if end < 12 || end > length { return Err(invalid("truncated RIFF")); }
    let mut offset = 12u64;
    let (mut tags, mut fmt, mut pcm) = (0, false, false);
    let mut best = None;
    for _ in 0..MAX_CHUNKS {
        if offset == end {
            if !fmt || !pcm { return Err(invalid("missing fmt or data")); }
            return Ok(best);
        }
        if offset + 8 > end { return Err(invalid("truncated RIFF chunk")); }
        input.seek(SeekFrom::Start(offset))?;
        let mut chunk = [0; 8];
        input.read_exact(&mut chunk)?;
        let n = u32::from_le_bytes(chunk[4..].try_into().unwrap()) as u64;
        let body = offset + 8;
        offset = body.checked_add(n).and_then(|v| v.checked_add(n & 1)).ok_or_else(|| invalid("RIFF overflow"))?;
        if offset > end { return Err(invalid("chunk extends past RIFF")); }
        if &chunk[..4] == b"fmt " { fmt = n >= 16; }
        if &chunk[..4] == b"data" { pcm = true; }
        if chunk[..4].eq_ignore_ascii_case(b"id3 ") {
            tags += 1;
            if tags > MAX_TAGS || n > MAX_TAG as u64 { return Err(invalid("RIFF metadata limit")); }
            let mut tag = vec![0; n as usize];
            input.read_exact(&mut tag)?;
            if let Some(candidate) = read_tag(&tag)? {
                if best.as_ref().map_or(true, |b: &Artwork| !b.front && candidate.front) { best = Some(candidate); }
            }
        }
    }
    Err(invalid("too many RIFF chunks"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        b.extend(w.to_be_bytes()); b.extend(h.to_be_bytes()); b.extend([0; 9]); b
    }
    fn safe(n: usize) -> [u8; 4] { [((n>>21)&127) as u8,((n>>14)&127) as u8,((n>>7)&127) as u8,(n&127) as u8] }
    fn apic(role: u8, description: &[u8], encoding: u8) -> Vec<u8> {
        let mut p = vec![encoding]; p.extend(b"image/png\0"); p.push(role); p.extend(description); p.extend(png(10,5)); p
    }
    fn tag(version: u8, images: &[Vec<u8>]) -> Vec<u8> {
        let mut body=vec![];
        for image in images { body.extend(b"APIC"); body.extend(if version==3 {(image.len() as u32).to_be_bytes()}else{safe(image.len())}); body.extend([0,0]); body.extend(image); }
        let mut t=b"ID3".to_vec(); t.extend([version,0,0]); t.extend(safe(body.len())); t.extend(body); t
    }
    fn wave(chunks: &[(&[u8;4],Vec<u8>)]) -> Vec<u8> {
        let mut b=b"RIFF\0\0\0\0WAVE".to_vec();
        for (id,bytes) in chunks { b.extend(*id); b.extend((bytes.len() as u32).to_le_bytes()); b.extend(bytes); if bytes.len()%2!=0 {b.push(0);} }
        let n=(b.len()-8) as u32; b[4..8].copy_from_slice(&n.to_le_bytes()); b
    }
    #[test]
    fn versions_case_and_position() {
        for v in [3,4] { for id in [b"id3 ",b"ID3 "] { for before in [true,false] {
            let art=(id,tag(v,&[apic(3,b"\0",0)])); let mut c=vec![(b"fmt ",vec![0;16]),(b"data",vec![1;17])];
            if before {c.insert(1,art);}else{c.push(art);}
            let image=read_wave_image(&mut Cursor::new(wave(&c))).unwrap().unwrap();
            assert!(image.front); assert_eq!((image.width,image.height),(10,5));
        } } }
    }
    #[test]
    fn front_preferred_to_other_and_portraits_rejected() {
        let t=tag(4,&[apic(0,b"\0",0),apic(8,b"\0",0),apic(3,b"\0",0)]);
        assert!(read_tag(&t).unwrap().unwrap().front);
        assert!(read_tag(&tag(4,&[apic(8,b"\0",0)])).unwrap().is_none());
    }
    #[test]
    fn utf16_description_stays_aligned() {
        assert!(read_tag(&tag(3,&[apic(3,&[255,254,b'A',0,0,0],1)])).unwrap().is_some());
        assert!(read_tag(&tag(4,&[apic(3,&[0,65,0,0],2)])).unwrap().is_some());
    }
    #[test]
    fn external_picture_url_and_bomb_dimensions_rejected() {
        let mut url=b"\0-->\0\x03\0https://example.invalid/art.jpg".to_vec();
        assert!(picture(&url,false).is_none());
        url=apic(3,b"\0",0); let n=url.len(); url[n-17..n-13].copy_from_slice(&100_000u32.to_be_bytes());
        assert!(picture(&url,false).is_none());
    }
    #[test]
    fn malformed_sizes_do_not_return_a_thumbnail() {
        let valid=wave(&[(b"fmt ",vec![0;16]),(b"id3 ",tag(4,&[apic(3,b"\0",0)])),(b"data",vec![0;17])]);
        for n in 0..valid.len() { assert!(read_wave_image(&mut Cursor::new(&valid[..n])).is_err()); }
        let mut t=tag(4,&[apic(3,b"\0",0)]); t[14]=128;
        assert!(read_tag(&t).is_err());
    }
    #[test]
    fn missing_audio_structure_and_no_art_distinguished() {
        assert!(read_wave_image(&mut Cursor::new(wave(&[(b"id3 ",tag(4,&[apic(3,b"\0",0)]))]))).is_err());
        assert!(read_wave_image(&mut Cursor::new(wave(&[(b"fmt ",vec![0;16]),(b"data",vec![0;4])]))).unwrap().is_none());
    }
    #[test]
    fn metadata_read_does_not_read_audio_payload() {
        struct Guard { raw:Cursor<Vec<u8>>, data:std::ops::Range<u64>, total:usize }
        impl Read for Guard { fn read(&mut self,b:&mut [u8])->io::Result<usize>{let p=self.raw.position(); assert!(!self.data.contains(&p),"PCM read attempted"); let n=self.raw.read(b)?;self.total+=n;Ok(n)} }
        impl Seek for Guard { fn seek(&mut self,p:SeekFrom)->io::Result<u64>{self.raw.seek(p)} }
        let raw=wave(&[(b"fmt ",vec![0;16]),(b"data",vec![0;1_000_000]),(b"id3 ",tag(4,&[apic(3,b"\0",0)]))]);
        let mut guard=Guard{raw:Cursor::new(raw),data:44..1_000_044,total:0};
        assert!(read_wave_image(&mut guard).unwrap().is_some()); assert!(guard.total<200);
    }
}
