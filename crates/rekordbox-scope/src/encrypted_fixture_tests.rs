// SPDX-License-Identifier: GPL-3.0-or-later
//! Real SQLCipher interop fixture, with no key or music printed to the test log.
use super::*;
#[test]
fn encrypted_reader_preserves_tables_and_source_bytes() {
    let root=std::env::temp_dir().join(format!("huaidj-encrypted-reader-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    #[cfg(windows)] assert!(root.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"),"test data must be on the data drive");
    fs::create_dir(&root).unwrap();
    let source=root.join("plain.db");
    if let Some(p)=std::env::var_os("MIXTAPE_CURATOR_PLAIN_FIXTURE") {
        let p=PathBuf::from(p);
        assert!(p.is_absolute());
        #[cfg(windows)] assert!(p.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
        fs::copy(&p,&source).unwrap();
    } else {
        let c=Connection::open(&source).unwrap();
        c.execute_batch("CREATE TABLE fixture (id TEXT PRIMARY KEY, note TEXT);INSERT INTO fixture VALUES ('1','preserve');").unwrap();
    }
    let target=std::env::var_os("MIXTAPE_CURATOR_CIPHER_FIXTURE").map(PathBuf::from).unwrap_or_else(||root.join("cipher.db"));
    assert!(target.is_absolute()&&!target.exists()&&target.parent().unwrap().is_dir());
    #[cfg(windows)] assert!(target.to_string_lossy().to_ascii_uppercase().starts_with("F:\\"));
    let before=sha(&source).unwrap();
    let c=Connection::open(&source).unwrap();
    let expected=fingerprint(&c,&BTreeSet::new()).unwrap();
    c.execute("ATTACH DATABASE ?1 AS encrypted KEY ?2",rusqlite::params![target.to_string_lossy(),format_key().unwrap()]).unwrap();
    c.query_row("SELECT sqlcipher_export('encrypted')",[],|_|Ok(())).unwrap();
    c.execute_batch("DETACH DATABASE encrypted;").unwrap();drop(c);
    assert_eq!(sha(&source).unwrap(),before);
    assert_ne!(&fs::read(&target).unwrap()[..16],b"SQLite format 3\0");
    let pin=ReadOnlyFile::open(&target).unwrap();
    let actual=open(&target,false).unwrap();
    assert_eq!(fingerprint(&actual,&BTreeSet::new()).unwrap(),expected);
    pin.check().unwrap();
    // Keep a caller-selected interoperability fixture for independent CLI tests.
    // The anonymous unit-test output remains in the task's disposable TEMP.
}
