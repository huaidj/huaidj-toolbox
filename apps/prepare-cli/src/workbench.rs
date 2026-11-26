#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
mod native_workbench;
use huaidj_prepare_cli::desktop::{self, Mode};
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let code = match desktop::mode(&args) {
        Mode::Version => {
            println!(
                "{}",
                serde_json::json!({"product":"HuaiDJWorkbench","version":desktop::VERSION,"caption":desktop::caption(),"shared_core":true,"native_window_created":false,"native_gui_uat":"not_run"})
            );
            0
        }
        Mode::Contract => {
            println!("{}", desktop::contract());
            0
        }
        Mode::Help => {
            println!("HuaiDJWorkbench {}\n无参数或 --gui：原生桌面\n--cli guided ...：共享 Rust 命令模式（不创建窗口）\n--version --json / --configured-library --json / --describe-ui --json：只读信息\n其他参数 exit2 拒绝；命令测试不代表原生 UI 验收。",desktop::VERSION);
            0
        }
        Mode::Cli(a) => huaidj_prepare_cli::app_cli::run(a),
        Mode::Configured => {
            #[cfg(windows)]
            {
                match native_workbench::configured_database() {
                    Ok(p) => {
                        println!(
                            "{}",
                            serde_json::json!({"database":p,"config_key":"masterDbDirectory","credential_store_read":false,"production_write":false,"native_window_created":false})
                        );
                        0
                    }
                    Err(e) => {
                        println!(
                            "{}",
                            serde_json::json!({"status":"rejected","error":e,"native_window_created":false})
                        );
                        2
                    }
                }
            }
            #[cfg(not(windows))]
            {
                2
            }
        }
        Mode::Native => {
            #[cfg(windows)]
            {
                match native_workbench::run() {
                    Ok(()) => 0,
                    Err(e) => {
                        native_workbench::show_error(&e);
                        3
                    }
                }
            }
            #[cfg(not(windows))]
            {
                eprintln!("Windows native workbench required");
                2
            }
        }
        Mode::Reject => {
            println!(
                "{}",
                serde_json::json!({"status":"rejected","error":"unsupported_frontend_arguments","summary_text":"命令需以 --cli 开始；打开桌面使用无参数或 --gui。未创建窗口。","native_window_created":false,"source_write":false,"rb_write":false})
            );
            2
        }
    };
    std::process::exit(code)
}
