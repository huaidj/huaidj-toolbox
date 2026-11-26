use dj_audio_bridge::decrypt;

#[test]
fn malformed_full_headers_do_not_panic_or_produce_audio() {
    let magic = [
        0x7c, 0xd5, 0x32, 0xeb, 0x86, 0x02, 0x7f, 0x4b, 0xa8, 0xaf, 0xa6, 0x8e, 0x0f, 0xff, 0x99,
        0x14,
    ];
    for version in [0_u32, 2, 3, 5, 6, u32::MAX] {
        for offset in [0_u32, 27, 44, 59, 127, 128, u32::MAX] {
            for hash_len in [0_u32, 1, 255, 256, 257, u32::MAX] {
                let mut data = vec![0; 128];
                data[..16].copy_from_slice(&magic);
                data[16..20].copy_from_slice(&offset.to_le_bytes());
                data[20..24].copy_from_slice(&version.to_le_bytes());
                data[68..72].copy_from_slice(&hash_len.to_le_bytes());
                assert!(
                    decrypt(&data, "bad.kgg", None).is_err(),
                    "version {version} offset {offset} hash {hash_len}"
                );
            }
        }
    }
    for size in [0_u32, 1, 15, 16, 64, 128, u32::MAX] {
        let mut data = vec![0; 128];
        data[112..116].copy_from_slice(&size.to_le_bytes());
        data[116..120].copy_from_slice(&1u32.to_le_bytes());
        data[120..].copy_from_slice(b"musicex\0");
        assert!(decrypt(&data, "bad.mflac", Some("invalid")).is_err());
    }
}
