mod common;
use common::*;
use huaidj_identity_cover::*;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
struct Guard {
    c: Cursor<Vec<u8>>,
    end: u64,
    short: usize,
}
impl Read for Guard {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        assert!(
            self.c.position() + b.len().min(self.short) as u64 <= self.end,
            "read touched audio"
        );
        let n = b.len().min(self.short);
        self.c.read(&mut b[..n])
    }
}
impl Seek for Guard {
    fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
        let n = self.c.seek(p)?;
        assert!(n <= self.end, "seek touched audio");
        Ok(n)
    }
}
#[test]
fn picture_metadata_padding_short_reads_no_audio_key_or_payload() {
    let (b, end, _) = fixture(Some(metadata()), &png(), 173);
    let before = b.clone();
    for short in [1, 7, 65536] {
        let mut r = Guard {
            c: Cursor::new(b.clone()),
            end: end as u64,
            short,
        };
        let f = inspect_ncm(&mut r, b.len() as u64).unwrap();
        assert_eq!(f.audio_offset, end as u64);
        assert_eq!(f.cover_bytes, png());
        assert_eq!(f.metadata.music_id.as_deref(), Some("101"));
        assert_eq!(f.metadata.album_id.as_deref(), Some("10"));
        assert_eq!(f.metadata.artist_ids, vec!["7"]);
        assert_eq!(f.metadata.duration_ms, Some(180000));
        assert_eq!(r.c.into_inner(), before);
        let j = serde_json::to_string(&f).unwrap();
        assert!(!j.contains("SECRET"));
        assert!(!j.contains("DO_NOT_PERSIST"));
    }
}
#[test]
fn zero_metadata_zero_picture() {
    let (b, _, _) = fixture(None, &[], 0);
    let f = inspect_ncm(&mut Cursor::new(&b), b.len() as u64).unwrap();
    assert_eq!(f.status, "no_cover");
    assert_eq!(f.metadata.music_id, None);
}
#[test]
fn bad_metadata_keeps_valid_picture() {
    let (mut b, _, _) = fixture(Some(metadata()), &png(), 0);
    b[21] = 0;
    let f = inspect_ncm(&mut Cursor::new(&b), b.len() as u64).unwrap();
    assert_eq!(f.metadata_status, "corrupt");
    assert_eq!(f.cover_bytes, png());
    assert_eq!(f.status, "cover_found");
}
#[test]
fn rejects_magic_lengths_actual_reserved_truncation() {
    let (b, end, s) = fixture(Some(metadata()), &png(), 0);
    for (at, n) in [
        (10, 1024 * 1024 + 1),
        (17, 4 * 1024 * 1024 + 1),
        (s + 4, 20 * 1024 * 1024 + 1),
        (s, 0),
    ] {
        let mut x = b.clone();
        x[at..at + 4].copy_from_slice(&(n as u32).to_le_bytes());
        assert!(inspect_ncm(&mut Cursor::new(&x), x.len() as u64).is_err());
    }
    let mut x = b.clone();
    x[0] = 0;
    assert!(inspect_ncm(&mut Cursor::new(&x), x.len() as u64).is_err());
    for len in [0, 8, 14, 20, end - 1] {
        assert!(inspect_ncm(&mut Cursor::new(&b[..len]), len as u64).is_err());
    }
}
#[test]
fn invalid_picture_does_not_become_usable() {
    let (b, _, _) = fixture(None, b"not a picture", 0);
    let f = inspect_ncm(&mut Cursor::new(&b), b.len() as u64).unwrap();
    assert_eq!(f.status, "corrupt_cover");
    assert!(f.cover_bytes.is_empty());
}
#[test]
fn bounded_decoder_rejects_truncated_png_and_pixel_bomb() {
    let mut image = png();
    image.truncate(33);
    let (b, _, _) = fixture(None, &image, 0);
    let f = inspect_ncm(&mut Cursor::new(&b), b.len() as u64).unwrap();
    assert_eq!(f.status, "corrupt_cover");
    let mut image = png();
    image[16..20].copy_from_slice(&100_000u32.to_be_bytes());
    let (b, _, _) = fixture(None, &image, 0);
    let f = inspect_ncm(&mut Cursor::new(&b), b.len() as u64).unwrap();
    assert_eq!(f.status, "corrupt_cover");
}
#[test]
fn png_is_actually_decoded_before_becoming_candidate() {
    let (b, _, _) = fixture(None, &png(), 0);
    let f = inspect_ncm(&mut Cursor::new(&b), b.len() as u64).unwrap();
    assert_eq!(f.cover_validation, "decoded_bounded_windows_gdiplus");
    assert_eq!(f.cover_width, Some(1));
    assert_eq!(f.cover_height, Some(1));
}
#[test]
fn original_http_album_pic_remains_provenance_without_token() {
    let mut m = metadata();
    m["albumPic"] = serde_json::json!("http://p4.music.126.net/exact.jpg?token=DO_NOT_PERSIST");
    let (b, _, _) = fixture(Some(m), &[], 0);
    let f = inspect_ncm(&mut Cursor::new(&b), b.len() as u64).unwrap();
    assert_eq!(
        f.metadata.album_pic_url.as_deref(),
        Some("http://p4.music.126.net/exact.jpg")
    );
    assert_eq!(f.network, "not_run");
}
