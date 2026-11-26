// SPDX-License-Identifier: GPL-3.0-or-later
//! rekordbox 6 / 7 双版本行为（**合成** SQLCipher 夹具，只写进程 TEMP）：
//!
//! * `6` 形（DBVersion `"6000"`，与真机 6.6.1 曲库同值）= 已验证家族，读写都开；
//! * `7` 形（DBVersion `"7000"`，**该值本身未经真机核实**，见
//!   `findings/Q33-rekordbox6-and-7.md` 的“还缺什么”）= 读取按同一格式适配并明确
//!   标注未验证；**所有写入路径明确拒绝**（人话原因，且拒绝发生在任何克隆/输出/
//!   事务之前）；
//! * 其它已声明的版本（`"9000"`）与空版本标记 = **明确报“暂不支持/未标记”**，
//!   绝不报成“损坏”。
//!
//! 夹具构建、DDL 与辅助函数从 `tests/import_library.rs` 原样复制（同一套已验证
//! 的 78 列 `djmdContent` DDL），只把 `djmdProperty.DBVersion` 换成被测值。

use huaidj_rekordbox_scope::{cli, import::build_owned_encrypted_fixture};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

const FIXTURE_DDL: &str = r#"CREATE TABLE `djmdContent` (`ID` VARCHAR(255) PRIMARY KEY, `FolderPath` VARCHAR(255) DEFAULT NULL, `FileNameL` VARCHAR(255) DEFAULT NULL, `FileNameS` VARCHAR(255) DEFAULT NULL, `Title` VARCHAR(255) DEFAULT NULL, `ArtistID` VARCHAR(255) DEFAULT NULL, `AlbumID` VARCHAR(255) DEFAULT NULL, `GenreID` VARCHAR(255) DEFAULT NULL, `BPM` INTEGER DEFAULT NULL, `Length` INTEGER DEFAULT NULL, `TrackNo` INTEGER DEFAULT NULL, `BitRate` INTEGER DEFAULT NULL, `BitDepth` INTEGER DEFAULT NULL, `Commnt` TEXT DEFAULT NULL, `FileType` INTEGER DEFAULT NULL, `Rating` INTEGER DEFAULT NULL, `ReleaseYear` INTEGER DEFAULT NULL, `RemixerID` VARCHAR(255) DEFAULT NULL, `LabelID` VARCHAR(255) DEFAULT NULL, `OrgArtistID` VARCHAR(255) DEFAULT NULL, `KeyID` VARCHAR(255) DEFAULT NULL, `StockDate` VARCHAR(255) DEFAULT NULL, `ColorID` VARCHAR(255) DEFAULT NULL, `DJPlayCount` INTEGER DEFAULT NULL, `ImagePath` VARCHAR(255) DEFAULT NULL, `MasterDBID` VARCHAR(255) DEFAULT NULL, `MasterSongID` VARCHAR(255) DEFAULT NULL, `AnalysisDataPath` VARCHAR(255) DEFAULT NULL, `SearchStr` VARCHAR(255) DEFAULT NULL, `FileSize` INTEGER DEFAULT NULL, `DiscNo` INTEGER DEFAULT NULL, `ComposerID` VARCHAR(255) DEFAULT NULL, `Subtitle` VARCHAR(255) DEFAULT NULL, `SampleRate` INTEGER DEFAULT NULL, `DisableQuantize` INTEGER DEFAULT NULL, `Analysed` INTEGER DEFAULT NULL, `ReleaseDate` VARCHAR(255) DEFAULT NULL, `DateCreated` VARCHAR(255) DEFAULT NULL, `ContentLink` INTEGER DEFAULT NULL, `Tag` VARCHAR(255) DEFAULT NULL, `ModifiedByRBM` VARCHAR(255) DEFAULT NULL, `HotCueAutoLoad` VARCHAR(255) DEFAULT NULL, `DeliveryControl` VARCHAR(255) DEFAULT NULL, `DeliveryComment` VARCHAR(255) DEFAULT NULL, `CueUpdated` VARCHAR(255) DEFAULT NULL, `AnalysisUpdated` VARCHAR(255) DEFAULT NULL, `TrackInfoUpdated` VARCHAR(255) DEFAULT NULL, `Lyricist` VARCHAR(255) DEFAULT NULL, `ISRC` VARCHAR(255) DEFAULT NULL, `SamplerTrackInfo` INTEGER DEFAULT NULL, `SamplerPlayOffset` INTEGER DEFAULT NULL, `SamplerGain` FLOAT DEFAULT NULL, `VideoAssociate` VARCHAR(255) DEFAULT NULL, `LyricStatus` INTEGER DEFAULT NULL, `ServiceID` INTEGER DEFAULT NULL, `OrgFolderPath` VARCHAR(255) DEFAULT NULL, `Reserved1` TEXT DEFAULT NULL, `Reserved2` TEXT DEFAULT NULL, `Reserved3` TEXT DEFAULT NULL, `Reserved4` TEXT DEFAULT NULL, `ExtInfo` TEXT DEFAULT NULL, `rb_file_id` VARCHAR(255) DEFAULT NULL, `DeviceID` VARCHAR(255) DEFAULT NULL, `rb_LocalFolderPath` VARCHAR(255) DEFAULT NULL, `SrcID` VARCHAR(255) DEFAULT NULL, `SrcTitle` VARCHAR(255) DEFAULT NULL, `SrcArtistName` VARCHAR(255) DEFAULT NULL, `SrcAlbumName` VARCHAR(255) DEFAULT NULL, `SrcLength` INTEGER DEFAULT NULL, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `djmdPlaylist` (`ID` VARCHAR(255) PRIMARY KEY, `Seq` INTEGER DEFAULT NULL, `Name` VARCHAR(255) DEFAULT NULL, `ImagePath` VARCHAR(255) DEFAULT NULL, `Attribute` INTEGER DEFAULT NULL, `ParentID` VARCHAR(255) DEFAULT NULL, `SmartList` TEXT DEFAULT NULL, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `djmdSongPlaylist` (`ID` VARCHAR(255) PRIMARY KEY, `PlaylistID` VARCHAR(255) DEFAULT NULL, `ContentID` VARCHAR(255) DEFAULT NULL, `TrackNo` INTEGER DEFAULT NULL, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `djmdArtist` (`ID` VARCHAR(255) PRIMARY KEY, `Name` VARCHAR(255) DEFAULT NULL, `SearchStr` VARCHAR(255) DEFAULT NULL, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `djmdAlbum` (`ID` VARCHAR(255) PRIMARY KEY, `Name` VARCHAR(255) DEFAULT NULL, `AlbumArtistID` VARCHAR(255) DEFAULT NULL, `ImagePath` VARCHAR(255) DEFAULT NULL, `Compilation` INTEGER DEFAULT NULL, `SearchStr` VARCHAR(255) DEFAULT NULL, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `djmdGenre` (`ID` VARCHAR(255) PRIMARY KEY, `Name` VARCHAR(255) DEFAULT NULL, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `djmdKey` (`ID` VARCHAR(255) PRIMARY KEY, `ScaleName` VARCHAR(255) DEFAULT NULL, `Seq` INTEGER DEFAULT NULL, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `djmdMixerParam` (`ID` VARCHAR(255) PRIMARY KEY, `ContentID` VARCHAR(255) DEFAULT NULL, `GainHigh` INTEGER DEFAULT NULL, `GainLow` INTEGER DEFAULT NULL, `PeakHigh` INTEGER DEFAULT NULL, `PeakLow` INTEGER DEFAULT NULL, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `contentFile` (`ID` VARCHAR(255) PRIMARY KEY, `ContentID` VARCHAR(255) DEFAULT NULL, `Path` VARCHAR(255) DEFAULT NULL, `Hash` VARCHAR(255) DEFAULT NULL, `Size` INTEGER DEFAULT NULL, `rb_local_path` VARCHAR(255) DEFAULT NULL, `rb_insync_hash` VARCHAR(255) DEFAULT NULL, `rb_insync_local_usn` BIGINT DEFAULT NULL, `rb_file_hash_dirty` INTEGER DEFAULT 0, `rb_local_file_status` INTEGER DEFAULT 0, `rb_in_progress` TINYINT(1) DEFAULT 0, `rb_process_type` INTEGER DEFAULT 0, `rb_temp_path` VARCHAR(255) DEFAULT NULL, `rb_priority` INTEGER DEFAULT 50, `rb_file_size_dirty` INTEGER DEFAULT 0, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `djmdProperty` (`DBID` VARCHAR(255) PRIMARY KEY, `DBVersion` VARCHAR(255) DEFAULT NULL, `BaseDBDrive` VARCHAR(255) DEFAULT NULL, `CurrentDBDrive` VARCHAR(255) DEFAULT NULL, `DeviceID` VARCHAR(255) DEFAULT NULL, `Reserved1` TEXT DEFAULT NULL, `Reserved2` TEXT DEFAULT NULL, `Reserved3` TEXT DEFAULT NULL, `Reserved4` TEXT DEFAULT NULL, `Reserved5` TEXT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `djmdDevice` (`ID` VARCHAR(255) PRIMARY KEY, `MasterDBID` VARCHAR(255) DEFAULT NULL, `Name` VARCHAR(255) DEFAULT NULL, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `djmdCue` (`ID` VARCHAR(255) PRIMARY KEY, `ContentID` VARCHAR(255) DEFAULT NULL, `InMsec` INTEGER DEFAULT NULL, `InFrame` INTEGER DEFAULT NULL, `InMpegFrame` INTEGER DEFAULT NULL, `InMpegAbs` INTEGER DEFAULT NULL, `OutMsec` INTEGER DEFAULT NULL, `OutFrame` INTEGER DEFAULT NULL, `OutMpegFrame` INTEGER DEFAULT NULL, `OutMpegAbs` INTEGER DEFAULT NULL, `Kind` INTEGER DEFAULT NULL, `Color` INTEGER DEFAULT NULL, `ColorTableIndex` INTEGER DEFAULT NULL, `ActiveLoop` INTEGER DEFAULT NULL, `Comment` VARCHAR(255) DEFAULT NULL, `BeatLoopSize` INTEGER DEFAULT NULL, `CueMicrosec` INTEGER DEFAULT NULL, `InPointSeekInfo` VARCHAR(255) DEFAULT NULL, `OutPointSeekInfo` VARCHAR(255) DEFAULT NULL, `ContentUUID` VARCHAR(255) DEFAULT NULL, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);
CREATE TABLE `djmdSort` (`ID` VARCHAR(255) PRIMARY KEY, `MenuItemID` VARCHAR(255) DEFAULT NULL, `Seq` INTEGER DEFAULT NULL, `Disable` INTEGER DEFAULT NULL, `UUID` VARCHAR(255) DEFAULT NULL, `rb_data_status` INTEGER DEFAULT 0, `rb_local_data_status` INTEGER DEFAULT 0, `rb_local_deleted` TINYINT(1) DEFAULT 0, `rb_local_synced` TINYINT(1) DEFAULT 0, `usn` BIGINT DEFAULT NULL, `rb_local_usn` BIGINT DEFAULT NULL, `created_at` DATETIME NOT NULL, `updated_at` DATETIME NOT NULL);"#;

