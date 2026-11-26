//! Pure job-contract validation. This module never accesses the filesystem,
//! checks an artifact's actual bytes, authorizes a path, or executes a business job.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const REQUEST_SCHEMA: &str = "urn:mixtape:job-request:1";
pub const RESULT_SCHEMA: &str = "urn:mixtape:job-result:1";
pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;
pub const MAX_RESULT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    UnsupportedSchema,
    InvalidDocument,
    LimitExceeded,
    InvalidRequest,
    UnsafePath,
    StaleResult,
    InvalidResult,
    Io,
    Cancelled,
    Timeout,
    DependencyMissing,
    IntegrityFailure,
    Conflict,
    Unknown,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobError {
    pub code: ErrorCode,
    pub detail: String,
}
impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.detail)
    }
}
impl std::error::Error for JobError {}
fn fail(code: ErrorCode, detail: &str) -> JobError {
    JobError {
        code,
        detail: detail.into(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BuildIdentity {
    pub version: String,
    pub sha256: String,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InputSpec {
    pub input_id: String,
    pub path: String,
    pub expected_sha256: Option<String>,
    pub expected_size_bytes: Option<u64>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobRequestV1 {
    pub schema: String,
    pub run_id: String,
    pub capability_id: String,
    pub build: BuildIdentity,
    pub package: BuildIdentity,
    pub inputs: Vec<InputSpec>,
    pub output_root: String,
    /// Opaque engine-owned options. Parsing validates no capability-specific
    /// option semantics or authorization; the engine must validate before use.
    pub options: BTreeMap<String, Value>,
    pub cancel_signal: Option<String>,
}
#[derive(Debug)]
pub struct ValidatedRequest {
    request: JobRequestV1,
    request_sha256: String,
}
impl ValidatedRequest {
    pub fn request(&self) -> &JobRequestV1 {
        &self.request
    }
    pub fn request_sha256(&self) -> &str {
        &self.request_sha256
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Completed,
    Partial,
    Cancelled,
    Failed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Success,
    Failed,
    Cancelled,
    Unknown,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ItemResult {
    pub input_id: String,
    pub status: ItemStatus,
    pub observed_sha256: Option<String>,
    /// Descriptor observation only, never independently measured by this parser.
    pub observed_size_bytes: Option<u64>,
    pub error: Option<JobError>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactDescriptor {
    pub relative_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub source_input_ids: Vec<String>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobResultV1 {
    pub schema: String,
    pub run_id: String,
    pub capability_id: String,
    pub request_sha256: String,
    pub build: BuildIdentity,
    pub package: BuildIdentity,
    pub output_root: String,
    pub status: JobStatus,
    pub items: Vec<ItemResult>,
    pub artifacts: Vec<ArtifactDescriptor>,
    pub errors: Vec<JobError>,
}
fn hash_valid(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn id_valid(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}
fn version_valid(identity: &BuildIdentity) -> bool {
    !identity.version.trim().is_empty()
        && identity.version.len() <= 80
        && !identity.version.chars().any(char::is_control)
        && hash_valid(&identity.sha256)
}
fn path_segments_valid(value: &str) -> bool {
    if value.len() > 32768 || value.contains('\0') {
        return false;
    }
    value.split(['\\', '/']).all(|part| {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with(['.', ' '])
            || part
                .chars()
                .any(|c| c.is_control() || ":*?\"<>|".contains(c))
        {
            return false;
        }
        let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) && !stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2"
                        | "3"
                        | "4"
                        | "5"
                        | "6"
                        | "7"
                        | "8"
                        | "9"
                        | "\u{00b9}"
                        | "\u{00b2}"
                        | "\u{00b3}"
                )
            })
    })
}
fn absolute_path_valid(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() > 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && matches!(b[2], b'\\' | b'/')
        && path_segments_valid(&value[3..])
}
/// Lexical local-file restriction only; does not authorize or inspect a file.
pub fn validate_local_document_path(value: &str) -> Result<(), JobError> {
    if absolute_path_valid(value) {
        Ok(())
    } else {
        Err(fail(
            ErrorCode::UnsafePath,
            "request JSON must use an ordinary absolute local Windows path",
        ))
    }
}
fn relative_path_valid(value: &str) -> bool {
    !value.is_empty() && !value.starts_with(['\\', '/']) && path_segments_valid(value)
}
fn lexical_key(value: &str) -> String {
    value.replace('/', "\\").to_lowercase()
}
fn error_valid(error: &JobError) -> bool {
    !error.detail.trim().is_empty() && error.detail.len() <= 4096 && !error.detail.contains('\0')
}

pub fn parse_request(bytes: &[u8]) -> Result<ValidatedRequest, JobError> {
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(fail(ErrorCode::LimitExceeded, "request exceeds 1MiB"));
    }
    let request: JobRequestV1 = serde_json::from_slice(bytes).map_err(|_| {
        fail(
            ErrorCode::InvalidDocument,
            "malformed JSON or unsupported field/type",
        )
    })?;
    if request.schema != REQUEST_SCHEMA {
        return Err(fail(
            ErrorCode::UnsupportedSchema,
            "unsupported request schema",
        ));
    }
    if request.inputs.len() > 256 {
        return Err(fail(ErrorCode::LimitExceeded, "input count exceeds 256"));
    }
    if request.inputs.is_empty()
        || !id_valid(&request.run_id, 80)
        || !id_valid(&request.capability_id, 96)
        || !version_valid(&request.build)
        || !version_valid(&request.package)
    {
        return Err(fail(
            ErrorCode::InvalidRequest,
            "explicit inputs, identifiers and build/package identity required",
        ));
    }
    if !absolute_path_valid(&request.output_root) {
        return Err(fail(
            ErrorCode::UnsafePath,
            "output root must be an ordinary absolute local Windows path",
        ));
    }
    if let Some(signal) = &request.cancel_signal {
        let root = lexical_key(&request.output_root) + "\\";
        if !absolute_path_valid(signal) || !lexical_key(signal).starts_with(&root) {
            return Err(fail(
                ErrorCode::UnsafePath,
                "cancel marker must be lexically inside output root",
            ));
        }
    }
    let mut ids = BTreeSet::new();
    for input in &request.inputs {
        if !id_valid(&input.input_id, 80)
            || !ids.insert(&input.input_id)
            || input
                .expected_sha256
                .as_deref()
                .is_some_and(|h| !hash_valid(h))
        {
            return Err(fail(
                ErrorCode::InvalidRequest,
                "invalid/duplicate input ID or hash claim",
            ));
        }
        if !absolute_path_valid(&input.path) {
            return Err(fail(
                ErrorCode::UnsafePath,
                "input must be an ordinary absolute local Windows path",
            ));
        }
    }
    Ok(ValidatedRequest {
        request,
        request_sha256: format!("{:x}", Sha256::digest(bytes)),
    })
}

/// Validates descriptors and cross-field identity only, never actual files.
pub fn parse_result_contract(
    bytes: &[u8],
    expected: &ValidatedRequest,
) -> Result<JobResultV1, JobError> {
    if bytes.len() > MAX_RESULT_BYTES {
        return Err(fail(ErrorCode::LimitExceeded, "result exceeds 4MiB"));
    }
    let result: JobResultV1 = serde_json::from_slice(bytes).map_err(|_| {
        fail(
            ErrorCode::InvalidDocument,
            "malformed result JSON or unsupported field/type",
        )
    })?;
    if result.schema != RESULT_SCHEMA {
        return Err(fail(
            ErrorCode::UnsupportedSchema,
            "unsupported result schema",
        ));
    }
    let req = expected.request();
    if result.run_id != req.run_id
        || result.capability_id != req.capability_id
        || result.request_sha256 != expected.request_sha256()
        || result.build != req.build
        || result.package != req.package
        || result.output_root != req.output_root
    {
        return Err(fail(
            ErrorCode::StaleResult,
            "result does not match current request/run/build/package/root",
        ));
    }
    if result.items.len() != req.inputs.len()
        || result.artifacts.len() > 1024
        || result.errors.len() > 256
    {
        return Err(fail(
            ErrorCode::InvalidResult,
            "item coverage or artifact/error count invalid",
        ));
    }
    let wanted: BTreeSet<&str> = req.inputs.iter().map(|i| i.input_id.as_str()).collect();
    let mut actual = BTreeSet::new();
    let mut successes = 0;
    let mut failures = 0;
    let mut cancelled = false;
    for item in &result.items {
        if !wanted.contains(item.input_id.as_str())
            || !actual.insert(item.input_id.as_str())
            || item
                .observed_sha256
                .as_deref()
                .is_some_and(|h| !hash_valid(h))
        {
            return Err(fail(
                ErrorCode::InvalidResult,
                "duplicate/foreign item or invalid observed hash",
            ));
        }
        if let Some(error) = &item.error
            && !error_valid(error)
        {
            return Err(fail(ErrorCode::InvalidResult, "invalid typed item error"));
        }
        cancelled |= item
            .error
            .as_ref()
            .is_some_and(|e| e.code == ErrorCode::Cancelled);
        match item.status {
            ItemStatus::Success => {
                if item.error.is_some() {
                    return Err(fail(
                        ErrorCode::InvalidResult,
                        "success item cannot hide an error",
                    ));
                }
                let input = req
                    .inputs
                    .iter()
                    .find(|i| i.input_id == item.input_id)
                    .expect("membership was checked above");
                if input
                    .expected_sha256
                    .as_ref()
                    .is_some_and(|hash| item.observed_sha256.as_ref() != Some(hash))
                    || input
                        .expected_size_bytes
                        .is_some_and(|size| item.observed_size_bytes != Some(size))
                {
                    return Err(fail(
                        ErrorCode::IntegrityFailure,
                        "success requires observations matching explicit expected hash/size",
                    ));
                }
                successes += 1;
            }
            ItemStatus::Failed => {
                if item.error.is_none() {
                    return Err(fail(
                        ErrorCode::InvalidResult,
                        "failed item requires typed error",
                    ));
                }
                failures += 1;
            }
            ItemStatus::Cancelled => {
                if item
                    .error
                    .as_ref()
                    .is_none_or(|e| e.code != ErrorCode::Cancelled)
                {
                    return Err(fail(
                        ErrorCode::InvalidResult,
                        "cancelled item requires cancelled error",
                    ));
                }
                cancelled = true;
            }
            ItemStatus::Unknown => {}
        }
    }
    if result.errors.iter().any(|e| !error_valid(e)) {
        return Err(fail(ErrorCode::InvalidResult, "invalid typed job error"));
    }
    let complete = successes == req.inputs.len();
    cancelled |= result.errors.iter().any(|e| e.code == ErrorCode::Cancelled);
    let valid_status = match result.status {
        JobStatus::Completed => complete && result.errors.is_empty(),
        JobStatus::Partial => {
            successes > 0 && failures > 0 && successes + failures == req.inputs.len() && !cancelled
        }
        JobStatus::Cancelled => cancelled,
        JobStatus::Failed => !complete || !result.errors.is_empty(),
    };
    if !valid_status {
        return Err(fail(
            ErrorCode::InvalidResult,
            "overall status contradicts item/error outcomes",
        ));
    }
    let mut paths = BTreeSet::new();
    for artifact in &result.artifacts {
        if !relative_path_valid(&artifact.relative_path) {
            return Err(fail(
                ErrorCode::UnsafePath,
                "artifact path must be relative with no traversal/device/stream",
            ));
        }
        if !paths.insert(lexical_key(&artifact.relative_path))
            || !hash_valid(&artifact.sha256)
            || artifact.source_input_ids.is_empty()
            || artifact.source_input_ids.len() > 256
        {
            return Err(fail(
                ErrorCode::InvalidResult,
                "invalid/duplicate artifact descriptor or missing source lineage",
            ));
        }
        let mut lineage = BTreeSet::new();
        for id in &artifact.source_input_ids {
            if !wanted.contains(id.as_str()) || !lineage.insert(id) {
                return Err(fail(
                    ErrorCode::InvalidResult,
                    "artifact lineage has foreign/duplicate input",
                ));
            }
        }
    }
    Ok(result)
}
