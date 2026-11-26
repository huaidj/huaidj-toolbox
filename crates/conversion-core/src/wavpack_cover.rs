//! Add one bounded APEv2 front picture to a new FFmpeg WavPack output.
//! Existing audio and text-item bytes remain exact; originals are never edited.
use anyhow::{ensure, Context, Result};
use std::{fs::{File, OpenOptions}, io::{Read, Seek, SeekFrom, Write}, path::Path};
const MAX_TAG: usize = 32 * 1024 * 1024;
fn number(raw: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap())
}
fn enlarge(mut footer: [u8; 32], size: u32, count: u32) -> [u8; 32] {
    footer[12..16].copy_from_slice(&size.to_le_bytes());
    footer[16..20].copy_from_slice(&count.to_le_bytes());
    footer
}
fn validate_items(items: &[u8], count: u32) -> Result<()> {
    ensure!(count <= 4096, "ape_item_count_limit");
    let mut at = 0usize;
    for _ in 0..count {
        ensure!(items.len().saturating_sub(at) >= 8, "ape_item_header_truncated");
        let length = number(items, at) as usize;
        let flags = number(items, at + 4);
        ensure!(flags & !7 == 0 && flags & 6 != 6, "ape_item_flags_unsupported");
        at += 8;
        let end = items[at..].iter().position(|b| *b == 0).context("ape_key_unterminated")? + at;
        let key = &items[at..end];
        ensure!((2..=255).contains(&key.len()) && key.iter().all(|b| (32..=126).contains(b)), "ape_key_invalid");
        ensure!(!key.eq_ignore_ascii_case(b"Cover Art (Front)"), "ape_front_picture_already_present");
        at = end.checked_add(1).and_then(|n| n.checked_add(length)).context("ape_item_overflow")?;
        ensure!(at <= items.len(), "ape_item_value_truncated");
    }
    ensure!(at == items.len(), "ape_item_count_or_size_mismatch");
    Ok(())
}
pub(crate) fn append(source: &Path, target: &Path, image: &[u8]) -> Result<()> {
    ensure!(image.len() <= crate::conversion_artwork::MAX_IMAGE, "ape_image_limit");
    huaidj_identity_cover::validate_image(image).context("ape_picture_invalid")?;
    let mut input = File::open(source)?;
    let length = input.metadata()?.len();
    let mut magic = [0; 4]; input.read_exact(&mut magic)?;
    ensure!(&magic == b"wvpk" && length >= 36, "wavpack_generated_file_required");
    input.seek(SeekFrom::End(-32))?;
    let mut footer = [0; 32]; input.read_exact(&mut footer)?;
    ensure!(&footer[..8] == b"APETAGEX" && number(&footer, 8) == 2000, "ape_footer_v2_required");
    let size = number(&footer, 12) as usize;
    let count = number(&footer, 16);
    let flags = number(&footer, 20);
    ensure!(flags & 0x7fff_ffff == 0 && footer[24..] == [0; 8], "ape_footer_flags_unsupported");
    let has_header = flags & 0x8000_0000 != 0;
    ensure!((32..=MAX_TAG).contains(&size), "ape_tag_size_limit");
    let prefix = length.checked_sub(size as u64 + if has_header {32} else {0}).context("ape_tag_extent_invalid")?;
    ensure!(prefix >= 4, "ape_tag_overlaps_audio");
    input.seek(SeekFrom::Start(prefix))?;
    let header = if has_header {
        let mut h = [0; 32]; input.read_exact(&mut h)?;
        ensure!(&h[..20] == &footer[..20] && number(&h,20) == 0xa000_0000 && h[24..] == [0;8], "ape_header_footer_mismatch");
        Some(h)
    } else {None};
    let mut items = vec![0;size - 32]; input.read_exact(&mut items)?;
    validate_items(&items, count)?;
    let filename = format!("cover{}", crate::conversion_artwork::extension(image));
    let value_size = u32::try_from(filename.len() + 1 + image.len())?;
    items.extend(value_size.to_le_bytes()); items.extend(2u32.to_le_bytes());
    items.extend(b"Cover Art (Front)\0"); items.extend(filename.as_bytes()); items.push(0); items.extend(image);
    ensure!(items.len() + 32 <= MAX_TAG, "ape_enlarged_tag_limit");
    let new_size = (items.len() + 32) as u32;
    let new_count = count.checked_add(1).context("ape_count_overflow")?;
    input.seek(SeekFrom::Start(0))?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(target)?;
    let mut remaining = prefix; let mut buffer=[0;65536];
    while remaining > 0 {
        crate::conversion_cancel::checkpoint()?;
        let n=input.read(&mut buffer[..remaining.min(65536) as usize])?;
        ensure!(n > 0, "wavpack_audio_copy_truncated");
        output.write_all(&buffer[..n])?; remaining-=n as u64;
    }
    if let Some(h)=header { output.write_all(&enlarge(h,new_size,new_count))?; }
    output.write_all(&items)?; output.write_all(&enlarge(footer,new_size,new_count))?;
    output.sync_all()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_truncated_duplicate_and_count_mismatch_items() {
        assert!(validate_items(&[],1).is_err());
        assert!(validate_items(&[0;8],0).is_err());
        let mut item=0u32.to_le_bytes().to_vec(); item.extend(2u32.to_le_bytes()); item.extend(b"Cover Art (Front)\0");
        assert!(validate_items(&item,1).is_err());
        let mut item=3u32.to_le_bytes().to_vec(); item.extend(0u32.to_le_bytes()); item.extend(b"title\0abc");
        assert!(validate_items(&item,1).is_ok());
        item.pop(); assert!(validate_items(&item,1).is_err());
    }
}
