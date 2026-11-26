use crate::*;
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineageEntry {
    pub source_path: String,
    pub target_path: String,
    pub receipt_path: String,
    pub expected_receipt_sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineageRequest {
    pub schema: String,
    pub source_roots: Vec<String>,
    pub target_roots: Vec<String>,
    pub entries: Vec<LineageEntry>,
    pub max_file_bytes: u64,
    pub cancel_file: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversionReceipt {
    pub schema: String,
    pub source_path: String,
    pub target_path: String,
    pub source_sha256: String,
    pub target_sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FullLineageEvidence {
    pub source_path: String,
    pub target_path: String,
    pub source_identity: String,
    pub target_identity: String,
    pub source_prefix_sha256: String,
    pub source_sha256: String,
    pub target_sha256: String,
    pub source_len: u64,
    pub target_len: u64,
    pub source_bytes_hashed: u64,
    pub target_bytes_hashed: u64,
    pub receipt_path: String,
    pub receipt_sha256: String,
    pub receipt_source_path: String,
    pub receipt_target_path: String,
    pub verification_method: String,
    pub hash_scope: String,
}
/// No Deserialize and no public fields: snapshot JSON cannot invent verified proof.
#[derive(Clone, Debug)]
pub struct VerifiedFullLineage {
    pub(crate) evidence: FullLineageEvidence,
}
impl VerifiedFullLineage {
    pub fn evidence(&self) -> &FullLineageEvidence {
        &self.evidence
    }
}
use crate::source_index::{file_identity, local_absolute, read_lease};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
fn canonical(p: &str) -> Result<PathBuf, String> {
    let p = local_absolute(Path::new(p))?;
    fs::canonicalize(p).map_err(|_| "path_io".into())
}
fn roots(rs: &[String]) -> Result<Vec<PathBuf>, String> {
    if rs.is_empty() || rs.len() > 32 {
        return Err("explicit_roots_required".into());
    }
    rs.iter().map(|r| canonical(r)).collect()
}
fn inside(p: &str, rs: &[PathBuf]) -> Result<(), String> {
    let p = canonical(p)?;
    if !rs.iter().any(|r| p.starts_with(r)) {
        return Err("outside_explicit_roots".into());
    }
    Ok(())
}
fn cancelled(c: &Option<PathBuf>) -> bool {
    c.as_ref().is_some_and(|p| p.exists())
}
struct Fingerprint {
    sha: String,
    identity: String,
    len: u64,
}
fn fingerprint(
    p: &str,
    max: u64,
    cancel: &Option<PathBuf>,
    source_prefix: Option<&str>,
) -> Result<Fingerprint, String> {
    if cancelled(cancel) {
        return Err("cancelled".into());
    }
    let mut f = read_lease(Path::new(p))?;
    let before = f.metadata().map_err(|_| "file_io")?;
    let id = file_identity(&f)?;
    if !before.is_file() || before.len() > max {
        return Err("file_size_or_type_rejected".into());
    }
    if let Some(prefix) = source_prefix {
        let facts = crate::inspect_ncm(&mut f, before.len())?;
        if facts.prefix_sha256 != prefix {
            return Err("source_prefix_conflict".into());
        }
    }
    f.seek(SeekFrom::Start(0)).map_err(|_| "file_io")?;
    let mut h = Sha256::new();
    let mut buffer = [0u8; 65536];
    let mut count = 0u64;
    let mut signature = vec![];
    loop {
        if cancelled(cancel) {
            return Err("cancelled".into());
        }
        let n = f.read(&mut buffer).map_err(|_| "file_io")?;
        if n == 0 {
            break;
        }
        if count == 0 {
            signature.extend_from_slice(&buffer[..n.min(16)]);
        }
        count += n as u64;
        if count > max {
            return Err("file_size_or_type_rejected".into());
        }
        h.update(&buffer[..n]);
    }
    if source_prefix.is_none() {
        let audio = (signature.starts_with(b"RIFF") && signature.get(8..12) == Some(b"WAVE"))
            || signature.starts_with(b"fLaC")
            || signature.starts_with(b"ID3")
            || (signature.len() >= 2 && signature[0] == 255 && signature[1] & 0xe0 == 0xe0)
            || (signature.starts_with(b"FORM")
                && matches!(signature.get(8..12), Some(b"AIFF" | b"AIFC")))
            || signature.get(4..8) == Some(b"ftyp");
        if !audio {
            return Err("target_audio_format_unsupported".into());
        }
    }
    let after = f.metadata().map_err(|_| "file_io")?;
    if count != before.len()
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
        || file_identity(&f)? != id
    {
        return Err("changed_file".into());
    }
    Ok(Fingerprint {
        sha: format!("{:x}", h.finalize()),
        identity: id,
        len: count,
    })
}
fn receipt(path: &str, expected: &str) -> Result<ConversionReceipt, String> {
    if !crate::plan::is_hash(expected) {
        return Err("receipt_sha_conflict".into());
    }
    let f = read_lease(Path::new(path))?;
    let mut b = vec![];
    f.take(1024 * 1024 + 1)
        .read_to_end(&mut b)
        .map_err(|_| "receipt_io")?;
    if b.len() > 1024 * 1024 {
        return Err("receipt_size_limit".into());
    }
    if crate::ncm::sha256(&b) != expected {
        return Err("receipt_sha_conflict".into());
    }
    let r: ConversionReceipt =
        serde_json::from_slice(&b).map_err(|_| "receipt_schema_unsupported")?;
    if r.schema != "mixtape.conversion-lineage.v1"
        || !crate::plan::is_hash(&r.source_sha256)
        || !crate::plan::is_hash(&r.target_sha256)
    {
        return Err("receipt_schema_unsupported".into());
    }
    Ok(r)
}
pub fn verify_full_lineage(
    sources: &[SourceFacts],
    tracks: &[ExistingTrack],
    q: &LineageRequest,
) -> Result<Vec<VerifiedFullLineage>, String> {
    if q.schema != "mixtape.lineage-verification-request.v1"
        || q.entries.len() > 256
        || q.max_file_bytes == 0
        || q.max_file_bytes > 8 * 1024 * 1024 * 1024
    {
        return Err("lineage_request_unsupported".into());
    }
    let sr = roots(&q.source_roots)?;
    let tr = roots(&q.target_roots)?;
    let cancel = q
        .cancel_file
        .as_ref()
        .map(|c| local_absolute(Path::new(c)))
        .transpose()?;
    let mut proof = vec![];
    for entry in &q.entries {
        if cancelled(&cancel) {
            return Err("cancelled".into());
        }
        inside(&entry.source_path, &sr)?;
        inside(&entry.target_path, &tr)?;
        let source_path = canonical(&entry.source_path)?;
        let target_path = canonical(&entry.target_path)?;
        let source = sources
            .iter()
            .find(|s| {
                s.source_path
                    .as_ref()
                    .is_some_and(|p| canonical(p).ok().as_ref() == Some(&source_path))
            })
            .ok_or("source_not_in_scan")?;
        let target = tracks
            .iter()
            .find(|t| canonical(&t.path).ok().as_ref() == Some(&target_path) && t.service_id == 0)
            .ok_or("target_not_in_local_snapshot")?;
        let r = receipt(&entry.receipt_path, &entry.expected_receipt_sha256)?;
        let s = fingerprint(
            &entry.source_path,
            q.max_file_bytes,
            &cancel,
            Some(&source.prefix_sha256),
        )?;
        if source.source_identity.as_ref() != Some(&s.identity) || source.source_len != s.len {
            return Err("source_identity_conflict".into());
        }
        if s.sha != r.source_sha256 {
            return Err("source_full_sha_conflict".into());
        }
        let t = fingerprint(&entry.target_path, q.max_file_bytes, &cancel, None)?;
        if t.sha != r.target_sha256 || target.file_sha256.as_ref().is_some_and(|h| h != &t.sha) {
            return Err("target_full_sha_conflict".into());
        }
        if target
            .file_identity
            .as_ref()
            .is_some_and(|i| i != &t.identity)
        {
            return Err("target_identity_conflict".into());
        }
        proof.push(VerifiedFullLineage {
            evidence: FullLineageEvidence {
                source_path: source.source_path.clone().unwrap(),
                target_path: target.path.clone(),
                source_identity: s.identity,
                target_identity: t.identity,
                source_prefix_sha256: source.prefix_sha256.clone(),
                source_sha256: s.sha,
                target_sha256: t.sha,
                source_len: s.len,
                target_len: t.len,
                source_bytes_hashed: s.len,
                target_bytes_hashed: t.len,
                receipt_path: entry.receipt_path.clone(),
                receipt_sha256: entry.expected_receipt_sha256.clone(),
                receipt_source_path: r.source_path,
                receipt_target_path: r.target_path,
                verification_method: "read_lease_sha256_64k_no_decryption".into(),
                hash_scope: "full_source_and_target_file".into(),
            },
        });
    }
    Ok(proof)
}
/// Persisted evidence is re-read, not accepted as an authorization token.
pub fn revalidate_full_lineage(e: &FullLineageEvidence) -> Result<(), String> {
    let r = receipt(&e.receipt_path, &e.receipt_sha256)?;
    let s = fingerprint(
        &e.source_path,
        e.source_len,
        &None,
        Some(&e.source_prefix_sha256),
    )?;
    let t = fingerprint(&e.target_path, e.target_len, &None, None)?;
    if e.hash_scope != "full_source_and_target_file"
        || e.source_bytes_hashed != e.source_len
        || e.target_bytes_hashed != e.target_len
        || r.source_sha256 != s.sha
        || s.sha != e.source_sha256
        || r.target_sha256 != t.sha
        || t.sha != e.target_sha256
        || s.identity != e.source_identity
        || t.identity != e.target_identity
        || s.len != e.source_len
        || t.len != e.target_len
    {
        return Err("full_lineage_conflict".into());
    }
    Ok(())
}
