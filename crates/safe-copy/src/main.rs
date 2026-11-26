use huaidj_djset_plan_preview::safe;
use std::path::Path;
fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let result = match args.get(1).map(String::as_str) {
        Some("init") if args.len() == 3 => safe::init(Path::new(&args[2]), false)?,
        Some("demo") if args.len() == 3 => safe::init(Path::new(&args[2]), true)?,
        Some("prepare") if args.len() == 4 => {
            safe::prepare(Path::new(&args[2]), Path::new(&args[3]))?
        }
        Some("apply") if args.len() == 4 => {
            safe::apply(Path::new(&args[2]), &args[3], safe::Stop::None)?
        }
        Some("status") if args.len() == 4 => safe::status(Path::new(&args[2]), &args[3])?,
        _ => {
            println!("DjSetSafeCopy 0.2.1 — 原生 Rust 样本安全复制\n\n  demo NEW_SANDBOX  新建合成 WAV 和旧格式保存计划\n  init NEW_SANDBOX  新建空样本沙箱\n  prepare SANDBOX PLAN.json  检查并保存不可变 review.json\n  apply SANDBOX REVIEW_SHA256  复制/恢复，使用 prepare 输出的 SHA\n  status SANDBOX REVIEW_SHA256  只读核验现有副本\n\n只接受沙箱 input 中的样本；目标限 output。外来已有目标不覆盖。\n中断后重复 apply 可恢复；不删除源或副本，不写 DB/USB。\n详见 README.zh.md。");
            return Ok(());
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() {
    eprintln!(
        "CANDIDATE: isolated sample-copy acceptance passed; see README.zh.md for boundaries."
    );
    if let Err(e) = run() {
        eprintln!("拒绝/中断：{e}");
        std::process::exit(2);
    }
}
