// Derived from Aaron-gx/KGG-Decryptor, MIT, commit 051fe45f072f178a2c6355f32ae971219b93d1cd.
use aes::Aes128;
use cbc::Decryptor as CbcDec;
use cipher::{block_padding::NoPadding, BlockDecryptMut, KeyIvInit};
use md5::{Digest, Md5};
const PAGE_SIZE: usize = 0x400;
const SQLITE_HEADER: &[u8] = b"SQLite format 3\x00";
const DEFAULT_MASTER_KEY: [u8; 24] = [
    0x1D, 0x61, 0x31, 0x45, 0xB2, 0x47, 0xBF, 0x7F, 0x3D, 0x18, 0x96, 0x72, 0x14, 0x4F, 0xE4, 0xBF,
    0x00, 0x00, 0x00, 0x00, 0x73, 0x41, 0x6C, 0x54,
];

type Aes128CbcDec = CbcDec<Aes128>;

fn u32(v: u64) -> u32 {
    (v & 0xFFFFFFFF) as u32
}

fn aes_cbc_decrypt(data: &[u8], key: &[u8], iv: &[u8]) -> Vec<u8> {
    let cipher = Aes128CbcDec::new(key.into(), iv.into());
    let mut buf = data.to_vec();
    let len = cipher
        .decrypt_padded_mut::<NoPadding>(&mut buf)
        .unwrap_or(&[])
        .len();
    buf.truncate(len.max(data.len()));
    buf
}

fn md5(data: &[u8]) -> [u8; 16] {
    Md5::digest(data).into()
}

fn derive_iv_seed(seed: u32) -> u32 {
    let left = u32(seed as u64 * 0x9EF4);
    let right = u32((seed / 0xCE26) as u64 * 0x7FFFFF07);
    let value = left.wrapping_sub(right);
    if value & 0x80000000 == 0 {
        value
    } else {
        u32(value as u64 + 0x7FFFFF07)
    }
}

fn derive_page_iv(page: u32) -> [u8; 16] {
    let mut iv_buf = [0u8; 16];
    let mut p = page + 1;
    for i in (0..16).step_by(4) {
        p = derive_iv_seed(p);
        iv_buf[i..i + 4].copy_from_slice(&p.to_le_bytes());
    }
    md5(&iv_buf)
}

fn derive_page_key(page: u32) -> [u8; 16] {
    let mut mk = DEFAULT_MASTER_KEY.to_vec();
    mk[0x10..0x14].copy_from_slice(&page.to_le_bytes());
    md5(&mk)
}

pub fn decrypt_database(data: &[u8]) -> Vec<u8> {
    if data.starts_with(SQLITE_HEADER) {
        return data.to_vec();
    }
    if data.len() < PAGE_SIZE || data.len() % PAGE_SIZE != 0 {
        return data.to_vec();
    }
    let n_pages = data.len() / PAGE_SIZE;
    let mut buf = data.to_vec();
    decrypt_page1(&mut buf);
    for pg in 2..=n_pages as u32 {
        let off = ((pg - 1) as usize) * PAGE_SIZE;
        let key = derive_page_key(pg);
        let iv = derive_page_iv(pg);
        let chunk: &mut [u8] = &mut buf[off..off + PAGE_SIZE];
        let dec = aes_cbc_decrypt(chunk, &key, &iv);
        chunk.copy_from_slice(&dec);
    }
    buf
}

fn decrypt_page1(buf: &mut [u8]) {
    if buf.len() < PAGE_SIZE {
        return;
    }
    let o10 = u32::from_le_bytes(buf[0x10..0x14].try_into().unwrap());
    let o14 = u32::from_le_bytes(buf[0x14..0x18].try_into().unwrap());
    let v6 = (((o10 & 0xFF) << 8) | ((o10 & 0xFF00) << 16)) & 0xFFFFFFFF;
    let check1 = o14 == 0x20204000;
    let check2 = (v6.wrapping_sub(0x200)) <= 0xFE00;
    let check3 = (v6.wrapping_sub(1) & v6) == 0;
    if !(check1 && check2 && check3) {
        return;
    }
    let tmp = buf[0x08..0x10].to_vec();
    buf[0x10..0x18].copy_from_slice(&tmp);
    let key = derive_page_key(1);
    let iv = derive_page_iv(1);
    let dec = aes_cbc_decrypt(&buf[0x10..PAGE_SIZE], &key, &iv);
    buf[0x10..PAGE_SIZE].copy_from_slice(&dec);
    buf[..16].copy_from_slice(SQLITE_HEADER);
}

/// Test-only inverse of [`decrypt_database`]: encrypt a plaintext SQLite image the
/// same way the client database stores it, so discovery/fixture tests can build
/// synthetic `KGMusicV3.db` files without any real client installation.
#[cfg(test)]
pub(crate) fn encrypt_database(plain: &[u8]) -> Vec<u8> {
    assert!(plain.starts_with(SQLITE_HEADER), "plaintext must be SQLite");
    assert!(
        plain.len() >= PAGE_SIZE && plain.len() % PAGE_SIZE == 0,
        "plaintext must be page aligned"
    );
    let mut out = vec![0u8; plain.len()];
    let page1 = aes_cbc_encrypt(
        &plain[0x10..PAGE_SIZE],
        &derive_page_key(1),
        &derive_page_iv(1),
    );
    out[0x08..0x10].copy_from_slice(&page1[..8]);
    out[0x10..0x14].copy_from_slice(&4u32.to_le_bytes());
    out[0x14..0x18].copy_from_slice(&0x20204000u32.to_le_bytes());
    out[0x18..PAGE_SIZE].copy_from_slice(&page1[8..]);
    for pg in 2..=(plain.len() / PAGE_SIZE) as u32 {
        let off = ((pg - 1) as usize) * PAGE_SIZE;
        let enc = aes_cbc_encrypt(
            &plain[off..off + PAGE_SIZE],
            &derive_page_key(pg),
            &derive_page_iv(pg),
        );
        out[off..off + PAGE_SIZE].copy_from_slice(&enc);
    }
    out
}

#[cfg(test)]
fn aes_cbc_encrypt(data: &[u8], key: &[u8], iv: &[u8]) -> Vec<u8> {
    use cbc::Encryptor as CbcEnc;
    use cipher::BlockEncryptMut;
    type Aes128CbcEnc = CbcEnc<Aes128>;
    let cipher = Aes128CbcEnc::new(key.into(), iv.into());
    let mut buf = data.to_vec();
    cipher
        .encrypt_padded_mut::<NoPadding>(&mut buf, data.len())
        .unwrap();
    buf
}
