use huaidj_library_inventory as inv;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--help"] {
        println!("HuaiDJInventoryPilot core {} / adapter {}\nsnapshot ABS_JSON SHA synthetic_snapshot|historical_export\nm2 ABS_RECEIPT SHA ABS_HISTORICAL_SNAPSHOT SHA\ncapabilities --json\nhealth-evidence ABS_SEALED_INVENTORY SHA ABS_STRICT_INDEX SHA\nJSON stdout only; no conversion/scanning/write/network; <=3 objects.",inv::VERSION,inv::cli::ADAPTER_VERSION);
        return;
    }
    let (code, value) = inv::cli(&args);
    println!("{value}");
    std::process::exit(code);
}
