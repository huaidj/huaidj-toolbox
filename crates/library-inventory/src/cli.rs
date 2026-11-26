//! Shared metadata-only CLI adapter used by pilot and HuaiDJPrepare.
use crate as inv;
use serde_json::{json, Value};
pub const ADAPTER_VERSION: &str = "0.1.0-workflows.2"; // single source for every emitted `adapter_version` field (capabilities, prepare-cli describe, prepare-plan, health-evidence, error payloads); the crate's `module_version` is versioned separately by `VERSION`.
pub fn capabilities() -> Value {
    json!({"schema":"mixtape.inventory-capabilities.v1","module_version":inv::VERSION,
        "adapter_version":ADAPTER_VERSION,"commands":["inventory snapshot ABS_JSON SHA synthetic_snapshot|historical_export",
        "inventory m2 ABS_RECEIPT SHA ABS_HISTORICAL_SNAPSHOT SHA","inventory capabilities --json", "inventory prepare-plan ABS_SEALED_INVENTORY SHA ABS_OPTIONS_JSON SHA", "inventory health-evidence ABS_SEALED_INVENTORY SHA ABS_STRICT_INDEX SHA"],
        "max_objects":inv::MAX_OBJECTS,"can_write":false,"network":"not_run","media_read":false,
        "implicit_enumeration":false,"conversion_jobs":false,"RB_access":false,"payment":false,
        "views":["prepare","organize","health"],"snapshot_hash_required":true})
}
pub fn cli(args: &[String]) -> (i32, Value) {
    if args.first().map(String::as_str)==Some("local") { return inv::local::cli(args); }
    if args == ["capabilities", "--json"] {
        return (0, capabilities());
    }
    let r = (|| -> inv::Result<_> {
        fn read(p: &str) -> inv::Result<Vec<u8>> {
            let p = std::path::Path::new(p);
            if !p.is_absolute() {
                return Err("explicit_absolute_snapshot_path".into());
            }
            let f = std::fs::File::open(p).map_err(|e| e.to_string())?;
            use std::io::Read;
            let mut b = Vec::new();
            f.take(32 * 1024 * 1024 + 1)
                .read_to_end(&mut b)
                .map_err(|e| e.to_string())?;
            Ok(b)
        }
        if args.len() == 5 && args[0] == "health-evidence" {
            let raw = inv::health_evidence::read_json(std::path::Path::new(&args[1]))?;
            let index = inv::health_evidence::read_json(std::path::Path::new(&args[3]))?;
            return inv::health_evidence::evaluate(&raw, &args[2], &index, &args[4], |d| {
                inv::health_evidence::read_json(std::path::Path::new(&d.path))
            });
        }
        if args.len() == 5 && args[0] == "prepare-plan" {
            for path in [&args[1], &args[3]] {
                if std::path::Path::new(path)
                    .extension()
                    .and_then(|x| x.to_str())
                    != Some("json")
                {
                    return Err("explicit_json_document_required".into());
                }
            }
            return inv::prepare_plan::plan(&read(&args[1])?, &args[2], &read(&args[3])?, &args[4]);
        }
        let i = if args.len() == 4 && args[0] == "snapshot" {
            let kind = match args[3].as_str() {
                "synthetic_snapshot" => inv::SourceKind::SyntheticSnapshot,
                "historical_export" => inv::SourceKind::HistoricalExport,
                _ => return Err("source_kind".into()),
            };
            inv::parse_snapshot(&read(&args[1])?, &args[2], kind)?
        } else if args.len() == 5 && args[0] == "m2" {
            inv::from_m2(&read(&args[1])?, &args[2], &read(&args[3])?, &args[4])?
        } else {
            return Err("command".into());
        };
        Ok(
            json!({"schema":"mixtape.inventory-pilot-result.v1","version":inv::VERSION,
            "adapter_version":ADAPTER_VERSION,"status":"read_only_views","can_write":false,"inventory":i,
            "views":{"prepare_convert_and_scan":inv::prepare_view(&i,inv::PrepareMode::ConvertAndScan)?,
            "prepare_cover_only":inv::prepare_view(&i,inv::PrepareMode::CoverOnly)?,
            "organize":inv::organize_view(&i)?,"health":inv::health_view(&i,None)?}}),
        )
    })();
    match r {
        Ok(value) => (0, value),
        Err(error) => (
            2,
            json!({"status":"invalid_input","can_write":false,"error":error,"adapter_version":ADAPTER_VERSION,"execution_authorized":false,"media_read":false,"source_cas":"not_run","conversion_jobs":[],"jobs":[]}),
        ),
    }
}
