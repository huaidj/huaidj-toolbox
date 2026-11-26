//! Explicit local selection, no client search and no key bytes in UI or logs.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    File,
    Database,
}
pub(super) struct Key {
    kind: Kind,
    fact: Value,
}
impl Key {
    pub(super) fn open(kind: Kind, path: &Path) -> Result<Self> {
        let pin = ReadOnlyFile::open(path)?;
        let limit = match kind {
            Kind::File => 32768,
            Kind::Database => 128 * 1024 * 1024,
        };
        if pin.fact()["bytes"].as_u64().unwrap_or(u64::MAX) > limit {
            return Err("提供的密钥文件过大，请核对所选文件".into());
        }
        pin.check()?;
        Ok(Self {
            kind,
            fact: pin.fact(),
        })
    }
    pub(super) fn display(&self) -> Value {
        let name = Path::new(self.fact["path"].as_str().unwrap_or(""))
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        json!({"kind":self.kind,"name":name,"configured":true,"automatic_client_read":false})
    }
}
pub(super) fn args(key: Option<&Key>) -> Result<(Vec<String>, Vec<ReadOnlyFile>)> {
    let Some(key) = key else {
        return Ok((vec![], vec![]));
    };
    let path = Path::new(key.fact["path"].as_str().ok_or("密钥位置缺失")?);
    let pin = ReadOnlyFile::open(path)?;
    if pin.fact() != key.fact {
        return Err("歌曲密钥在选择后已变化，请重新选择；尚未处理音乐".into());
    }
    let flag = match key.kind {
        Kind::File => "--key-file",
        Kind::Database => "--key-database",
    };
    Ok((
        vec![flag.into(), path.to_string_lossy().into_owned()],
        vec![pin],
    ))
}
pub(super) fn facts(key: Option<&Key>) -> Value {
    let mut result = json!({"key_file":null,"key_database":null});
    if let Some(k) = key {
        let name = match k.kind {
            Kind::File => "key_file",
            Kind::Database => "key_database",
        };
        result[name] = k.fact.clone();
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_does_not_disclose_key_bytes_and_changed_content_is_refused() {
        let root = std::env::temp_dir().join(format!(
            "front-key-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let path = root.join("song.key");
        fs::write(&path, b"only-public-synthetic-test-value").unwrap();
        let key = Key::open(Kind::File, &path).unwrap();
        let view = key.display().to_string();
        assert!(!view.contains("only-public-synthetic"));
        assert!(!view.contains(&root.to_string_lossy().to_string()));
        assert_eq!(args(Some(&key)).unwrap().0[0], "--key-file");
        fs::write(&path, b"different public synthetic value").unwrap();
        assert!(args(Some(&key)).is_err());
        let database = Key::open(Kind::Database, &path).unwrap();
        assert_eq!(args(Some(&database)).unwrap().0[0], "--key-database");
        fs::write(&path, vec![b'x'; 32769]).unwrap();
        assert!(Key::open(Kind::File, &path).is_err());
    }
    #[test]
    fn key_actions_have_explicit_kind_and_do_not_accept_client_discovery() {
        for action in [
            r#"{"action":"set_key","kind":"client","path":"F:\\provided.key"}"#,
            r#"{"action":"set_key","kind":"file","path":"F:\\provided.key","find_client":true}"#,
        ] {
            assert!(serde_json::from_str::<Action>(action).is_err());
        }
        assert!(serde_json::from_str::<Action>(
            r#"{"action":"set_key","kind":"database","path":"F:\\copy.db"}"#
        )
        .is_ok());
        assert!(serde_json::from_str::<Action>(
            r#"{"action":"read_file_covers","selected":[0],"image":"F:\\wrong.png"}"#
        )
        .is_err());
    }
}
