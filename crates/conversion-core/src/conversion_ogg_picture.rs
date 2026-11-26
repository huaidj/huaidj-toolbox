//! Standard VorbisComment picture payload; FFmpeg owns Ogg muxing/CRC.
//! https://wiki.xiph.org/VorbisComment#METADATA_BLOCK_PICTURE
use anyhow::{ensure, Context, Result};
use base64::Engine;

pub(crate) fn ffmetadata(image: &[u8]) -> Result<Vec<u8>> {
    ensure!(image.len() <= 16 * 1024 * 1024 - 128, "ogg_picture_limit");
    let (mime, _, _) = huaidj_identity_cover::validate_image(image).context("invalid_ogg_picture")?;
    let mut block = Vec::with_capacity(image.len() + 64);
    block.extend(3u32.to_be_bytes()); // Front cover, exact original payload.
    block.extend((mime.len() as u32).to_be_bytes());
    block.extend(mime.as_bytes());
    block.extend(0u32.to_be_bytes()); // Empty description.
    // Xiph permits all informational geometry fields to be zero. Decoding
    // and actual dimensions are independently checked from the image bytes.
    block.extend([0; 16]);
    block.extend((image.len() as u32).to_be_bytes());
    block.extend(image);
    let encoded = base64::engine::general_purpose::STANDARD.encode(block);
    Ok(format!(";FFMETADATA1\nMETADATA_BLOCK_PICTURE={encoded}\n").into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_or_oversized_picture_cannot_be_written_as_a_comment() {
        assert!(ffmetadata(b"not an image").is_err());
        assert!(ffmetadata(&vec![0; 16 * 1024 * 1024]).is_err());
    }
}
