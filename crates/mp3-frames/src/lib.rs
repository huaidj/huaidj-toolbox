mod frames;
mod native;
mod paths;
pub use frames::{FrameIssue, FrameStats, Mp3Header, ScanPolicy, analyze, parse_header};
pub use native::{execute, identity};
pub(crate) fn error(code: huaidj_job_core::ErrorCode, detail: &str) -> huaidj_job_core::JobError {
    huaidj_job_core::JobError {
        code,
        detail: detail.into(),
    }
}
