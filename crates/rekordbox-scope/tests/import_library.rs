// SPDX-License-Identifier: GPL-3.0-or-later
//! End-to-end insert path against a **synthetic** SQLCipher rekordbox library:
//! read-only plan, owned-clone rehearsal, artwork rendering, and every refusal.
//! No rekordbox installation, no original library, no network; all test data is
//! created under the process TEMP on the data drive.
//!
//! The fixture uses the real 78-column `djmdContent` DDL and the real column
//! sets of every table the writer touches, so a plan that fits this fixture is
//! built from `PRAGMA table_info`, not from a guessed column list.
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

#[test]
fn import_plan_previews_the_rows_without_touching_the_database() {
    let root = root("plan");
    let (library, sha_before, _) = library(&root);
    let media = root.join("media");
    let first = media.join("first.wav");
    let second = media.join("second.wav");
    write_wav(&first, 44100, 16, 2, 88200);
    write_wav(&second, 48000, 24, 2, 144000);
    let output = root.join("plan-1");
    let request = json!({
        "schema":"mixtape.rekordbox-import-request.v1",
        "owned_workdir":root,"output":output,
        "database":library.join("master.db"),"database_sha256":sha_before,
        "playlist_name":"Downtempo 97",
        "tracks":[
            track(0,&first,json!({"title":"First","artist":"Existing Artist","album":"Existing Album","genre":"House","sample_rate":44100,"bit_depth":16,"duration_ms":2000,"file_type":11})),
            track(1,&second,json!({"title":"Second","artist":"New Artist","album":"New Album","sample_rate":48000,"bit_depth":24,"duration_ms":3000,"file_type":11}))]});
    let (code, plan) = call(&root, "plan", "import-plan", &request);
    assert_eq!(code, 0, "{plan}");
    // Nothing was written to the library, not even a journal.
    assert_eq!(file_sha(&library.join("master.db")), sha_before);
    assert!(!library.join("master.db-journal").exists());
    assert!(!library.join("master.db-wal").exists());
    assert_eq!(plan["status"], "preview_only_no_write");
    assert_eq!(plan["rules"]["analysed"], 0);
    assert_eq!(plan["rules"]["bpm"], Value::Null);
    assert_eq!(plan["rules"]["track_no_base"], 1);
    assert_eq!(plan["rules"]["parent_id_value"], "root");
    assert_eq!(plan["rules"]["mp3_bit_depth"], 16);
    assert_eq!(plan["rules"]["content_file_rows_written"], 0);
    assert_eq!(plan["rules"]["device_id"], HOST_DEVICE_ID);
    assert_eq!(plan["rules"]["master_db_id"], HOST_DB_ID);
    assert_eq!(plan["counts"]["content"], 2);
    assert_eq!(plan["counts"]["playlist"], 1);
    assert_eq!(plan["counts"]["placement"], 2);
    assert_eq!(plan["counts"]["mixer_param"], 2);
    assert_eq!(plan["counts"]["content_file"], 0);
    assert_eq!(plan["counts"]["rows_total"], 7);
    assert_eq!(plan["counts"]["usn_base"], FIXTURE_USN_MAX);
    assert!(plan["holds"].as_array().unwrap().is_empty());
    // The deleted playlist that already carries the requested name is not a
    // conflict; the new row continues the root sequence.
    let playlist = &plan["playlist"]["row"];
    assert_eq!(playlist["Name"], "Downtempo 97");
    assert_eq!(playlist["Attribute"], 0);
    assert_eq!(playlist["ParentID"], "root");
    // Sibling sequence: maximum Seq among ParentID='root' rows plus one,
    // counted over every row including the soft-deleted playlist.
    assert_eq!(playlist["Seq"], 4);
    assert_eq!(playlist["SmartList"], Value::Null);
    assert!(playlist["UUID"].as_str().unwrap().len() == 36);
    let tracks = plan["tracks"].as_array().unwrap();
    let first_row = &tracks[0]["content_row"];
    assert_eq!(first_row["FolderPath"], first.to_string_lossy().replace('\\', "/"));
    assert_eq!(first_row["Title"], "First");
    assert_eq!(first_row["FileType"], 11);
    assert_eq!(first_row["BitDepth"], 16);
    assert_eq!(first_row["BitRate"], 1411);
    assert_eq!(first_row["SampleRate"], 44100);
    assert_eq!(first_row["Length"], 2);
    assert_eq!(first_row["FileSize"], fs::metadata(&first).unwrap().len());
    assert_eq!(first_row["Analysed"], 0);
    assert_eq!(first_row["BPM"], Value::Null);
    assert_eq!(first_row["Rating"], Value::Null);
    assert_eq!(first_row["ColorID"], Value::Null);
    assert_eq!(first_row["KeyID"], Value::Null);
    assert_eq!(first_row["GenreID"], "49786075");
    assert_eq!(first_row["ArtistID"], "241993308");
    assert_eq!(first_row["AlbumID"], "37610190");
    assert_eq!(first_row["ImagePath"], Value::Null);
    assert_eq!(first_row["MasterSongID"], first_row["ID"]);
    assert_eq!(first_row["DeviceID"], HOST_DEVICE_ID);
    assert_eq!(first_row["MasterDBID"], HOST_DB_ID);
    assert_eq!(first_row["ContentLink"], 787982);
    assert_eq!(first_row["HotCueAutoLoad"], "on");
    assert!(first_row["created_at"].as_str().unwrap().len() > 19);
    assert_eq!(first_row["rb_local_usn"], FIXTURE_USN_MAX + 1);
    assert_eq!(first_row["rb_local_deleted"], 0);
    assert_eq!(first_row["usn"], Value::Null);
    let second_row = &tracks[1]["content_row"];
    assert_eq!(second_row["BitDepth"], 24);
    assert_eq!(second_row["BitRate"], 2304);
    assert_eq!(second_row["Length"], 3);
    assert_eq!(second_row["GenreID"], Value::Null);
    assert_eq!(tracks[1]["artist"]["created"], true);
    assert_eq!(tracks[1]["album"]["created"], true);
    assert_eq!(tracks[1]["album"]["row"]["AlbumArtistID"], tracks[1]["artist"]["row"]["ID"]);
    assert_eq!(tracks[0]["artist"]["created"], false);
    assert_eq!(tracks[0]["artist"]["row"]["ID"], "241993308");
    // Placements follow the request ordinals and start at TrackNo 1.
    let placements = plan["placements"].as_array().unwrap();
    assert_eq!(placements.len(), 2);
    assert_eq!(placements[0]["TrackNo"], 1);
    assert_eq!(placements[1]["TrackNo"], 2);
    assert_eq!(placements[0]["row"]["ContentID"], first_row["ID"]);
    assert_eq!(placements[1]["row"]["ContentID"], second_row["ID"]);
    // Mixer rows are 1:1 and copy the library's own template values.
    assert_eq!(tracks[0]["mixer_row"]["PeakHigh"], 16256);
    assert_eq!(tracks[0]["mixer_row"]["PeakLow"], 0);
    assert_eq!(tracks[0]["mixer_row"]["ContentID"], first_row["ID"]);
    // The plan and its rules were written next to the request.
    assert!(output.join("import-plan.json").is_file());
    assert!(plan["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["warning"] == "content_file_reference_experiment_pending"));
}

#[test]
fn import_rehearsal_inserts_into_an_owned_clone_only() {
    let root = root("rehearsal");
    let (library, sha_before, existing) = library(&root);
    let existing_before = file_sha(&existing);
    let media = root.join("media");
    let first = media.join("first.wav");
    let second = media.join("second.wav");
    write_wav(&first, 44100, 16, 2, 88200);
    write_wav(&second, 48000, 24, 2, 144000);
    let output = root.join("rehearsal-1");
    let request = json!({
        "schema":"mixtape.rekordbox-import-rehearsal-request.v1",
        "owned_workdir":root,"output":output,
        "database":library.join("master.db"),"database_sha256":sha_before,
        "playlist_name":"Downtempo 97",
        "tracks":[
            track(0,&first,json!({"title":"First","artist":"Existing Artist","album":"Existing Album","genre":"House","sample_rate":44100,"bit_depth":16,"duration_ms":2000,"file_type":11})),
            track(1,&second,json!({"title":"Second","artist":"New Artist","album":"New Album","sample_rate":48000,"bit_depth":24,"duration_ms":3000,"file_type":11}))]});
    let (code, result) = call(&root, "rehearsal", "import-rehearsal", &request);
    assert_eq!(code, 0, "{result}");
    assert_eq!(result["status"], "completed_isolated_rehearsal");
    assert_eq!(result["source_database_sha256"], sha_before);
    assert_eq!(result["source_database_sha256_after"], sha_before);
    assert_eq!(result["source_database_bytes_unchanged"], true);
    assert_eq!(file_sha(&library.join("master.db")), sha_before);
    let clone = PathBuf::from(result["clone"]["database"].as_str().unwrap());
    assert_ne!(file_sha(&clone), sha_before);
    assert_eq!(result["clone"]["database_sha256_before"], sha_before);
    let counts = &result["verified"]["counts_after"];
    assert_eq!(counts["content"], 6);
    assert_eq!(counts["playlist"], 4);
    assert_eq!(counts["song_playlist"], 4);
    assert_eq!(counts["mixer_param"], 6);
    assert_eq!(counts["content_file"], 8);
    assert_eq!(result["verified"]["protected_rows_unchanged"], true);
    // Track order equals the request ordinals.
    let order = result["verified"]["track_order"].as_array().unwrap();
    assert_eq!(order.len(), 2);
    assert_eq!(order[0]["TrackNo"], 1);
    assert_eq!(order[1]["TrackNo"], 2);
    assert_eq!(
        result["verified"]["readback"][0]["content_id"],
        order[0]["ContentID"]
    );
    assert_eq!(
        result["verified"]["readback"][1]["content_id"],
        order[1]["ContentID"]
    );
    assert_eq!(result["verified"]["readback"][0]["length_s"], 2);
    assert_eq!(result["verified"]["readback"][1]["length_s"], 3);
    assert_eq!(result["verified"]["readback"][1]["bit_depth"], 24);
    assert!(result["plan_sha256"].as_str().unwrap().len() == 64);
    assert!(output.join("import-plan.json").is_file());
    assert!(output.join("import-result.json").is_file());
    // Independent second read of the clone through the public export command.
    let exported = root.join("clone-export");
    let (code, export) = call(
        &root,
        "export",
        "export",
        &json!({"schema":"mixtape.database-export-request.v1",
            "database":clone,"database_sha256":result["clone"]["database_sha256"],
            "owned_workdir":root,"output":exported,"pin_media":false}),
    );
    assert_eq!(code, 0, "{export}");
    let catalog: Value =
        serde_json::from_slice(&fs::read(exported.join("catalog.json")).unwrap()).unwrap();
    let rows = catalog["tables"]["djmdContent"].as_array().unwrap();
    assert_eq!(rows.len(), 6);
    let new_rows: Vec<&Value> = rows
        .iter()
        .filter(|r| r["Title"] == "First" || r["Title"] == "Second")
        .collect();
    assert_eq!(new_rows.len(), 2);
    assert_eq!(new_rows[0]["Analysed"], 0);
    assert_eq!(new_rows[0]["ImagePath"], Value::Null);
    assert_eq!(new_rows[0]["Rating"], Value::Null);
    let playlists = catalog["tables"]["djmdPlaylist"].as_array().unwrap();
    assert_eq!(playlists.len(), 4);
    let created = playlists
        .iter()
        .find(|p| p["Name"] == "Downtempo 97" && p["rb_local_deleted"] == 0)
        .expect("new playlist");
    assert_eq!(created["Attribute"], 0);
    assert_eq!(created["ParentID"], "root");
    let placements = catalog["tables"]["djmdSongPlaylist"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["PlaylistID"] == created["ID"])
        .count();
    assert_eq!(placements, 2);
    // The source library and the source audio are still byte-identical.
    assert_eq!(file_sha(&library.join("master.db")), sha_before);
    assert_eq!(file_sha(&existing), existing_before);
    // A second rehearsal cannot reuse the same operation directory.
    let (code, error) = call(&root, "rehearsal-again", "import-rehearsal", &request);
    assert_eq!(code, 2);
    assert_eq!(error["error"], "import_output_exists");
}

#[test]
fn import_plan_reuses_existing_library_rows_and_keeps_the_source_length() {
    let root = root("reuse");
    let (library, sha_before, existing) = library(&root);
    let media = root.join("media");
    let identity = media.join("identity.wav");
    let fresh = media.join("fresh.wav");
    let secret = media.join("secret.wav");
    write_wav(&identity, 44100, 16, 2, 44100);
    write_wav(&fresh, 44100, 16, 2, 44100);
    write_wav(&secret, 44100, 16, 2, 44100);
    let output = root.join("reuse-plan");
    let request = json!({
        "schema":"mixtape.rekordbox-import-request.v1",
        "owned_workdir":root,"output":output,
        "database":library.join("master.db"),"database_sha256":sha_before,
        "playlist_name":"Downtempo 97","existing_entry_policy":"reuse_in_playlist",
        "tracks":[
            track(0,&existing,json!({"title":"One","artist":"Existing Artist","duration_ms":1000,"sample_rate":44100,"bit_depth":16,"file_type":11})),
            track(1,&identity,json!({"title":"Two","artist":"Existing Artist","duration_ms":1000,"sample_rate":44100,"bit_depth":16,"file_type":11})),
            track(2,&fresh,json!({"title":"Fresh Three","artist":"New Artist","sample_rate":44100,"bit_depth":16,"duration_ms":1000,"file_type":11})),
            track(3,&secret,json!({"title":"Cloaked (Edit)","artist":"Existing Artist","sample_rate":44100,"bit_depth":16,"duration_ms":1000,"file_type":11}))]});
    let (code, plan) = call(&root, "reuse", "import-plan", &request);
    assert_eq!(code, 0, "{plan}");
    assert_eq!(plan["rules"]["existing_entry_policy"], "reuse_in_playlist");
    let counts = &plan["counts"];
    // The playlist keeps one entry per source track: two reused, one created.
    assert_eq!(counts["content"], 4);
    assert_eq!(counts["content_created"], 1);
    assert_eq!(counts["content_reused"], 3);
    assert_eq!(counts["placement"], 4);
    assert_eq!(counts["mixer_param"], 1);
    assert_eq!(counts["rows_total"], 7);
    let tracks = plan["tracks"].as_array().unwrap();
    // (a) Same path: the existing row is reused as-is.
    assert_eq!(tracks[0]["entry"]["mode"], "reuse");
    assert_eq!(tracks[0]["entry"]["basis"], "library_path");
    assert_eq!(tracks[0]["entry"]["content_id"], "346397");
    assert_eq!(tracks[0]["content_row"]["Title"], "One");
    assert_eq!(tracks[0]["entry"]["duplicate_content_row_created"], false);
    // (b) Another path, same title + artist + duration: reused too.
    assert_eq!(tracks[1]["entry"]["mode"], "reuse");
    assert_eq!(tracks[1]["entry"]["basis"], "title_artist_duration");
    assert_eq!(tracks[1]["entry"]["content_id"], "38298117");
    assert_eq!(tracks[1]["entry"]["matched_count"], 1);
    assert_eq!(tracks[1]["entry"]["match"]["delta_s"], 0);
    assert_eq!(tracks[1]["content_row"]["FileType"], 1);
    // (c) Unknown recording: a new content row.
    assert_eq!(tracks[2]["entry"]["mode"], "create");
    assert_eq!(tracks[2]["entry"]["basis"], "new_row");
    assert_ne!(tracks[2]["entry"]["content_id"], "346397");
    // (d) Same recording, trailing qualifier spelled `- Edit` in the library and
    // `(Edit)` in the source tags: still one entry, and it reuses the library row.
    assert_eq!(tracks[3]["entry"]["mode"], "reuse");
    assert_eq!(tracks[3]["entry"]["basis"], "title_artist_duration");
    assert_eq!(tracks[3]["entry"]["content_id"], "12345678");
    assert_eq!(tracks[3]["entry"]["match"]["title"], tracks[3]["entry"]["match"]["title_library"]);
    assert_eq!(tracks[3]["content_row"]["Title"], "Cloaked - Edit");
    // Placements stay contiguous 1..N with one row per source track.
    let placements = plan["placements"].as_array().unwrap();
    assert_eq!(placements.len(), 4);
    for (i, p) in placements.iter().enumerate() {
        assert_eq!(p["TrackNo"], i as i64 + 1);
    }
    assert_eq!(placements[0]["row"]["ContentID"], "346397");
    assert_eq!(placements[1]["row"]["ContentID"], "38298117");
    assert_eq!(placements[2]["row"]["ContentID"], tracks[2]["entry"]["content_id"]);
    assert_eq!(placements[3]["row"]["ContentID"], "12345678");
    assert!(plan["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["warning"] == "existing_library_entry_reused")
        .count()
        >= 2);
    assert_eq!(file_sha(&library.join("master.db")), sha_before);
}

#[test]
fn import_rehearsal_places_reused_entries_in_the_new_playlist_only() {
    let root = root("reuse-rehearsal");
    let (library, sha_before, existing) = library(&root);
    let media = root.join("media");
    let identity = media.join("identity.wav");
    let fresh = media.join("fresh.wav");
    let secret = media.join("secret.wav");
    write_wav(&identity, 44100, 16, 2, 44100);
    write_wav(&fresh, 44100, 16, 2, 44100);
    write_wav(&secret, 44100, 16, 2, 44100);
    let output = root.join("reuse-rehearsal-1");
    let request = json!({
        "schema":"mixtape.rekordbox-import-rehearsal-request.v1",
        "owned_workdir":root,"output":output,
        "database":library.join("master.db"),"database_sha256":sha_before,
        "playlist_name":"Downtempo 97","existing_entry_policy":"reuse_in_playlist",
        "tracks":[
            track(0,&existing,json!({"title":"One","artist":"Existing Artist","sample_rate":44100,"bit_depth":16,"duration_ms":1000,"file_type":11})),
            track(1,&identity,json!({"title":"Two","artist":"Existing Artist","sample_rate":44100,"bit_depth":16,"duration_ms":1000,"file_type":11})),
            track(2,&fresh,json!({"title":"Fresh Three","artist":"New Artist","sample_rate":44100,"bit_depth":16,"duration_ms":1000,"file_type":11})),
            track(3,&secret,json!({"title":"Cloaked (Edit)","artist":"Existing Artist","sample_rate":44100,"bit_depth":16,"duration_ms":1000,"file_type":11}))]});
    let (code, result) = call(&root, "reuse-rehearsal", "import-rehearsal", &request);
    assert_eq!(code, 0, "{result}");
    assert_eq!(result["source_database_sha256_after"], sha_before);
    assert_eq!(file_sha(&library.join("master.db")), sha_before);
    let counts = &result["verified"]["counts_after"];
    // Only one new content row; the playlist still holds three entries.
    assert_eq!(counts["content"], 5);
    assert_eq!(counts["playlist"], 4);
    assert_eq!(counts["song_playlist"], 6);
    assert_eq!(counts["mixer_param"], 5);
    let order = result["verified"]["track_order"].as_array().unwrap();
    assert_eq!(order.len(), 4);
    assert_eq!(order[0]["ContentID"], "346397");
    assert_eq!(order[1]["ContentID"], "38298117");
    assert_eq!(order[0]["TrackNo"], 1);
    assert_eq!(order[1]["TrackNo"], 2);
    assert_eq!(order[2]["TrackNo"], 3);
    assert_eq!(order[3]["ContentID"], "12345678");
    assert_eq!(order[3]["TrackNo"], 4);
    assert_eq!(result["verified"]["protected_rows_unchanged"], true);
    // The reused rows are unchanged field by field in the independent reopen.
    let readback = result["verified"]["readback"].as_array().unwrap();
    assert_eq!(readback[0]["mode"], "reuse");
    assert_eq!(readback[1]["mode"], "reuse");
    assert_eq!(readback[2]["mode"], "create");
    assert_eq!(readback[3]["mode"], "reuse");
    assert_eq!(readback[0]["fields_equal"], true);
}

#[test]
fn import_refusals_are_explicit_and_write_nothing() {
    let root = root("refusals");
    let (library, sha_before, existing) = library(&root);
    let media = root.join("media");
    let fresh = media.join("fresh.wav");
    write_wav(&fresh, 44100, 16, 2, 44100);
    let build = |name: &str, tracks: Value| {
        json!({"schema":"mixtape.rekordbox-import-rehearsal-request.v1",
            "owned_workdir":root,"output":root.join(name),
            "database":library.join("master.db"),"database_sha256":sha_before,
            "playlist_name":"Downtempo 97","existing_entry_policy":"reject_duplicates",
            "tracks":tracks})
    };
    let cases: Vec<(&str, Value, &str, &str)> = vec![
        (
            "duplicate-identity-rejected",
            build("r10", json!([track(0,&fresh,json!({"title":"Two","artist":"Existing Artist","duration_ms":1000}))])),
            "import_existing_track_conflict",
            "r10",
        ),
        (
            "duplicate-path",
            build("r1", json!([track(0,&existing,json!({"title":"Existing","sample_rate":44100,"bit_depth":16,"duration_ms":1000,"file_type":11}))])),
            "import_path_already_active_in_library",
            "r1",
        ),
        (
            "audio-sha",
            build("r2", json!([{"ordinal":0,"audio":fresh,"audio_sha256":"0".repeat(64)}])),
            "import_audio_CAS",
            "r2",
        ),
        (
            "sample-rate",
            build("r3", json!([track(0,&fresh,json!({"title":"Fresh","sample_rate":48000}))])),
            "import_sample_rate_declared_difference",
            "r3",
        ),
        (
            "duration",
            build("r4", json!([track(0,&fresh,json!({"title":"Fresh","duration_ms":9999}))])),
            "import_duration_declared_difference",
            "r4",
        ),
        (
            "playlist-conflict",
            json!({"schema":"mixtape.rekordbox-import-rehearsal-request.v1",
                "owned_workdir":root,"output":root.join("r5"),
                "database":library.join("master.db"),"database_sha256":sha_before,
                "existing_entry_policy":"reject_duplicates","playlist_name":"中文 47","tracks":[track(0,&fresh,json!({"title":"Fresh"}))]}),
            "import_playlist_name_conflict",
            "r5",
        ),
        (
            "stale-database",
            json!({"schema":"mixtape.rekordbox-import-rehearsal-request.v1",
                "owned_workdir":root,"output":root.join("r6"),
                "database":library.join("master.db"),"database_sha256":"1".repeat(64),
                "existing_entry_policy":"reject_duplicates","playlist_name":"Downtempo 97","tracks":[track(0,&fresh,json!({"title":"Fresh"}))]}),
            "import_database_source_CAS",
            "r6",
        ),
        (
            "unknown-schema",
            json!({"schema":"mixtape.rekordbox-import-request.v9",
                "owned_workdir":root,"output":root.join("r7"),
                "database":library.join("master.db"),"database_sha256":sha_before,
                "existing_entry_policy":"reject_duplicates","playlist_name":"Downtempo 97","tracks":[track(0,&fresh,json!({"title":"Fresh"}))]}),
            "import_rehearsal_schema",
            "r7",
        ),
        (
            "request-path-duplicate",
            build("r8", json!([track(0,&fresh,json!({"title":"A"})),track(1,&fresh,json!({"title":"B"}))])),
            "import_request_path_duplicate",
            "r8",
        ),
        (
            "unknown-parent",
            json!({"schema":"mixtape.rekordbox-import-rehearsal-request.v1",
                "owned_workdir":root,"output":root.join("r9"),
                "database":library.join("master.db"),"database_sha256":sha_before,
                "playlist_name":"Downtempo 97","parent":"999999",
                "tracks":[track(0,&fresh,json!({"title":"Fresh"}))]}),
            "import_parent_folder_required",
            "r9",
        ),
    ];
    for (label, request, expected, output_name) in cases {
        let (code, error) = call(&root, label, "import-rehearsal", &request);
        assert_eq!(code, 2, "{label}: {error}");
        assert_eq!(error["error"], expected, "{label}");
        assert_eq!(error["production_write"], false);
        assert!(
            !root.join(output_name).join("clone-library").exists(),
            "{label} created a clone"
        );
        assert_eq!(
            file_sha(&library.join("master.db")),
            sha_before,
            "{label} changed the library"
        );
    }
}

#[test]
fn import_rehearsal_renders_the_three_library_artwork_sizes() {
    let root = root("artwork");
    let (library, sha_before, _) = library(&root);
    let media = root.join("media");
    let audio = media.join("cover.wav");
    write_wav(&audio, 44100, 16, 2, 88200);
    let png = media.join("cover.png");
    write_png(&png, 40);
    let ffmpeg = ffmpeg();
    let output = root.join("rehearsal-art");
    let request = json!({
        "schema":"mixtape.rekordbox-import-rehearsal-request.v1",
        "owned_workdir":root,"output":output,
        "database":library.join("master.db"),"database_sha256":sha_before,
        "playlist_name":"Downtempo 97",
        "tracks":[track(0,&audio,json!({"title":"Covered","artwork":png,
            "artwork_sha256":file_sha(&png),"sample_rate":44100,"bit_depth":16,
            "duration_ms":2000,"file_type":11}))],
        "tools":{"ffmpeg":ffmpeg,"ffmpeg_sha256":file_sha(&ffmpeg)}});
    let (code, result) = call(&root, "artwork", "import-rehearsal", &request);
    assert_eq!(code, 0, "{result}");
    let uuid = result["verified"]["readback"][0]["uuid"].as_str().unwrap().to_owned();
    let image_path = result["verified"]["readback"][0]["image_path"].as_str().unwrap().to_owned();
    // The library's own rule: /PIONEER/Artwork/<UUID[0..3]>/<UUID[3..]>/artwork.jpg
    assert_eq!(
        image_path,
        format!("/PIONEER/Artwork/{}/{}/artwork.jpg", &uuid[..3], &uuid[3..]),
        "uuid {uuid}"
    );
    let dir = PathBuf::from(result["clone"]["library"].as_str().unwrap())
        .join("share")
        .join("PIONEER")
        .join("Artwork")
        .join(&uuid[..3])
        .join(&uuid[3..]);
    let sizes = [("artwork.jpg", 800u32), ("artwork_m.jpg", 240), ("artwork_s.jpg", 80)];
    for (name, edge) in sizes {
        let file = dir.join(name);
        assert!(file.is_file(), "missing {name}");
        let bytes = fs::read(&file).unwrap();
        assert_eq!(jpeg_edge(&bytes), edge, "{name} edge");
        let asset = result["artwork"][0]["assets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == name)
            .unwrap();
        assert_eq!(asset["sha256"].as_str().unwrap(), file_sha(&file));
        assert_eq!(asset["width"], edge);
        assert_eq!(asset["height"], edge);
    }
    assert_eq!(file_sha(&library.join("master.db")), sha_before);
}

/// JPEG SOF edge, independent of the implementation under test.
fn jpeg_edge(bytes: &[u8]) -> u32 {
    let mut at = 2usize;
    while at + 9 < bytes.len() {
        if bytes[at] != 0xff {
            at += 1;
            continue;
        }
        let marker = bytes[at + 1];
        if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            return u16::from_be_bytes([bytes[at + 7], bytes[at + 8]]) as u32;
        }
        let length = u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
        at += 2 + length;
    }
    panic!("no SOF marker");
}

#[test]
fn import_apply_is_switched_off_in_this_build() {
    let root = root("apply");
    let (library, sha_before, _) = library(&root);
    let media = root.join("media");
    let audio = media.join("apply.wav");
    write_wav(&audio, 44100, 16, 2, 44100);
    let (code, value) = call(
        &root,
        "apply",
        "import-apply",
        &json!({"schema":"mixtape.rekordbox-import-apply-request.v1",
            "owned_workdir":root,"output":root.join("apply-1"),
            "database":library.join("master.db"),"database_sha256":sha_before,
            "playlist_name":"Downtempo 97","tracks":[track(0,&audio,json!({"title":"Fresh"}))]}),
    );
    assert_eq!(code, 2);
    assert_eq!(value["error"], "import_publication_policy_off");
    assert_eq!(value["production_write"], false);
    assert_eq!(file_sha(&library.join("master.db")), sha_before);
    let (code, status) = cli(&["library".to_owned(),"database".to_owned(),"import-status".to_owned(),"--json".to_owned()]);
    assert_eq!(code, 0);
    assert_eq!(status["import_publication_enabled"], false);
    assert_eq!(status["original_library_write"], false);
}
