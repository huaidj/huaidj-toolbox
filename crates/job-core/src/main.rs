use huaidj_job_core::{
    ErrorCode, JobError, MAX_REQUEST_BYTES, parse_request, validate_local_document_path,
};
use serde_json::json;
use std::{fs::File, io::Read};

fn error(code: ErrorCode, detail: &str) -> i32 {
    eprintln!(
        "{}",
        json!({"schema":"urn:mixtape:job-contract-check:1","status":"failed","error":JobError{code,detail:detail.into()}})
    );
    3
}
fn run() -> i32 {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--version" {
        println!("HuaiDJJobCheck {} (commit {})", env!("CARGO_PKG_VERSION"), env!("HUAIDJ_GIT_SHORT"));
        return 0;
    }
    if args.len() != 2 || args[0] != "--check-request" {
        eprintln!("Usage: HuaiDJJobCheck.exe --check-request ABS_JSON");
        return 2;
    }
    let path = std::path::PathBuf::from(&args[1]);
    if let Err(e) = validate_local_document_path(&path.to_string_lossy()) {
        return error(e.code, &e.detail);
    }
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(_) => return error(ErrorCode::Io, "explicit request JSON unavailable"),
    };
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return error(ErrorCode::UnsafePath, "request JSON must be a regular file");
    }
    let mut bytes = Vec::new();
    if file
        .take((MAX_REQUEST_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return error(ErrorCode::Io, "cannot read explicit request JSON");
    }
    let request = match parse_request(&bytes) {
        Ok(r) => r,
        Err(e) => return error(e.code, &e.detail),
    };
    println!(
        "{}",
        json!({"schema":"urn:mixtape:job-contract-check:1","status":"passed",
        "run_id":request.request().run_id,"capability_id":request.request().capability_id,
        "request_sha256":request.request_sha256(),"input_count":request.request().inputs.len(),
        "business_job_executed":false,"filesystem_identity_verified":false})
    );
    0
}
fn main() {
    std::process::exit(run());
}
