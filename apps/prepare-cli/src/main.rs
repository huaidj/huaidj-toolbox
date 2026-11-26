fn main() {
    std::process::exit(huaidj_prepare_cli::app_cli::run(
        std::env::args().skip(1).collect(),
    ));
}
