use huaidj_purchase_budget::{evaluate, Request};
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

fn run_cell(cell: u64) {
    let qa = std::env::var_os("MIXTAPE_TEST_PURCHASE_QA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../qa"));
    let matrix: Value = serde_json::from_slice(&fs::read(qa.join("MATRIX.json")).unwrap()).unwrap();
    let receipt = qa.join("module-results");
    fs::create_dir_all(&receipt).unwrap();
    let mut count = 0;
    for c in matrix["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["cell"] == cell)
    {
        count += 1;
        let name = c["name"].as_str().unwrap();
        let bytes = fs::read(qa.join(c["request_file"].as_str().unwrap())).unwrap();
        let parsed = serde_json::from_slice::<Request>(&bytes);
        let result = parsed
            .map_err(|e| format!("deserialize: {e}"))
            .and_then(evaluate);
        let output = match (&result, c["error"].as_str()) {
            (Err(error), Some(expected)) => {
                assert!(
                    error.contains(expected),
                    "cell {cell} {name}: expected {expected}, got {error}"
                );
                json!({"error":error})
            }
            (Ok(report), None) => {
                for check in c["checks"].as_array().unwrap() {
                    let p = check["pointer"].as_str().unwrap();
                    let actual = report
                        .pointer(p)
                        .unwrap_or_else(|| panic!("missing {p}: {name}"));
                    if let Some(n) = check["length"].as_u64() {
                        assert_eq!(actual.as_array().unwrap().len() as u64, n, "{name}: {p}");
                    } else {
                        assert_eq!(actual, &check["value"], "cell {cell} {name}: {p}");
                    }
                }
                // Allocation must conserve every priced selected product and whole known subtotal.
                let mut sum = 0u64;
                for plan in report["plans"].as_array().unwrap() {
                    if let Some(cost) = plan["total_cny_cents"].as_u64() {
                        let a: u64 = plan["allocation_cny_cents"]
                            .as_object()
                            .unwrap()
                            .values()
                            .map(|v| v.as_u64().unwrap())
                            .sum();
                        assert_eq!(a, cost, "{name}: allocation conservation");
                        sum = sum.checked_add(cost).unwrap();
                    }
                }
                if let Some(known) = report["totals"]["known_subtotal_cny_cents"].as_u64() {
                    assert_eq!(sum, known, "{name}: subtotal conservation");
                }
                report.clone()
            }
            _ => panic!("cell {cell} {name}: unexpected result {result:?}"),
        };
        fs::write(
            receipt.join(format!("{cell:02}-{name}.json")),
            serde_json::to_vec_pretty(
                &json!({"case":name,"cell":cell,"verification":"author_tested","report":output}),
            )
            .unwrap(),
        )
        .unwrap();
    }
    assert!(count > 0, "empty cell");
}
macro_rules! cells {($($name:ident:$cell:literal),*)=>{$(#[test]fn $name(){run_cell($cell);})*};}
cells!(cell01:1,cell02:2,cell03:3,cell04:4,cell05:5,cell06:6,cell07:7,cell08:8,cell09:9,
    cell10:10,cell11:11,cell12:12,cell13:13,cell14:14,cell15:15,cell16:16,cell17:17,cell18:18);