const HOST_DEVICE_ID: &str = "d0aa4039-e0ae-4299-92f1-0b2fb796cebb";
const HOST_DB_ID: &str = "2053781352";
/// Highest `rb_local_usn` in the fixture, so the plan must continue at +1.
const FIXTURE_USN_MAX: i64 = 119;

fn file_sha(p: &Path) -> String {
    format!("{:x}", Sha256::digest(fs::read(p).unwrap()))
}

fn root(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "huaidj-import-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    #[cfg(windows)]
    assert!(
        p.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"),
        "test data must be on the data drive"
    );
    fs::create_dir(&p).unwrap();
    p
}

/// A real PCM WAV: the reader parses the RIFF header natively, so the declared
/// rate, depth and duration are verified against actual file bytes.
fn write_wav(path: &Path, rate: u32, bits: u16, channels: u16, frames: u32) -> (u64, u64) {
    let block = (bits / 8) as u32 * channels as u32;
    let data = block * frames;
    let mut bytes = Vec::with_capacity(44 + data as usize);
    bytes.extend(b"RIFF");
    bytes.extend((36 + data).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(channels.to_le_bytes());
    bytes.extend(rate.to_le_bytes());
    bytes.extend((rate * block).to_le_bytes());
    bytes.extend((block as u16).to_le_bytes());
    bytes.extend(bits.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(data.to_le_bytes());
    let silence = vec![0u8; data as usize];
    bytes.extend(silence);
    fs::write(path, &bytes).unwrap();
    (bytes.len() as u64, (frames as u64 * 1000 + rate as u64 / 2) / rate as u64)
}

/// A valid 16x16 RGB PNG built with stored deflate blocks, so the test needs no
/// image or compression dependency.
fn write_png(path: &Path, seed: u8) {
    fn crc32(name: &[u8], data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for byte in name.iter().chain(data) {
            crc ^= *byte as u32;
            for _ in 0..8 {
                crc = (crc >> 1) ^ if crc & 1 == 1 { 0xedb8_8320 } else { 0 };
            }
        }
        !crc
    }
    fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(name);
        out.extend(data);
        out.extend(crc32(name, data).to_be_bytes());
    }
    let mut raw = Vec::new();
    for y in 0..16u8 {
        raw.push(0);
        for x in 0..16u8 {
            raw.extend([seed.wrapping_add(x), y.wrapping_mul(7), 180]);
        }
    }
    // zlib stream with stored (uncompressed) blocks.
    let mut z = vec![0x78, 0x01];
    let mut at = 0usize;
    loop {
        let take = (raw.len() - at).min(0xffff);
        let last = at + take == raw.len();
        z.push(if last { 1 } else { 0 });
        z.extend((take as u16).to_le_bytes());
        z.extend((!(take as u16)).to_le_bytes());
        z.extend(&raw[at..at + take]);
        at += take;
        if last {
            break;
        }
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend(16u32.to_be_bytes());
    ihdr.extend(16u32.to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &z);
    chunk(&mut png, b"IEND", &[]);
    fs::write(path, &png).unwrap();
}

/// Pinned ffmpeg for the artwork path: explicit env var first, then PATH.
fn ffmpeg() -> PathBuf {
    if let Some(p) = std::env::var_os("HUAIDJ_IMPORT_TEST_FFMPEG") {
        return PathBuf::from(p);
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("ffmpeg.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    panic!("artwork assertions need ffmpeg; set HUAIDJ_IMPORT_TEST_FFMPEG to a pinned ffmpeg.exe");
}

fn seed_sql(content_paths: &[String]) -> String {
    let mut sql = String::from(FIXTURE_DDL);
    sql.push_str(&format!(
        "INSERT INTO `djmdProperty` VALUES('{HOST_DB_ID}','6000','','','{HOST_DEVICE_ID}',NULL,NULL,NULL,NULL,NULL,'2026-08-15 12:15:04.355 +00:00','2026-08-15 12:15:04.355 +00:00');"
    ));
    sql.push_str(&format!(
        "INSERT INTO `djmdDevice` VALUES('{HOST_DEVICE_ID}','{HOST_DB_ID}','TESTHOST','722818c4-773e-4765-a187-1776c684f2d4',0,0,0,0,NULL,89,'2026-08-15 12:15:04.293 +00:00','2026-08-15 12:15:04.293 +00:00');"
    ));
    // Three content rows: two active, one soft-deleted copy of the import target
    // path (a deleted row must never block a re-import).
    sql.push_str(&format!(
        "INSERT INTO `djmdContent` (`ID`,`FolderPath`,`FileNameL`,`Title`,`ArtistID`,`AlbumID`,`GenreID`,`Length`,`BitRate`,`BitDepth`,`FileType`,`SampleRate`,`FileSize`,`ContentLink`,`HotCueAutoLoad`,`Analysed`,`DeviceID`,`MasterDBID`,`MasterSongID`,`UUID`,`rb_data_status`,`rb_local_data_status`,`rb_local_deleted`,`rb_local_synced`,`usn`,`rb_local_usn`,`created_at`,`updated_at`) VALUES
         ('346397','{}','{}','One','241993308','37610190','49786075',1,1411,16,11,44100,352844,787982,'on',105,'{HOST_DEVICE_ID}','{HOST_DB_ID}','346397','11111111-2222-4333-a444-555555555555',0,0,0,0,NULL,100,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00'),
         ('38298117','C:/other/two.mp3','two.mp3','Two','241993308',NULL,'49786075',1,320,16,1,44100,7200000,787982,'on',105,'{HOST_DEVICE_ID}','{HOST_DB_ID}','38298117','22222222-3333-4444-a555-666666666666',0,0,0,0,NULL,101,'2026-09-02 10:00:00.000 +00:00','2026-09-02 10:00:00.000 +00:00'),
         ('90000001','{}','{}','Deleted copy','241993308',NULL,NULL,1,1411,16,11,44100,352844,787982,'on',105,'{HOST_DEVICE_ID}','{HOST_DB_ID}','90000001','33333333-4444-4555-a666-777777777777',0,0,1,0,NULL,102,'2026-09-03 10:00:00.000 +00:00','2026-09-03 10:00:00.000 +00:00'),
         ('12345678','D:/Library/cloaked.wav','cloaked.wav','Cloaked - Edit','241993308',NULL,NULL,1,1411,16,11,44100,352844,787982,'on',105,'{HOST_DEVICE_ID}','{HOST_DB_ID}','12345678','44444444-5555-4666-a777-888888888888',0,0,0,0,NULL,119,'2026-09-04 10:00:00.000 +00:00','2026-09-04 10:00:00.000 +00:00');",
        content_paths[0].replace('\\', "/"),
        Path::new(&content_paths[0])
            .file_name()
            .unwrap()
            .to_string_lossy(),
        content_paths[0].replace('\\', "/"),
        Path::new(&content_paths[0])
            .file_name()
            .unwrap()
            .to_string_lossy()
    ));
    sql.push_str(
        "INSERT INTO `djmdArtist` VALUES('241993308','Existing Artist',NULL,'44444444-5555-4666-a777-888888888888',0,0,0,0,NULL,90,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
    );
    sql.push_str(
        "INSERT INTO `djmdAlbum` VALUES('37610190','Existing Album','241993308',NULL,NULL,NULL,'55555555-6666-4777-a888-999999999999',0,0,0,0,NULL,91,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
    );
    sql.push_str(
        "INSERT INTO `djmdGenre` VALUES('49786075','House','66666666-7777-4888-a999-aaaaaaaaaaaa',0,0,0,0,NULL,92,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
    );
    sql.push_str(
        "INSERT INTO `djmdKey` VALUES('3121364382','Am',1,'77777777-8888-4999-aaaa-bbbbbbbbbbbb',0,0,0,0,NULL,93,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
    );
    // Root folder, one playlist, and a soft-deleted playlist that already uses
    // the requested name (it must not block the new playlist).
    sql.push_str(
        "INSERT INTO `djmdPlaylist` VALUES('130012815',1,'Music','',1,'root',NULL,'88888888-9999-4aaa-abbb-cccccccccccc',0,0,0,0,NULL,106,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
    );
    sql.push_str(
        "INSERT INTO `djmdPlaylist` VALUES('1181327546',2,'中文 47',NULL,0,'root',NULL,'99999999-aaaa-4bbb-accc-dddddddddddd',0,0,0,0,NULL,107,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
    );
    sql.push_str(
        "INSERT INTO `djmdPlaylist` VALUES('918273645',3,'Downtempo 97',NULL,0,'root',NULL,'aaaaaaaa-bbbb-4ccc-addd-eeeeeeeeeeee',0,0,1,0,NULL,108,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
    );
    sql.push_str(
        "INSERT INTO `djmdSongPlaylist` VALUES('bbbbbbbb-cccc-4ddd-aeee-ffffffffffff','1181327546','346397',1,'cccccccc-dddd-4eee-afff-000000000000',0,0,0,0,NULL,109,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
    );
    sql.push_str(
        "INSERT INTO `djmdSongPlaylist` VALUES('dddddddd-eeee-4fff-a000-111111111111','1181327546','38298117',2,'eeeeeeee-ffff-4000-a111-222222222222',0,0,0,0,NULL,110,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
    );
    // Mixer parameters are strictly 1:1 with content rows in real libraries.
    for (i, id) in ["346397", "38298117", "90000001", "12345678"].iter().enumerate() {
        sql.push_str(&format!(
            "INSERT INTO `djmdMixerParam` VALUES('ffffffff-0000-4111-a222-33333333333{i}','{id}',16317,5286,16256,0,'00000000-1111-4222-a333-44444444444{i}',0,0,0,0,NULL,{},'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
            103 + i
        ));
    }
    // contentFile rows are associated files (ANLZ/artwork), never the audio file.
    for (i, id) in ["346397", "38298117", "90000001", "12345678"].iter().enumerate() {
        for (j, suffix) in ["ANLZ0000.EXT", "ANLZ0000.DAT"].iter().enumerate() {
            sql.push_str(&format!(
                "INSERT INTO `contentFile` VALUES('fixture-{i}-{j}','{id}','/PIONEER/USBANLZ/aaa/bbb/{suffix}','hash{i}{j}',1024,'C:\\\\Users\\\\fixture\\\\AppData\\\\Roaming\\\\Pioneer\\\\rekordbox\\\\share\\\\PIONEER\\\\USBANLZ\\\\aaa\\\\bbb\\\\{suffix}',NULL,NULL,0,0,0,0,NULL,50,0,'11111111-1111-4111-a111-11111111111{i}',0,0,0,0,NULL,{},'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
                111 + i * 2 + j
            ));
        }
    }
    sql.push_str(
        "INSERT INTO `djmdCue` (`ID`,`ContentID`,`InMsec`,`Comment`,`ContentUUID`,`UUID`,`rb_local_usn`,`created_at`,`updated_at`) VALUES('cue-1','346397',1000,'人工备注','11111111-2222-4333-a444-555555555555','cue-uuid',117,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
    );
    sql.push_str(
        "INSERT INTO `djmdSort` VALUES('sort-1','menu-1',1,0,'22222222-2222-4222-a222-222222222222',0,0,0,0,NULL,118,'2026-09-01 10:00:00.000 +00:00','2026-09-01 10:00:00.000 +00:00');",
    );
    sql
}

/// Build the synthetic encrypted library plus one active audio file that the
/// import must refuse.
fn library(root: &Path) -> (PathBuf, String, PathBuf) {
    let library = root.join("fixture-library");
    fs::create_dir(&library).unwrap();
    let media = root.join("media");
    fs::create_dir(&media).unwrap();
    let existing = media.join("existing.wav");
    write_wav(&existing, 44100, 16, 2, 44100);
    let db = library.join("master.db");
    let built = build_owned_encrypted_fixture(
        root,
        &db,
        &seed_sql(&[existing.to_string_lossy().into_owned()]),
    )
    .unwrap();
    assert_eq!(built["tables"]["djmdContent"], 4);
    assert_eq!(built["tables"]["djmdPlaylist"], 3);
    assert_eq!(built["tables"]["contentFile"], 8);
    assert_eq!(built["tables"]["djmdMixerParam"], 4);
    assert_eq!(built["sha256"].as_str().unwrap(), file_sha(&db));
    (library, built["sha256"].as_str().unwrap().to_owned(), existing)
}

fn call(root: &Path, label: &str, op: &str, request: &Value) -> (i32, Value) {
    let path = root.join(format!("{label}-request.json"));
    fs::write(&path, serde_json::to_vec(request).unwrap()).unwrap();
    let args = vec![
        "library".to_owned(),
        "database".to_owned(),
        op.to_owned(),
        path.to_string_lossy().into_owned(),
        file_sha(&path),
        "--json".to_owned(),
    ];
    let (code, value) = cli(&args);
    fs::write(
        root.join(format!("{label}-result.json")),
        serde_json::to_vec_pretty(&value).unwrap(),
    )
    .unwrap();
    (code, value)
}

fn track(ordinal: u64, audio: &Path, extra: Value) -> Value {
    let mut value = json!({
        "ordinal": ordinal,
        "audio": audio,
        "audio_sha256": file_sha(audio)});
    for (k, v) in extra.as_object().unwrap() {
        value[k] = v.clone();
    }
    value
}


// ---------------------------------------------------------------------------
// 夹具变体：只改 djmdProperty.DBVersion（seed_sql 里唯一一处 '6000'）。
// ---------------------------------------------------------------------------

fn sql_with(db_version: Option<&str>, content_path: &Path) -> String {
    let base = seed_sql(&[content_path.to_string_lossy().into_owned()]);
    assert!(base.contains("'6000'"), "fixture seed must carry the host value");
    match db_version {
        Some(v) => base.replace("'6000'", v),
        // 空标记：djmdProperty 表在、DBVersion 为 NULL（真机值被替换成 NULL）。
        None => base.replace("'6000'", "NULL"),
    }
}

fn release_fixture(root: &Path, db_version: Option<&str>, tag: &str) -> (PathBuf, String, PathBuf) {
    let library = root.join(format!("library-{tag}"));
    fs::create_dir(&library).unwrap();
    let media = root.join("media");
    fs::create_dir(&media).unwrap();
    let existing = media.join("existing.wav");
    write_wav(&existing, 44100, 16, 2, 44100);
    let db = library.join("master.db");
    let built =
        build_owned_encrypted_fixture(root, &db, &sql_with(db_version, &existing)).unwrap();
    (db, built["sha256"].as_str().unwrap().to_owned(), existing)
}

fn version_probe(root: &Path, label: &str, db: &Path, sha: &str) -> (i32, Value, PathBuf) {
    let output = root.join(format!("version-{label}"));
    let (code, value) = call(
        root,
        label,
        "version",
        &json!({"schema":"mixtape.database-version-request.v1",
            "database":db,"database_sha256":sha,
            "owned_workdir":root,"output":output}),
    );
    (code, value, output)
}

// ---------------------------------------------------------------------------
// 6 形：读取事实带 verified，导出结果携带版本事实
// ---------------------------------------------------------------------------

#[test]
fn six_fixture_export_and_probe_report_verified_version_facts() {
    let root = root("q33-six");
    let (db, sha, existing) = release_fixture(&root, Some("6000"), "v6");
    let (code, probe, output) = version_probe(&root, "six", &db, &sha);
    assert_eq!(code, 0, "{probe}");
    assert_eq!(probe["database_version"]["db_version"], "6000");
    assert_eq!(probe["database_version"]["family"], "rekordbox6");
    assert_eq!(probe["read"], "verified");
    assert_eq!(probe["write"], "verified");
    assert!(output.join("database-version.json").is_file());

    // version 探测绝不写曲库文件本身。
    assert_eq!(file_sha(&db), sha);

    let (code, export) = call(
        &root,
        "six-export",
        "export",
        &json!({"schema":"mixtape.database-export-request.v1",
            "database":db,"database_sha256":sha,
            "owned_workdir":root,"output":root.join("six-catalog"),"pin_media":false}),
    );
    assert_eq!(code, 0, "{export}");
    assert_eq!(export["database_version"]["read"], "verified");
    assert_eq!(export["database_version"]["write_verified"], true);
    assert_eq!(export["database_version"]["db_version"], "6000");
    let catalog: Value =
        serde_json::from_slice(&fs::read(root.join("six-catalog/catalog.json")).unwrap()).unwrap();
    assert_eq!(catalog["database_version"]["family"], "rekordbox6");
    assert_eq!(file_sha(&db), sha, "export must not change the source");
    assert!(existing.is_file());
}

// ---------------------------------------------------------------------------
// 7 形：读取适配（未验证）；写路径全部明确拒绝
// ---------------------------------------------------------------------------

#[test]
fn seven_fixture_reads_adapted_unverified_and_refuses_import_rehearsal() {
    let root = root("q33-seven");
    let (db, sha, existing) = release_fixture(&root, Some("7000"), "v7");

    let (code, probe, _) = version_probe(&root, "seven", &db, &sha);
    assert_eq!(code, 0, "{probe}");
    assert_eq!(probe["database_version"]["db_version"], "7000");
    assert_eq!(probe["database_version"]["family"], "rekordbox7");
    assert_eq!(probe["read"], "adapted_unverified");
    assert_eq!(probe["write"], "refused_version_unverified");
    assert!(probe["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n.as_str().unwrap_or_default().contains("unverified")));

    let (code, export) = call(
        &root,
        "seven-export",
        "export",
        &json!({"schema":"mixtape.database-export-request.v1",
            "database":db,"database_sha256":sha,
            "owned_workdir":root,"output":root.join("seven-catalog"),"pin_media":false}),
    );
    assert_eq!(code, 0, "{export}");
    assert_eq!(export["database_version"]["read"], "adapted_unverified");
    assert_eq!(export["database_version"]["write_verified"], false);
    assert_eq!(file_sha(&db), sha);

    // 写路径（import-rehearsal）：明确拒绝，人话原因，且在任何克隆/输出之前。
    let request = json!({"schema":"mixtape.rekordbox-import-rehearsal-request.v1",
        "owned_workdir":root,"output":root.join("seven-rehearsal"),
        "database":db,"database_sha256":sha,
        "playlist_name":"Downtempo 97",
        "tracks":[track(0,&existing,json!({"title":"First","sample_rate":44100,"bit_depth":16,"duration_ms":1000,"file_type":11}))]});
    let (code, error) = call(&root, "seven-rehearsal", "import-rehearsal", &request);
    assert_eq!(code, 2, "{error}");
    let message = error["error"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("rekordbox_database_version_unverified_for_write"),
        "{message}"
    );
    assert!(message.contains("先不写"), "{message}");
    assert!(message.contains("rekordbox 6"), "{message}");
    assert!(
        !root.join("seven-rehearsal").exists(),
        "拒绝必须发生在创建输出/克隆之前"
    );
    assert_eq!(file_sha(&db), sha, "被拒绝的写路径不能改动曲库");
}

// ---------------------------------------------------------------------------
// 已声明但未适配的版本：明确“暂不支持读取”，不报损坏
// ---------------------------------------------------------------------------

#[test]
fn declared_unknown_version_is_refused_explicitly_not_as_corruption() {
    let root = root("q33-unknown");
    let (db, sha, existing) = release_fixture(&root, Some("9000"), "v9");

    let (code, probe, _) = version_probe(&root, "unknown", &db, &sha);
    assert_eq!(code, 0, "{probe}");
    assert_eq!(probe["database_version"]["db_version"], "9000");
    assert_eq!(probe["read"], "unsupported");
    assert_eq!(probe["write"], "refused_version_unsupported");

    let (code, export) = call(
        &root,
        "unknown-export",
        "export",
        &json!({"schema":"mixtape.database-export-request.v1",
            "database":db,"database_sha256":sha,
            "owned_workdir":root,"output":root.join("unknown-catalog"),"pin_media":false}),
    );
    assert_eq!(code, 2, "{export}");
    let message = export["error"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("rekordbox_database_version_not_supported"),
        "{message}"
    );
    assert!(message.contains("暂不支持读取"), "{message}");
    assert!(message.contains("这不是文件损坏"), "{message}");
    assert!(!root.join("unknown-catalog").exists());
    assert_eq!(file_sha(&db), sha);

    // 读取门同样把 import-plan 拦下（且不需要任何音频）。
    let (code, plan) = call(
        &root,
        "unknown-plan",
        "import-plan",
        &json!({"schema":"mixtape.rekordbox-import-request.v1",
            "owned_workdir":root,"output":root.join("unknown-plan"),
            "database":db,"database_sha256":sha,
            "playlist_name":"Downtempo 97",
            "tracks":[track(0,&existing,json!({"title":"First"}))]}),
    );
    assert_eq!(code, 2, "{plan}");
    assert!(
        plan["error"]
            .as_str()
            .unwrap_or_default()
            .starts_with("rekordbox_database_version_not_supported"),
        "{plan}"
    );
    assert!(!root.join("unknown-plan").exists());

    // 写路径同样拒绝（先在读取门拦下）。
    let (code, error) = call(
        &root,
        "unknown-rehearsal",
        "import-rehearsal",
        &json!({"schema":"mixtape.rekordbox-import-rehearsal-request.v1",
            "owned_workdir":root,"output":root.join("unknown-rehearsal"),
            "database":db,"database_sha256":sha,
            "playlist_name":"Downtempo 97",
            "tracks":[track(0,&existing,json!({"title":"First"}))]}),
    );
    assert_eq!(code, 2, "{error}");
    assert!(
        error["error"]
            .as_str()
            .unwrap_or_default()
            .starts_with("rekordbox_database_version_not_supported"),
        "{error}"
    );
    assert_eq!(file_sha(&db), sha);
}

// ---------------------------------------------------------------------------
// 空版本标记：明确“未标记”拒绝
// ---------------------------------------------------------------------------

#[test]
fn blank_version_marker_is_refused_as_unversioned() {
    let root = root("q33-unversioned");
    let (db, sha, _) = release_fixture(&root, None, "blank");
    let (code, probe, _) = version_probe(&root, "blank", &db, &sha);
    assert_eq!(code, 0, "{probe}");
    assert!(probe["database_version"]["db_version"].is_null());
    assert_eq!(probe["database_version"]["family"], "unversioned");
    assert_eq!(probe["read"], "unsupported");
    assert_eq!(probe["write"], "refused_version_unsupported");

    let (code, export) = call(
        &root,
        "blank-export",
        "export",
        &json!({"schema":"mixtape.database-export-request.v1",
            "database":db,"database_sha256":sha,
            "owned_workdir":root,"output":root.join("blank-catalog"),"pin_media":false}),
    );
    assert_eq!(code, 2, "{export}");
    let message = export["error"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("rekordbox_database_version_unversioned"),
        "{message}"
    );
    assert!(message.contains("这不是文件损坏"), "{message}");
    assert!(!root.join("blank-catalog").exists());
    assert_eq!(file_sha(&db), sha);
}
