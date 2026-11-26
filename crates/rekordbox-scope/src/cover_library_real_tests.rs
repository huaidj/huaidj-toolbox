//! Real-file rehearsal of the cover-library writer on an owned copy.
//!
//! Set `MIXTAPE_TEST_FFMPEG` to the pinned ffmpeg build (sha
//! 560156e0…b4d3). Unset -> loud SKIP; `MIXTAPE_TEST_DATA_ROOT_REQUIRED=1`
//! turns that into a failure. Nothing here touches the configured library.
use super::*;
use crate::configured;
use serde_json::json;

fn ffmpeg() -> Option<PathBuf> {
    match std::env::var_os("MIXTAPE_TEST_FFMPEG") {
        Some(value) if !value.is_empty() => Some(PathBuf::from(value)),
        _ => {
            if std::env::var_os("MIXTAPE_TEST_DATA_ROOT_REQUIRED").as_deref()
                == Some(std::ffi::OsStr::new("1"))
            {
                panic!("missing MIXTAPE_TEST_FFMPEG");
            }
            eprintln!("SKIPPED cover_library real-file rehearsal: MIXTAPE_TEST_FFMPEG is not set");
            None
        }
    }
}

fn owned_copy(case: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "huaidj-cover-library-{case}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    #[cfg(windows)]
    assert!(
        root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"),
        "test data must live on the data drive"
    );
    fs::create_dir_all(&root).unwrap();
    root
}

/// An owned copy of a minimal library: encrypted `master.db` with one row that
/// has no cover reference, plus the `share` tree rekordbox writes artwork into.
fn owned_library(root: &Path, audio: &Path) -> (PathBuf, PathBuf) {
    let library = root.join("library");
    fs::create_dir_all(library.join("share")).unwrap();
    let plain = root.join("plain.db");
    let c = rusqlite::Connection::open(&plain).unwrap();
    c.execute_batch(&format!(
        "CREATE TABLE djmdContent(ID TEXT PRIMARY KEY, UUID TEXT, FolderPath TEXT, ImagePath TEXT, Title TEXT, ArtistID TEXT, Rating INTEGER, Commnt TEXT, rb_local_deleted INTEGER);
         INSERT INTO djmdContent VALUES('42','u-42','{}',NULL,'Rehearsal Track','7',4,'keep me',0);
         CREATE TABLE djmdSongPlaylist(ID TEXT, ContentID TEXT, TrackNo INTEGER);",
        audio.to_string_lossy().replace('\'', "''")
    ))
    .unwrap();
    let target = library.join("master.db");
    c.execute(
        "ATTACH DATABASE ?1 AS encrypted KEY ?2",
        rusqlite::params![target.to_string_lossy(), crate::format_key().unwrap()],
    )
    .unwrap();
    c.query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))
        .unwrap();
    c.execute_batch("DETACH DATABASE encrypted;").unwrap();
    drop(c);
    assert!(target.is_file());
    (library, target)
}

