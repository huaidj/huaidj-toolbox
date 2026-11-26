//! Bounded WM/Picture metadata on a new FFmpeg ASF output, not a video track.
//! Microsoft ASF header objects and flat-picture layout; audio packets stay exact.
use anyhow::{ensure, Context, Result};
use std::{fs::{File, OpenOptions}, io::{Read, Seek, SeekFrom, Write}, path::Path};
const HEADER: [u8;16]=[0x30,0x26,0xb2,0x75,0x8e,0x66,0xcf,0x11,0xa6,0xd9,0,0xaa,0,0x62,0xce,0x6c];
const PROPERTIES: [u8;16]=[0xa1,0xdc,0xab,0x8c,0x47,0xa9,0xcf,0x11,0x8e,0xe4,0,0xc0,0x0c,0x20,0x53,0x65];
const EXTENSION: [u8;16]=[0xb5,0x03,0xbf,0x5f,0x2e,0xa9,0xcf,0x11,0x8e,0xe3,0,0xc0,0x0c,0x20,0x53,0x65];
const LIBRARY: [u8;16]=[0x94,0x1c,0x23,0x44,0x98,0x94,0xd1,0x49,0xa1,0x41,0x1d,0x13,0x4e,0x45,0x70,0x54];
const MAX_HEADER: usize=32*1024*1024;
fn wide(s:&str)->Vec<u8>{s.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect()}
fn object(guid:&[u8;16],data:&[u8])->Result<Vec<u8>>{
    ensure!(data.len()+24<=MAX_HEADER,"asf_object_limit");
    let mut out=guid.to_vec();out.extend(((data.len()+24) as u64).to_le_bytes());out.extend(data);Ok(out)
}
fn picture(image:&[u8])->Result<Vec<u8>>{
    ensure!(image.len()<=crate::conversion_artwork::MAX_IMAGE,"asf_image_limit");
    let (mime,_,_)=huaidj_identity_cover::validate_image(image).context("asf_invalid_picture")?;
    let mut flat=vec![3];flat.extend(u32::try_from(image.len())?.to_le_bytes());
    flat.extend(wide(&mime));flat.extend(wide(""));flat.extend(image);
    let name=wide("WM/Picture");
    let mut data=1u16.to_le_bytes().to_vec(); // one global binary attribute
    data.extend(0u16.to_le_bytes());data.extend(0u16.to_le_bytes());
    data.extend(u16::try_from(name.len())?.to_le_bytes());data.extend(1u16.to_le_bytes());
    data.extend(u32::try_from(flat.len())?.to_le_bytes());data.extend(name);data.extend(flat);
    object(&LIBRARY,&data)
}
fn objects(body:&[u8],count:u32)->Result<Vec<&[u8]>>{
    ensure!(count<=128,"asf_header_count_limit");let mut at=0;let mut result=vec![];
    for _ in 0..count {
        ensure!(body.len().saturating_sub(at)>=24,"asf_object_truncated");
        let size=u64::from_le_bytes(body[at+16..at+24].try_into()?);
        let end=at.checked_add(usize::try_from(size)?).context("asf_object_overflow")?;
        ensure!(size>=24 && end<=body.len(),"asf_object_extent_invalid");
        result.push(&body[at..end]);at=end;
    }
    ensure!(at==body.len(),"asf_header_count_or_size_mismatch");Ok(result)
}
pub(crate) fn append(source:&Path,target:&Path,image:&[u8])->Result<()> {
    let library=picture(image)?;let mut input=File::open(source)?;let length=input.metadata()?.len();
    let mut h=[0;30];input.read_exact(&mut h)?;
    ensure!(h[..16]==HEADER && h[28..]==[1,2],"asf_generated_header_required");
    let size=u64::from_le_bytes(h[16..24].try_into()?);
    ensure!((30..=MAX_HEADER as u64).contains(&size)&&size<length,"asf_header_extent_limit");
    let mut body=vec![0;size as usize-30];input.read_exact(&mut body)?;
    let parts=objects(&body,u32::from_le_bytes(h[24..28].try_into()?))?;
    let new_length=length.checked_add(library.len() as u64).context("asf_size_overflow")?;
    let mut rewritten=vec![];let(mut properties,mut extension)=(0,0);
    for p in parts {
        if p[..16]==PROPERTIES {
            properties+=1;ensure!(p.len()>=104,"asf_file_properties_truncated");
            ensure!(u64::from_le_bytes(p[40..48].try_into()?)==length,"asf_file_size_mismatch");
            let mut v=p.to_vec();v[40..48].copy_from_slice(&new_length.to_le_bytes());rewritten.extend(v);
        } else if p[..16]==EXTENSION {
            extension+=1;
            // Pinned FFmpeg emits an empty extension on this new audio-only output.
            // Refuse a changed layout rather than duplicate a metadata library.
            ensure!(p.len()==46 && p[40..42]==[6,0] && p[42..]==[0;4],"asf_generated_empty_extension_required");
            let mut v=p[..42].to_vec();v[16..24].copy_from_slice(&((p.len()+library.len()) as u64).to_le_bytes());
            v.extend(u32::try_from(library.len())?.to_le_bytes());v.extend(&library);rewritten.extend(v);
        } else {rewritten.extend(p);}
    }
    ensure!(properties==1&&extension==1,"asf_unique_properties_extension_required");
    ensure!(rewritten.len()+30<=MAX_HEADER,"asf_enlarged_header_limit");
    h[16..24].copy_from_slice(&((rewritten.len()+30) as u64).to_le_bytes());
    let mut output=OpenOptions::new().write(true).create_new(true).open(target)?;
    output.write_all(&h)?;output.write_all(&rewritten)?;
    input.seek(SeekFrom::Start(size))?;let mut remaining=length-size;let mut buffer=[0;65536];
    while remaining>0 {
        crate::conversion_cancel::checkpoint()?;
        let n=input.read(&mut buffer[..remaining.min(65536) as usize])?;
        ensure!(n>0,"asf_packet_copy_truncated");output.write_all(&buffer[..n])?;remaining-=n as u64;
    }
    output.sync_all()?;Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unsafe_object_extent_and_count_refuse_before_copy() {
        assert!(objects(&[],1).is_err());
        let good=object(&LIBRARY,b"data").unwrap();assert_eq!(objects(&good,1).unwrap()[0],good);
        assert!(objects(&good,0).is_err());let mut bad=good.clone();bad[16..24].copy_from_slice(&u64::MAX.to_le_bytes());assert!(objects(&bad,1).is_err());
        assert!(picture(b"not an image").is_err());
    }
}
