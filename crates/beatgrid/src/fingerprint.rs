//! 只读自证：对分析目录做文件指纹清单（大小 + mtime + 可选 sha256），
//! 在"读取一遍分析库 + 跑对比"前后各取一次，diff 为空即可证明没改动任何文件。

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

/// 指纹清单 schema。
pub const MANIFEST_SCHEMA: &str = "mixtape.beatgrid.readonly-manifest.v1";

/// 单个文件的指纹。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileFingerprint {
    pub rel_path: String,
    pub byte_len: u64,
    /// mtime（Unix 纪元起的纳秒；Windows 上由 SystemTime 折算）。
    pub mtime_unix_ns: i128,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sha256: Option<String>,
}

/// 整棵树的清单。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: String,
    pub root: String,
    pub generated_at_unix_ms: u128,
    pub file_count: usize,
    pub total_bytes: u64,
    pub hashes: bool,
    pub entries: Vec<FileFingerprint>,
}

/// 两份清单的差异。
#[derive(Debug, Clone, Serialize)]
pub struct ManifestDiff {
    pub identical: bool,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<ChangedFile>,
    pub before_count: usize,
    pub after_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChangedFile {
    pub rel_path: String,
    pub before: FileFingerprint,
    pub after: FileFingerprint,
}

/// 遍历目录生成清单（`with_hash` 决定是否计算 sha256）。
pub fn build_manifest(root: &Path, with_hash: bool) -> Result<Manifest> {
    if !root.is_dir() {
        bail!("清单根目录不存在: {}", root.display());
    }
    let mut entries = Vec::new();
    let mut total_bytes = 0u64;
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut children: Vec<PathBuf> = fs::read_dir(&dir)
            .with_context(|| format!("read_dir {}", dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        children.sort();
        for p in children {
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file() {
                let meta = fs::metadata(&p).with_context(|| format!("metadata {}", p.display()))?;
                let mtime_unix_ns = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos() as i128)
                    .unwrap_or(0);
                let sha256 = if with_hash {
                    Some(sha256_file(&p)?)
                } else {
                    None
                };
                total_bytes += meta.len();
                entries.push(FileFingerprint {
                    rel_path: rel_to(root, &p),
                    byte_len: meta.len(),
                    mtime_unix_ns,
                    sha256,
                });
            }
        }
    }
    entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    Ok(Manifest {
        schema: MANIFEST_SCHEMA.to_string(),
        root: root.to_string_lossy().replace('\\', "/"),
        generated_at_unix_ms: now,
        file_count: entries.len(),
        total_bytes,
        hashes: with_hash,
        entries,
    })
}

/// 比较两份清单。
pub fn diff_manifests(before: &Manifest, after: &Manifest) -> ManifestDiff {
    use std::collections::BTreeMap;
    let b: BTreeMap<&str, &FileFingerprint> =
        before.entries.iter().map(|e| (e.rel_path.as_str(), e)).collect();
    let a: BTreeMap<&str, &FileFingerprint> =
        after.entries.iter().map(|e| (e.rel_path.as_str(), e)).collect();

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    for (k, av) in &a {
        match b.get(k) {
            None => added.push((*k).to_string()),
            Some(bv) => {
                if av.byte_len != bv.byte_len
                    || av.mtime_unix_ns != bv.mtime_unix_ns
                    || (av.sha256.is_some() && bv.sha256.is_some() && av.sha256 != bv.sha256)
                {
                    changed.push(ChangedFile {
                        rel_path: (*k).to_string(),
                        before: (*bv).clone(),
                        after: (*av).clone(),
                    });
                }
            }
        }
    }
    for k in b.keys() {
        if !a.contains_key(k) {
            removed.push((*k).to_string());
        }
    }
    added.sort();
    removed.sort();
    changed.sort_by(|x, y| x.rel_path.cmp(&y.rel_path));
    ManifestDiff {
        identical: added.is_empty() && removed.is_empty() && changed.is_empty(),
        added,
        removed,
        changed,
        before_count: before.entries.len(),
        after_count: after.entries.len(),
    }
}

fn rel_to(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

fn sha256_file(p: &Path) -> Result<String> {
    let mut f = fs::File::open(p).with_context(|| format!("open {}", p.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        use std::io::Read;
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}
