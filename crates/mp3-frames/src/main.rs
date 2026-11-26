fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 1 && args[0] == "--version" {
        println!("HuaiDJMp3Check {} (commit {})", env!("CARGO_PKG_VERSION"), env!("HUAIDJ_GIT_SHORT"));
        std::process::exit(0);
    }
    let code = match huaidj_mp3_frames::execute() {
        Ok(code) => code,
        Err(e) => {
            eprintln!(
                "{}",
                serde_json::to_string(&e).unwrap_or_else(|_| "error".into())
            );
            if e.code == huaidj_job_core::ErrorCode::InvalidRequest {
                2
            } else {
                3
            }
        }
    };
    std::process::exit(code);
}
