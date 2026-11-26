//! `HuaiDJSources`：自动只读发现（计划 §08 C1）。stdout 输出，`--out` 只写调用者指定的新文件。
fn main() {
    std::process::exit(huaidj_source_discovery::cli::main_entry());
}