/// A real 64×64 baseline JPEG (693 bytes) embedded as bytes so the rehearsal
/// needs no image tool.
const SOURCE_JPEG: &[u8] = b"\xff\xd8\xff\xe0\x00\x10\x4a\x46\x49\x46\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xdb\x00\x43\x00\x05\x03\x04\x04\x04\x03\x05\x04\x04\x04\x05\x05\x05\x06\x07\x0c\x08\x07\x07\x07\x07\x0f\x0b\x0b\x09\x0c\x11\x0f\x12\x12\x11\x0f\x11\x11\x13\x16\x1c\x17\x13\x14\x1a\x15\x11\x11\x18\x21\x18\x1a\x1d\x1d\x1f\x1f\x1f\x13\x17\x22\x24\x22\x1e\x24\x1c\x1e\x1f\x1e\xff\xdb\x00\x43\x01\x05\x05\x05\x07\x06\x07\x0e\x08\x08\x0e\x1e\x14\x11\x14\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\x1e\xff\xc0\x00\x11\x08\x00\x40\x00\x40\x03\x01\x22\x00\x02\x11\x01\x03\x11\x01\xff\xc4\x00\x1f\x00\x00\x01\x05\x01\x01\x01\x01\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\xff\xc4\x00\xb5\x10\x00\x02\x01\x03\x03\x02\x04\x03\x05\x05\x04\x04\x00\x00\x01\x7d\x01\x02\x03\x00\x04\x11\x05\x12\x21\x31\x41\x06\x13\x51\x61\x07\x22\x71\x14\x32\x81\x91\xa1\x08\x23\x42\xb1\xc1\x15\x52\xd1\xf0\x24\x33\x62\x72\x82\x09\x0a\x16\x17\x18\x19\x1a\x25\x26\x27\x28\x29\x2a\x34\x35\x36\x37\x38\x39\x3a\x43\x44\x45\x46\x47\x48\x49\x4a\x53\x54\x55\x56\x57\x58\x59\x5a\x63\x64\x65\x66\x67\x68\x69\x6a\x73\x74\x75\x76\x77\x78\x79\x7a\x83\x84\x85\x86\x87\x88\x89\x8a\x92\x93\x94\x95\x96\x97\x98\x99\x9a\xa2\xa3\xa4\xa5\xa6\xa7\xa8\xa9\xaa\xb2\xb3\xb4\xb5\xb6\xb7\xb8\xb9\xba\xc2\xc3\xc4\xc5\xc6\xc7\xc8\xc9\xca\xd2\xd3\xd4\xd5\xd6\xd7\xd8\xd9\xda\xe1\xe2\xe3\xe4\xe5\xe6\xe7\xe8\xe9\xea\xf1\xf2\xf3\xf4\xf5\xf6\xf7\xf8\xf9\xfa\xff\xc4\x00\x1f\x01\x00\x03\x01\x01\x01\x01\x01\x01\x01\x01\x01\x00\x00\x00\x00\x00\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\xff\xc4\x00\xb5\x11\x00\x02\x01\x02\x04\x04\x03\x04\x07\x05\x04\x04\x00\x01\x02\x77\x00\x01\x02\x03\x11\x04\x05\x21\x31\x06\x12\x41\x51\x07\x61\x71\x13\x22\x32\x81\x08\x14\x42\x91\xa1\xb1\xc1\x09\x23\x33\x52\xf0\x15\x62\x72\xd1\x0a\x16\x24\x34\xe1\x25\xf1\x17\x18\x19\x1a\x26\x27\x28\x29\x2a\x35\x36\x37\x38\x39\x3a\x43\x44\x45\x46\x47\x48\x49\x4a\x53\x54\x55\x56\x57\x58\x59\x5a\x63\x64\x65\x66\x67\x68\x69\x6a\x73\x74\x75\x76\x77\x78\x79\x7a\x82\x83\x84\x85\x86\x87\x88\x89\x8a\x92\x93\x94\x95\x96\x97\x98\x99\x9a\xa2\xa3\xa4\xa5\xa6\xa7\xa8\xa9\xaa\xb2\xb3\xb4\xb5\xb6\xb7\xb8\xb9\xba\xc2\xc3\xc4\xc5\xc6\xc7\xc8\xc9\xca\xd2\xd3\xd4\xd5\xd6\xd7\xd8\xd9\xda\xe2\xe3\xe4\xe5\xe6\xe7\xe8\xe9\xea\xf2\xf3\xf4\xf5\xf6\xf7\xf8\xf9\xfa\xff\xda\x00\x0c\x03\x01\x00\x02\x11\x03\x11\x00\x3f\x00\xe1\xe8\xa2\x8a\xfb\x63\xe3\xc2\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x02\x8a\x28\xa0\x0f\xff\xd9";

fn source_image(root: &Path) -> PathBuf {
    let image = root.join("cover.jpg");
    let bytes = SOURCE_JPEG.to_vec();
    fs::write(&image, bytes).unwrap();
    image
}

