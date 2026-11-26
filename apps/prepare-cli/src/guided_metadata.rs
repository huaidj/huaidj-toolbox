//! Read an already SHA-bound JSON artifact after a storage relocation. This
//! grants no media, tool, output or database-write permission. General readers
//! retain their no-reparse policy; callers must validate the document contract.
use super::*;

fn canonical_local(path: &Path) -> Result<PathBuf> {
    let p = fs::canonicalize(path).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let p = {
        let s = p.to_str().ok_or("metadata_path_encoding")?;
        PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(s))
    };
    huaidj_conversion_outcome::validate_local_path(&p)?;
    Ok(p)
}

pub(super) fn pinned(r: &Value) -> Result<(Value, PathBuf)> {
    let logical = Path::new(text(r, "path")?);
    let expected = text(r, "sha256")?;
    require(logical.is_absolute()
        && !logical.to_string_lossy().starts_with(r"\\")
        && !logical.components().any(|c| matches!(c, std::path::Component::ParentDir))
        && logical.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"))
        && expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
        "pinned_metadata_reference_required")?;
    let (pin, physical, relocated) = match ReadOnlyFile::open(logical) {
        Ok(pin) => (pin, logical.to_path_buf(), false),
        Err(e) if matches!(e.as_str(), "reparse_point_rejected" | "reparse_directory" | "symlink_rejected") => {
            let physical = canonical_local(logical)?;
            let pin = ReadOnlyFile::open(&physical)?;
            (pin, physical, true)
        }
        Err(e) => return Err(e),
    };
    require(pin.fact()["sha256"].as_str() == Some(&expected.to_ascii_lowercase()),
        "pinned_metadata_document_changed")?;
    let v: Value = serde_json::from_slice(&pin.raw_limit(32 * 1024 * 1024)?).map_err(|e| e.to_string())?;
    require(v.is_object(), "pinned_metadata_object_required")?;
    pin.check()?;
    if relocated {
        require(canonical_local(logical)? == physical, "pinned_metadata_alias_changed")?;
    }
    Ok((v, physical))
}

#[cfg(test)] mod tests {
    use super::*;
    #[test] fn pinned_json_checks_hash_and_never_grants_audio_or_unpinned_reads() {
        let root = std::env::temp_dir().join(format!("pinned-metadata-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();
        let file = root.join("record.json"); fs::write(&file, b"{\"schema\":\"fixture\"}").unwrap();
        let r = json!({"path":file,"sha256":sha(&file).unwrap()});
        assert_eq!(pinned(&r).unwrap().0["schema"], "fixture");
        assert!(pinned(&json!({"path":file})).is_err());
        let audio = root.join("source.wav");fs::write(&audio, b"{}").unwrap();
        assert_eq!(pinned(&json!({"path":audio,"sha256":sha(&audio).unwrap()})).unwrap_err(), "pinned_metadata_reference_required");
        fs::write(&file, b"{}").unwrap();
        assert_eq!(pinned(&r).unwrap_err(), "pinned_metadata_document_changed");
    }
    #[cfg(windows)]
    #[test] fn relocated_json_reopens_exact_bytes_but_default_reader_stays_strict() {
        let root = std::env::temp_dir().join(format!("relocated-metadata-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let physical = root.join("physical");fs::create_dir(&physical).unwrap();
        let file = physical.join("record.json");fs::write(&file, b"{\"schema\":\"fixture\"}").unwrap();
        let alias = root.join("alias");
        let status = huaidj_conversion_core::subprocess::background("cmd.exe").args(["/d", "/c", "mklink", "/J"]).arg(&alias).arg(&physical).output().unwrap();
        assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
        let logical = alias.join("record.json");let r=json!({"path":logical,"sha256":sha(&file).unwrap()});
        assert!(ReadOnlyFile::open(&logical).is_err());
        let (v, path)=pinned(&r).unwrap();assert_eq!(v["schema"],"fixture");assert_eq!(path,file);
        fs::write(&file,b"{}").unwrap();assert_eq!(pinned(&r).unwrap_err(),"pinned_metadata_document_changed");
        assert!(ReadOnlyFile::open(&logical).is_err());
        let hard = physical.join("hard.json");fs::hard_link(&file,&hard).unwrap();
        assert!(pinned(&json!({"path":hard,"sha256":huaidj_batch_workflow::hash(b"{}")})).is_err());
    }
}
