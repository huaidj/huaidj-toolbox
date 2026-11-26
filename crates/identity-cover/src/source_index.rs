//! Explicit file manifest scanning; never recursively discover arbitrary roots.
use crate::SourceFacts;
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceEntry {
    pub path: String,
    pub expected_prefix_sha256: Option<String>,
    pub expected_file_identity: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanRequest {
    pub schema: String,
    pub roots: Vec<String>,
    pub files: Vec<SourceEntry>,
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub page_size: usize,
    pub cancel_file: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rejection {
    pub path: String,
    pub status: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanResult {
    pub schema: String,
    pub scan_sha256: String,
    pub scope_count: usize,
    pub processed_count: usize,
    pub complete: bool,
    pub sources: Vec<SourceFacts>,
    pub rejected: Vec<Rejection>,
    pub page_size: usize,
    pub pages_processed: usize,
    pub changed_count: usize,
    pub network: String,
}
use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
};
pub fn no_links(path: &Path) -> Result<(), String> {
    for p in path.ancestors() {
        if p.exists() {
            let m = fs::symlink_metadata(p).map_err(|_| "path_io")?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if m.file_attributes() & 0x400 != 0 {
                    return Err("reparse_point_rejected".into());
                }
            }
            if m.file_type().is_symlink() {
                return Err("symlink_rejected".into());
            }
        }
    }
    Ok(())
}
pub fn local_absolute(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute()
        || path.to_string_lossy().starts_with("\\\\")
        || path
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
    {
        return Err("local_absolute_path_required".into());
    }
    no_links(path)?;
    Ok(path.to_path_buf())
}
pub fn read_lease(path: &Path) -> Result<File, String> {
    local_absolute(path)?;
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(1);
    }
    o.open(path).map_err(|_| "source_io".into())
}
pub fn file_identity(f: &File) -> Result<String, String> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        #[derive(Default)]
        struct Info {
            attrs: u32,
            creation: [u32; 2],
            access: [u32; 2],
            write: [u32; 2],
            volume: u32,
            size_high: u32,
            size_low: u32,
            links: u32,
            index_high: u32,
            index_low: u32,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetFileInformationByHandle(h: *mut std::ffi::c_void, i: *mut Info) -> i32;
        }
        let mut i = Info::default();
        if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut i) } == 0 {
            return Err("file_identity_io".into());
        }
        Ok(format!(
            "{:08x}:{:08x}{:08x}",
            i.volume, i.index_high, i.index_low
        ))
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        let m = f.metadata().map_err(|_| "metadata_io")?;
        Ok(format!("{}:{}", m.dev(), m.ino()))
    }
}
pub fn inspect_path(path: &Path, max: u64) -> Result<SourceFacts, String> {
    let mut f = read_lease(path)?;
    let before = f.metadata().map_err(|_| "metadata_io")?;
    if !before.is_file() || before.len() > max {
        return Err("file_size_or_type_rejected".into());
    }
    let identity = file_identity(&f)?;
    let mut facts = crate::inspect_ncm(&mut f, before.len())?;
    let after = f.metadata().map_err(|_| "metadata_io")?;
    if before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
        || file_identity(&f)? != identity
    {
        return Err("changed_source".into());
    }
    facts.source_path = Some(
        fs::canonicalize(path)
            .map_err(|_| "canonical_io")?
            .to_string_lossy()
            .trim_start_matches("\\\\?\\")
            .to_owned(),
    );
    facts.source_identity = Some(identity);
    Ok(facts)
}
pub fn seal_scan(s: &mut ScanResult) {
    s.scan_sha256.clear();
    s.scan_sha256 = crate::ncm::sha256(&serde_json::to_vec(s).unwrap());
}
pub fn verify_scan(s: &ScanResult) -> Result<(), String> {
    let mut check = s.clone();
    seal_scan(&mut check);
    if s.schema != "mixtape.recover-scan.v1"
        || check.scan_sha256 != s.scan_sha256
        || s.processed_count != s.sources.len() + s.rejected.len()
        || s.processed_count > s.scope_count
        || s.complete != (s.processed_count == s.scope_count)
        || s.network != "not_run"
        || s.changed_count != 0
    {
        return Err("scan_contract_conflict".into());
    }
    for f in &s.sources {
        if f.cover_sha256
            .as_ref()
            .is_some_and(|h| *h != crate::ncm::sha256(&f.cover_bytes))
        {
            return Err("scan_cover_conflict".into());
        }
    }
    Ok(())
}
pub fn verify_sources(s: &[SourceFacts]) -> Result<(), String> {
    for f in s {
        let path = f.source_path.as_ref().ok_or("source_path_required")?;
        if f.source_len > 8 * 1024 * 1024 * 1024 {
            return Err("source_limit".into());
        }
        let current = inspect_path(Path::new(path), f.source_len)?;
        // Compare every parser-produced fact, not only caller-resealable hashes.
        if current != *f {
            return Err("changed_source".into());
        }
    }
    Ok(())
}
pub fn read_json<T: serde::de::DeserializeOwned>(p: &Path) -> Result<T, String> {
    let f = read_lease(p)?;
    if f.metadata().map_err(|_| "json_io")?.len() > 256 * 1024 * 1024 {
        return Err("json_size_limit".into());
    }
    let mut b = vec![];
    f.take(256 * 1024 * 1024 + 1)
        .read_to_end(&mut b)
        .map_err(|_| "json_io")?;
    serde_json::from_slice(&b).map_err(|_| "invalid_schema_or_json".into())
}
pub fn scan(q: &ScanRequest) -> Result<ScanResult, String> {
    if q.schema != "mixtape.recover-request.v1"
        || q.max_files == 0
        || q.max_files > 10000
        || q.files.len() > q.max_files
        || q.roots.is_empty()
        || q.roots.len() > 32
        || q.page_size == 0
        || q.page_size > 1000
        || q.max_file_bytes == 0
        || q.max_file_bytes > 8 * 1024 * 1024 * 1024
    {
        return Err("request_limits_or_schema".into());
    }
    let roots = q
        .roots
        .iter()
        .map(|r| {
            local_absolute(Path::new(r))
                .and_then(|p| fs::canonicalize(p).map_err(|_| "root_io".into()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let cancel = q
        .cancel_file
        .as_ref()
        .map(|p| local_absolute(Path::new(p)))
        .transpose()?;
    let mut s = ScanResult {
        schema: "mixtape.recover-scan.v1".into(),
        scan_sha256: String::new(),
        scope_count: q.files.len(),
        processed_count: 0,
        complete: false,
        sources: vec![],
        rejected: vec![],
        page_size: q.page_size,
        pages_processed: 0,
        changed_count: 0,
        network: "not_run".into(),
    };
    let mut total_cover = 0usize;
    'pages: for page in q.files.chunks(q.page_size) {
        if cancel.as_ref().is_some_and(|p| p.exists()) {
            break;
        }
        let mut page_seen = false;
        for e in page {
            if cancel.as_ref().is_some_and(|p| p.exists()) {
                break 'pages;
            }
            page_seen = true;
            let result = (|| {
                let p = local_absolute(Path::new(&e.path))?;
                // Lexical root check before open also classifies missing out-of-scope inputs.
                let canonical = fs::canonicalize(&p).unwrap_or(p.clone());
                if !roots.iter().any(|root| canonical.starts_with(root)) {
                    return Err("outside_explicit_roots".into());
                }
                let f = inspect_path(&p, q.max_file_bytes)?;
                if e.expected_prefix_sha256
                    .as_ref()
                    .is_some_and(|h| h != &f.prefix_sha256)
                    || e.expected_file_identity
                        .as_ref()
                        .is_some_and(|h| Some(h) != f.source_identity.as_ref())
                {
                    return Err("changed_source".into());
                }
                total_cover += f.cover_bytes.len();
                if total_cover > 128 * 1024 * 1024 {
                    return Err("aggregate_cover_limit".into());
                }
                Ok(f)
            })();
            match result {
                Ok(f) => s.sources.push(f),
                Err(status) => s.rejected.push(Rejection {
                    path: e.path.clone(),
                    status,
                }),
            }
            s.processed_count += 1;
        }
        if page_seen {
            s.pages_processed += 1;
        }
    }
    s.complete = s.processed_count == s.scope_count;
    seal_scan(&mut s);
    Ok(s)
}