fn request(root: &Path, library: &Path, db: &Path, ffmpeg: &Path, audio: &Path, image: &Path, output: &str) -> CoverLibraryRequest {
    serde_json::from_value(json!({
        "schema":"mixtape.cover-library-write-request.v1",
        "owned_workdir":root,
        "library":library,
        "mode":"owned_rehearsal",
        "database_sha256":sha(db).unwrap(),
        "output":root.join(output),
        "ffmpeg":ffmpeg,
        "ffmpeg_sha256":sha(ffmpeg).unwrap(),
        "changes":[{
            "id":"42","uuid":"u-42",
            "audio":audio,"audio_sha256":sha(audio).unwrap(),
            "source_image":image,"source_image_sha256":sha(image).unwrap()
        }]
    }))
    .unwrap()
}

#[test]
fn owned_copy_rehearsal_writes_three_artwork_files_and_reads_back_image_path() {
    let Some(ffmpeg) = ffmpeg() else { return };
    let root = owned_copy("write");
    let audio = root.join("track.wav");
    fs::write(&audio, b"rehearsal audio fixture bytes").unwrap();
    let (library, db) = owned_library(&root, &audio);
    let image = source_image(&root);
    let configured_before = configured::configured_database().ok();

    let q = request(&root, &library, &db, &ffmpeg, &audio, &image, "out");
    let result = write(q).unwrap();

    assert_eq!(result["status"], "completed_cover_library_write_UI_pending");
    assert_eq!(result["original_library_write"], false);
    assert_eq!(result["audio_write"], false);
    // Three rekordbox artwork sizes, in the library rule's directory.
    let dir = library.join("share").join("PIONEER").join("Artwork").join("u-4").join("2");
    for name in ["artwork.jpg", "artwork_m.jpg", "artwork_s.jpg"] {
        assert!(dir.join(name).is_file(), "{name} must exist");
    }
    let assets = result["updates"][0]["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 3);
    // independent reopen: the ImagePath read back equals what was written
    let actual = {
        let c = open(&db, false).unwrap();
        c.query_row(
            "SELECT ImagePath FROM djmdContent WHERE ID='42'",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    assert_eq!(actual, "/PIONEER/Artwork/u-4/2/artwork.jpg");
    assert_eq!(result["readback"][0]["ImagePath"], json!(actual));
    // protected fields untouched
    let (title, rating, commnt) = {
        let c = open(&db, false).unwrap();
        c.query_row(
            "SELECT Title,Rating,Commnt FROM djmdContent WHERE ID='42'",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)),
        )
        .unwrap()
    };
    assert_eq!((title.as_str(), rating, commnt.as_str()), ("Rehearsal Track", 4, "keep me"));
    // the configured (real) library was not part of this operation
    if let Some(still) = configured::configured_database().ok() {
        assert_eq!(Some(still), configured_before);
    }
    // running it again is refused loudly instead of overwriting the artwork
    let q = request(&root, &library, &db, &ffmpeg, &audio, &image, "out2");
    let again = write(q).unwrap_err().to_string();
    assert!(
        again == "cover_library_target_no_longer_missing" || again == "cover_library_artwork_would_overwrite",
        "{again}"
    );
}

#[test]
fn cancel_marker_stops_before_the_database_transaction() {
    let Some(ffmpeg) = ffmpeg() else { return };
    let root = owned_copy("cancel");
    let audio = root.join("track.wav");
    fs::write(&audio, b"rehearsal audio fixture bytes").unwrap();
    let (library, db) = owned_library(&root, &audio);
    let image = source_image(&root);
    let before = sha(&db).unwrap();
    // The marker lives in its own owned directory; `output` must stay new.
    fs::create_dir_all(root.join("标记")).unwrap();
    let cancel = root.join("标记").join("cancel.json");
    fs::write(&cancel, b"{\"cancel_requested\":true}").unwrap();

    let mut q = request(&root, &library, &db, &ffmpeg, &audio, &image, "out");
    q.cancel_marker = Some(cancel);
    let result = write(q).unwrap();
    assert_eq!(result["status"], "cancelled_before_write");
    assert_eq!(result["updates"].as_array().unwrap().len(), 0);
    assert_eq!(sha(&db).unwrap(), before, "a stop must not change the database");
    let c = open(&db, false).unwrap();
    let path: Option<String> = c
        .query_row("SELECT ImagePath FROM djmdContent WHERE ID='42'", [], |r| r.get(0))
        .unwrap();
    assert!(path.is_none());
}
