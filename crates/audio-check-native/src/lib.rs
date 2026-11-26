//! Native owned-input audio business slice. No original-provenance inference.
mod aac_structure;
pub mod ai_cli;
mod engine;
mod facts;
pub mod full_cli;
mod mp3;
mod paths;
mod pcm;
mod process;
mod progress;
pub mod support;
pub use engine::{
    Runtime, hash_bytes, make_list_request, read_bounded, run_job, run_job_with_progress,
};
pub use facts::{AudioFacts, StreamFacts, container_consistency, probe_facts, riff_integrity};
pub use pcm::{ORIGINAL_SAMPLE_LIMIT, PcmAccumulator, PcmFacts};
pub use process::run_process_file_stream;
pub use process::{ProcessOutput, ProcessPolicy, owned_process_alive, run_process};
pub use progress::JobProgress;
pub(crate) fn error(code: huaidj_job_core::ErrorCode, detail: &str) -> huaidj_job_core::JobError {
    huaidj_job_core::JobError {
        code,
        detail: detail.into(),
    }
}
