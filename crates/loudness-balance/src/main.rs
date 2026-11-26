//! `HuaiDJLoudnessBalance` — P5 音量配平器 (loudness balancer) CLI entry point.

fn main() {
    let code = huaidj_loudness_balance::cli::run(std::env::args().skip(1).collect());
    std::process::exit(code);
}
