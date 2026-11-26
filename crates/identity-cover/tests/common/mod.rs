use aes::{
    cipher::{BlockEncrypt, KeyInit},
    Aes128,
};
use base64::{engine::general_purpose::STANDARD, Engine};
pub fn fixture(
    meta: Option<serde_json::Value>,
    cover: &[u8],
    padding: usize,
) -> (Vec<u8>, usize, usize) {
    let mut b = b"CTENFDAM\x01\x00".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(b"BAD"); // deliberately not a decryptable audio key
    let meta = meta
        .map(|v| {
            let mut p = b"music:".to_vec();
            p.extend(serde_json::to_vec(&v).unwrap());
            let pad = 16 - p.len() % 16;
            p.extend(vec![pad as u8; pad]);
            let c = Aes128::new_from_slice(b"#14ljk_!\\]&0U<'(").unwrap();
            for block in p.chunks_exact_mut(16) {
                c.encrypt_block(block.into());
            }
            let mut x = b"163 key(Don't modify):".to_vec();
            x.extend(STANDARD.encode(p).as_bytes());
            for a in &mut x {
                *a ^= 0x63;
            }
            x
        })
        .unwrap_or_default();
    b.extend((meta.len() as u32).to_le_bytes());
    b.extend(meta);
    b.extend([0; 5]);
    let sizes = b.len();
    b.extend(((cover.len() + padding) as u32).to_le_bytes());
    b.extend((cover.len() as u32).to_le_bytes());
    b.extend(cover);
    b.extend(vec![0; padding]);
    let offset = b.len();
    b.extend(b"AUDIO_MUST_NOT_BE_READ");
    (b, offset, sizes)
}
pub fn png() -> Vec<u8> {
    STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jc1sAAAAASUVORK5CYII=").unwrap()
}
pub fn metadata() -> serde_json::Value {
    serde_json::json!({"musicName":"A","artist":[["DJ",7]],"album":"Release","musicId":101,"albumId":10,"duration":180000,"albumPic":"https://p1.music.126.net/x.jpg?token=DO_NOT_PERSIST","key":"SECRET","cookie":"SECRET"})
}
