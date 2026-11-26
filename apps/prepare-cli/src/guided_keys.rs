//! Only explicitly supplied local files; keep read leases through the operation.
use super::*;
pub(super) struct Keys {
    file: Option<ReadOnlyFile>,
    database: Option<ReadOnlyFile>,
}
impl Keys {
    pub(super) fn open(a: &Args) -> Result<Self> {
        let open = |flag: &str, limit| -> Result<Option<ReadOnlyFile>> {
            a.opt(flag)
                .map(|p| {
                    let pin = ReadOnlyFile::open(Path::new(p))?;
                    require(
                        pin.fact()["bytes"].as_u64().unwrap_or(u64::MAX) <= limit,
                        "provided_key_size_limit",
                    )?;
                    Ok(pin)
                })
                .transpose()
        };
        Ok(Self {
            file: open("--key-file", 32768)?,
            database: open("--key-database", 128 * 1024 * 1024)?,
        })
    }
    pub(super) fn file_path(&self) -> Option<PathBuf> {
        self.file
            .as_ref()
            .and_then(|p| p.fact()["path"].as_str().map(PathBuf::from))
    }
    pub(super) fn database_path(&self) -> Option<PathBuf> {
        self.database
            .as_ref()
            .and_then(|p| p.fact()["path"].as_str().map(PathBuf::from))
    }
    pub(super) fn facts(&self) -> Value {
        json!({"key_file":self.file.as_ref().map(|p|p.fact()),"key_database":self.database.as_ref().map(|p|p.fact())})
    }
    pub(super) fn bind_documents(&self, q: &mut Value) {
        for (name, pin) in [
            ("key_file", self.file.as_ref()),
            ("key_database", self.database.as_ref()),
        ] {
            if let Some(p) = pin {
                let f = p.fact();
                q[name] = json!({"path":f["path"],"sha256":f["sha256"]});
            }
        }
    }
    pub(super) fn check(&self) -> Result<()> {
        for p in self.file.iter().chain(self.database.iter()) {
            p.check()?;
        }
        Ok(())
    }
}
