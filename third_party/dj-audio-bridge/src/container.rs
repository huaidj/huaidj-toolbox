//! One protocol planner/cipher shared by slice and bounded streaming callers.
use crate::{qmc1, qmc2::Qmc2Crypto, DecodedAudio, DecodedStream};
use crate::sniff::sniff;
use md5::{Digest, Md5};
use std::{collections::HashMap, io::{Cursor, Read, Seek, SeekFrom, Write}};

const BLOCK: usize = 65536;
// Key upper bound preserves the former 512 MiB total-input boundary.
// Audio has no such limit; ordinary embedded keys are much smaller.
const KEY_LIMIT: usize = 512 * 1024 * 1024;
const KGM: &[u8; 16] = &[0x7c,0xd5,0x32,0xeb,0x86,0x02,0x7f,0x4b,0xa8,0xaf,0xa6,0x8e,0x0f,0xff,0x99,0x14];
const VPR: &[u8; 16] = &[0x05,0x28,0xbc,0x96,0xe9,0xe4,0x5a,0x43,0x91,0xaa,0xbd,0xd0,0x7a,0xf5,0x36,0x31];
fn check(cancelled: &mut impl FnMut() -> bool) -> Result<(), String> {
    if cancelled() { Err("CANCELLED".into()) } else { Ok(()) }
}
fn uint(data: &[u8], at: usize) -> Result<usize, String> {
    let end = at.checked_add(4).ok_or("INVALID_CONTAINER: offset overflow")?;
    Ok(u32::from_le_bytes(data.get(at..end).ok_or("INVALID_CONTAINER: truncated integer")?.try_into().unwrap()) as usize)
}
const QMC_TAIL_MARKERS: [&[u8]; 3] = [b"QTag", b"STag", b"musicex\0"];
enum Cipher {
    Static,
    Qmc(Qmc2Crypto),
    Legacy(crate::legacy_kgm::Cipher),
    Kgm3 { key: [u8;17], slot: [u8;16] },
    Kwm([u8;32]),
}
impl Cipher {
    fn apply(&self, offset: usize, bytes: &mut [u8]) {
        match self {
            Self::Static => qmc1::decrypt_at(offset, bytes),
            Self::Qmc(c) => c.decrypt(offset, bytes),
            Self::Legacy(c) => c.decrypt_at(offset, bytes),
            Self::Kgm3 { key, slot } => for (j,b) in bytes.iter_mut().enumerate() {
                let i=offset+j; *b^=key[i%17]; *b^=b.wrapping_shl(4); *b^=slot[i%16];
                let p=i as u32; *b^=p as u8 ^ (p>>8) as u8 ^ (p>>16) as u8 ^ (p>>24) as u8;
            },
            Self::Kwm(mask) => for (i,b) in bytes.iter_mut().enumerate() { *b^=mask[(offset+i)%32]; },
        }
    }
}
struct Plan { offset: u64, length: u64, cipher: Cipher }
fn read_at<R: Read+Seek>(source: &mut R, at: u64, size: usize, len: u64) -> Result<Vec<u8>, String> {
    if at.checked_add(size as u64).is_none_or(|end| end>len) { return Err("INVALID_CONTAINER: truncated header".into()); }
    source.seek(SeekFrom::Start(at)).map_err(|e| format!("INPUT_IO: {e}"))?;
    let mut bytes=vec![0;size];
    source.read_exact(&mut bytes).map_err(|e| format!("INPUT_IO: {e}"))?;
    Ok(bytes)
}
fn derive(key: &str, label: &str) -> Result<Cipher,String> {
    if key.len()>KEY_LIMIT { return Err("INVALID_KEY: 密钥内容过大，不是有效的密钥文件".into()); }
    Qmc2Crypto::from_ekey(key.trim()).map(Cipher::Qmc).map_err(|_|format!("INVALID_KEY: {label} 密钥无法用于本文件——{}",crate::messages::INVALID_KEY_FILE_ZH))
}
// Validate every UTF-8 field, including a multibyte character split across blocks.
// Only retain the first field; large QTag padding is never buffered wholesale.
fn qtag_key<R:Read+Seek>(source:&mut R, start:u64, size:usize, retain:bool, cancelled:&mut impl FnMut()->bool) -> Result<String,String> {
    source.seek(SeekFrom::Start(start)).map_err(|e|format!("INPUT_IO: {e}"))?;
    let mut remaining=size; let mut block=vec![0;BLOCK]; let mut carry=Vec::new();
    let mut key=Vec::new(); let mut found=false;
    while remaining>0 {
        check(cancelled)?;
        let n=remaining.min(BLOCK);
        source.read_exact(&mut block[..n]).map_err(|e|format!("INPUT_IO: {e}"))?;
        carry.extend_from_slice(&block[..n]);
        let valid=match std::str::from_utf8(&carry) {
            Ok(_)=>carry.len(),
            Err(e) if e.error_len().is_none()=>e.valid_up_to(),
            Err(_)=>return Err("INVALID_CONTAINER: QTag encoding".into()),
        };
        if !found {
            let end=carry[..valid].iter().position(|b|*b==b',');
            let count=end.unwrap_or(valid);
            if retain {
                if key.len().checked_add(count).is_none_or(|v|v>KEY_LIMIT) { return Err("INVALID_KEY: key too large".into()); }
                key.extend_from_slice(&carry[..count]);
            }
            found=end.is_some();
        }
        carry.drain(..valid); remaining-=n;
    }
    if !carry.is_empty() { return Err("INVALID_CONTAINER: QTag encoding".into()); }
    if !found { return Err("INVALID_CONTAINER: QTag fields".into()); }
    String::from_utf8(key).map_err(|_|"INVALID_CONTAINER: QTag encoding".into())
}
fn plan<R:Read+Seek>(source:&mut R, filename:&str, supplied:Option<&str>, keys:&HashMap<String,String>, cancelled:&mut impl FnMut()->bool) -> Result<Plan,String> {
    check(cancelled)?;
    let ext=filename.rsplit_once('.').map(|(_,e)|e.to_ascii_lowercase()).unwrap_or_default();
    let known=crate::is_encrypted_extension(&ext);
    let len=source.seek(SeekFrom::End(0)).map_err(|e|format!("INPUT_IO: {e}"))?;
    if len<4 { return Err("INVALID_CONTAINER: file too small".into()); }
    if len>usize::MAX as u64 { return Err("INVALID_CONTAINER: file exceeds platform offsets".into()); }
    let header=read_at(source,0,len.min(128) as usize,len)?;
    let tail=read_at(source,len-len.min(16),len.min(16) as usize,len)?;
    // The magic decides first (a renamed file must still decode: “不看扩展名看内容”);
    // the name is only a fallback for containers without a fixed marker.
    if matches!(ext.as_str(),"kgg"|"kgm"|"kgma"|"vpr")||header.starts_with(KGM)||header.starts_with(VPR) {
        if !(header.starts_with(KGM)||header.starts_with(VPR)) { return Err("INVALID_CONTAINER: KGM magic".into()); }
        let offset=uint(&header,0x10)? as u64; let version=uint(&header,0x14)?;
        if offset<0x2c||offset>=len { return Err("INVALID_CONTAINER: KGM audio offset".into()); }
        let cipher=match version {
            5=>{
                let hash_len=uint(&header,0x44)?;
                if hash_len==0||hash_len>256||0x48+hash_len as u64>offset { return Err("INVALID_CONTAINER: KGG hash length".into()); }
                let hash=read_at(source,0x48,hash_len,len)?;
                let hash=std::str::from_utf8(&hash).map_err(|_|"INVALID_CONTAINER: hash encoding")?.trim_end_matches('\0');
                let key=supplied.or_else(||keys.get(hash).map(String::as_str)).ok_or_else(||if keys.is_empty(){
                    format!("NEEDS_KUGOU_KEY: {}",crate::key_discovery::GUIDANCE_MISSING_ZH)
                }else{
                    format!("NEEDS_KUGOU_KEY: {}",crate::key_discovery::GUIDANCE_NOT_IN_DB_ZH)
                })?;
                derive(key,"Kugou")?
            },
            3=>{
                if uint(&header,0x18)?!=1 { return Err("UNSUPPORTED_KGM_SLOT".into()); }
                let file_key=header.get(0x2c..0x3c).ok_or("INVALID_CONTAINER: KGM key truncated")?;
                if offset<0x3c { return Err("INVALID_CONTAINER: KGM header overlaps key".into()); }
                let mut key=[0;17]; key[..16].copy_from_slice(&kugou_md5(file_key)); key[16]=0x6b;
                Cipher::Kgm3 { key,slot:kugou_md5(&[0x6c,0x2c,0x2f,0x27]) }
            },
            0|2=>Cipher::Legacy(crate::legacy_kgm::Cipher::new(&header,header.starts_with(VPR))?),
            _=>return Err("UNSUPPORTED_KGM_VERSION".into()),
        };
        return Ok(Plan {offset,length:len-offset,cipher});
    }
    if ext=="kwm"||header.starts_with(b"yeelion-kuwo-tme")||header.starts_with(b"yeelion-kuwo\0\0\0\0") {
        if len<=0x400||!(header.starts_with(b"yeelion-kuwo-tme")||header.starts_with(b"yeelion-kuwo\0\0\0\0")) { return Err("INVALID_CONTAINER: KWM header".into()); }
        let key=u64::from_le_bytes(header[0x18..0x20].try_into().unwrap()).to_string();
        let pre=b"MoOtOiTvINGwd2E6n0E1i7L5t2IoOoNk"; let mut mask=[0;32];
        for i in 0..32 { mask[i]=pre[i]^key.as_bytes()[i%key.len()]; }
        return Ok(Plan {offset:0x400,length:len-0x400,cipher:Cipher::Kwm(mask)});
    }
    // NCM never reaches the tail logic (dispatched before planning); a `.ncm`
    // name without the magic is a wrong or damaged file — unless its trailer is
    // one of the QMC markers, in which case the content wins again.
    let qmc_marker=QMC_TAIL_MARKERS.iter().any(|marker|tail.ends_with(marker));
    if !(known||qmc_marker) { return Err("UNSUPPORTED_FORMAT".into()); }
    if ext=="ncm"&&!qmc_marker { return Err("INVALID_CONTAINER: NCM magic（不是网易云加密文件，或文件已损坏）".into()); }
    let (length,embedded)=if tail.ends_with(b"musicex\0") {
        if len<16||uint(&tail,4)?!=1 { return Err("INVALID_CONTAINER: MusicEx version".into()); }
        let size=uint(&tail,0)? as u64;
        if size<16||size>=len { return Err("INVALID_CONTAINER: MusicEx length".into()); }
        if supplied.is_none() { return Err(format!("NEEDS_QQ_KEY: {}",crate::messages::QQ_MUSICEX_REDOWNLOAD_ZH)); }
        (len-size,None)
    } else if tail.ends_with(b"STag") { return Err(format!("NEEDS_QQ_KEY: {}",crate::messages::QQ_STAG_REDOWNLOAD_ZH)); }
    else if tail.ends_with(b"QTag") {
        if len<8 { return Err("INVALID_CONTAINER: QTag too short".into()); }
        let size=u32::from_be_bytes(tail[tail.len()-8..tail.len()-4].try_into().unwrap()) as usize;
        let start=len.checked_sub(size as u64).and_then(|v|v.checked_sub(8)).filter(|v|*v>0).ok_or("INVALID_CONTAINER: QTag size")?;
        (start,Some(qtag_key(source,start,size,supplied.is_none(),cancelled)?))
    } else {
        let size=uint(&tail,tail.len()-4)?;
        if size>0&&size<0x400 {
            let start=len.checked_sub(size as u64+4).filter(|v|*v>0).ok_or("INVALID_CONTAINER: ekey length")?;
            let text=read_at(source,start,size,len)?;
            let key=std::str::from_utf8(&text).map_err(|_|"INVALID_CONTAINER: ekey encoding")?.trim_end_matches('\0').to_string();
            (start,Some(key))
        } else if size==0 { (len-4,None) } else { (len,None) }
    };
    let cipher=if let Some(key)=supplied.or(embedded.as_deref()) {derive(key,"QMC")?}else{Cipher::Static};
    Ok(Plan {offset:0,length,cipher})
}
pub(crate) fn decrypt_stream<R:Read+Seek,W:Write>(source:&mut R, output:&mut W,filename:&str,ekey:Option<&str>,keys:&HashMap<String,String>,mut cancelled:impl FnMut()->bool) -> Result<DecodedStream,String> {
    // Bail before any read so a pre-cancelled job leaves the source untouched.
    if cancelled() {
        return Err("CANCELLED".into());
    }
    // `.ncm` carries its own keyed header, so it is dispatched by content before
    // the generic offset plan (the file name is never trusted over the magic).
    if crate::ncm::has_magic(source)? {
        let (extension,audio_bytes)=crate::ncm::decrypt_stream(source,output,&mut cancelled)?;
        return Ok(DecodedStream {extension,audio_bytes});
    }
    let plan=plan(source,filename,ekey,keys,&mut cancelled)?;
    source.seek(SeekFrom::Start(plan.offset)).map_err(|e|format!("INPUT_IO: {e}"))?;
    let mut block=vec![0;BLOCK]; let mut offset=0u64; let mut extension=None;
    while offset<plan.length {
        check(&mut cancelled)?;
        let n=(plan.length-offset).min(BLOCK as u64) as usize;
        source.read_exact(&mut block[..n]).map_err(|e|format!("INPUT_IO: {e}"))?;
        plan.cipher.apply(offset as usize,&mut block[..n]);
        if extension.is_none() {extension=Some(sniff(&block[..n])?.to_string());}
        check(&mut cancelled)?;
        output.write_all(&block[..n]).map_err(|e|format!("OUTPUT_IO: {e}"))?;
        offset+=n as u64;
    }
    check(&mut cancelled)?;
    Ok(DecodedStream {extension:extension.ok_or("INVALID_AUDIO: empty payload")?,audio_bytes:offset})
}
pub(crate) fn decrypt(data:&[u8],filename:&str,ekey:Option<&str>,keys:&HashMap<String,String>)->Result<DecodedAudio,String> {
    let mut bytes=Vec::new();
    let decoded=decrypt_stream(&mut Cursor::new(data),&mut bytes,filename,ekey,keys,||false)?;
    Ok(DecodedAudio {bytes,extension:decoded.extension})
}
fn kugou_md5(input:&[u8])->[u8;16] {
    let digest=Md5::digest(input); let mut out=[0;16];
    for i in (0..16).step_by(2) {out[i]=digest[14-i];out[i+1]=digest[15-i];}
    out
}
