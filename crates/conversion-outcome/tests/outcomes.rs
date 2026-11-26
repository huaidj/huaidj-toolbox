use huaidj_conversion_outcome::evaluate;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
fn reseal_receipt(c: &Case, change: impl FnOnce(&mut Value)) {
    let p = c.root.join("receipt.json");
    let mut r: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
    change(&mut r);
    let h = save(&p, &r);
    save(&c.stdout, &json!({"ok":true,"path":p,"sha256":h}));
}
#[test]
fn cancelled_tail_request_still_hash_bound() {
    let mut c = Case::new();
    c.batch(vec![c.item("取消")], 2, true);
    fs::write(c.root.join("request-1.json"), b"{}").unwrap();
    assert!(c.run("batch").is_err());
}
#[test]
fn report_item_forgery_even_when_counts_match_rejected() {
    for kind in ["missing", "changed", "reordered"] {
        let mut c = Case::new();
        c.batch(vec![c.item("成功"), c.item("失败")], 2, false);
        let p = c.root.join("report.json");
        let mut r: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
        match kind {
            "missing" => {
                r.as_object_mut().unwrap().remove("Items");
            }
            "changed" => r["Items"][0]["Message"] = json!("forged"),
            _ => r["Items"].as_array_mut().unwrap().reverse(),
        };
        let h = save(&p, &r);
        reseal_receipt(&c, |r| r["ReportSha256"] = json!(h));
        assert!(c.run("batch").is_err());
    }
}
#[test]
fn contradictory_cancel_flag_rejected() {
    let mut c = Case::new();
    c.batch(vec![c.item("取消")], 2, false);
    assert!(c.run("batch").is_err());
}
#[test]
fn source_path_must_match_request() {
    let c = Case::new();
    let mut r = c.item("成功");
    r["SourcePath"] = json!(c.root.join("unrelated.wav"));
    c.single(r);
    assert!(c.run("single").is_err());
    let mut r = c.item("成功");
    r.as_object_mut().unwrap().remove("SourcePath");
    c.single(r);
    assert!(c.run("single").is_err());
}
#[test]
fn batch_output_directory_must_match_all_children() {
    let mut c = Case::new();
    c.batch(vec![c.item("成功")], 1, false);
    let mut req: Value = serde_json::from_slice(&fs::read(&c.request).unwrap()).unwrap();
    req["OutputDirectory"] = json!(c.root.join("other"));
    c.hash = save(&c.request, &req);
    reseal_receipt(&c, |r| r["RequestSha256"] = json!(c.hash));
    assert!(c.run("batch").is_err());
}
#[test]
fn hardlink_output_is_rejected() {
    let c = Case::new();
    c.single(c.item("成功"));
    fs::hard_link(
        c.root.join("outputs/音 İ ß.wav"),
        c.root.join("another-link.wav"),
    )
    .unwrap();
    assert!(c.run("single").is_err());
}
#[test]
fn junction_output_ancestor_is_rejected() {
    let c = Case::new();
    let target = c.root.join("outputs");
    let link = c.root.join("alias");
    let output = std::process::Command::new(r"C:\Windows\System32\cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link.to_str().unwrap().replace('/', "\\"))
        .arg(target.to_str().unwrap().replace('/', "\\"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut v = c.item("成功");
    v["OutputPath"] = json!(link.join("音 İ ß.wav"));
    let h = save(
        &c.request,
        &json!({"RequestId":"single","SourcePath":c.root.join("source.wav"),"OutputDirectory":link}),
    );
    save(
        &c.stdout,
        &json!({"ok":true,"receipt":{"Schema":"mixtape.conversion-pipeline.v1","RequestId":"single","RequestSha256":h,"Result":v}}),
    );
    assert!(evaluate(&c.root, &c.request, &h, &c.stdout, "single", 0).is_err());
}
struct Case {
    root: PathBuf,
    request: PathBuf,
    stdout: PathBuf,
    hash: String,
}
fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn save(p: &std::path::Path, v: &Value) -> String {
    let b = serde_json::to_vec(v).unwrap();
    fs::write(p, &b).unwrap();
    hash(&b)
}
impl Case {
    fn new() -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("test-samples")
            .join(format!(
                "case-{}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        fs::create_dir_all(root.join("outputs")).unwrap();
        fs::write(
            root.join("outputs/音 İ ß.wav"),
            b"synthetic bytes, no audio decoding",
        )
        .unwrap();
        let request = root.join("request.json");
        let stdout = root.join("stdout.json");
        let h = save(
            &request,
            &json!({"RequestId":"single","SourcePath":root.join("source.wav"),"OutputDirectory":root.join("outputs")}),
        );
        Self {
            root,
            request,
            stdout,
            hash: h,
        }
    }
    fn item(&self, status: &str) -> Value {
        let p = self.root.join("outputs/音 İ ß.wav");
        json!({"SourcePath":self.root.join("source.wav"),"Status":status,"OutputPath":if status=="成功"||status=="已存在"{Some(p.clone())}else{None},"OutputSha256":hash(&fs::read(&p).unwrap()),"OutputBytes":fs::metadata(p).unwrap().len()})
    }
    fn single(&self, item: Value) {
        save(
            &self.stdout,
            &json!({"ok":true,"receipt":{"Schema":"mixtape.conversion-pipeline.v1","RequestId":"single","RequestSha256":self.hash,"Result":item}}),
        );
    }
    fn run(&self, mode: &str) -> Result<Value, String> {
        evaluate(&self.root, &self.request, &self.hash, &self.stdout, mode, 0)
    }
    fn batch(&mut self, items: Vec<Value>, requested: usize, cancelled: bool) {
        let entries:Vec<_>=(0..requested).map(|i|{let p=self.root.join(format!("request-{i}.json"));let h=save(&p,&json!({"RequestId":format!("item{i}"),"SourcePath":self.root.join("source.wav"),"OutputDirectory":self.root.join("outputs")}));json!({"RequestPath":p,"RequestSha256":h})}).collect();
        self.hash = save(
            &self.request,
            &json!({"BatchId":"batch","OutputDirectory":self.root.join("outputs"),"Items":entries}),
        );
        let success = items
            .iter()
            .filter(|v| v["Status"] == "成功" || v["Status"] == "已存在")
            .count();
        let already = items.iter().filter(|v| v["Status"] == "已存在").count();
        let failed = items.iter().filter(|v| v["Status"] == "失败").count();
        let ci = items.iter().filter(|v| v["Status"] == "取消").count();
        let report = self.root.join("report.json");
        let rh = save(
            &report,
            &json!({"Schema":"mixtapekiller.ncm-converter-report.v2","Total":items.len(),"Succeeded":success,"AlreadyPresent":already,"Failed":failed,"Cancelled":ci,"Items":items}),
        );
        let pipeline:Vec<_>=items.into_iter().enumerate().map(|(i,v)|{let e=&entries[i];json!({"Schema":"mixtape.conversion-pipeline.v1","RequestId":format!("item{i}"),"RequestSha256":e["RequestSha256"],"Result":v})}).collect();
        let receipt = self.root.join("receipt.json");
        let h = save(
            &receipt,
            &json!({"Schema":"mixtape.conversion-batch.v1","BatchId":"batch","RequestSha256":self.hash,"Requested":requested,"Processed":pipeline.len(),"Cancelled":cancelled,"Items":pipeline,"ReportPath":report,"ReportSha256":rh}),
        );
        fs::write(
            &self.stdout,
            format!(
                "{{\"event\":{{\"Kind\":\"completed\"}}}}\n{}\n",
                json!({"ok":true,"path":receipt,"sha256":h})
            ),
        )
        .unwrap();
    }
}
#[test]
fn exit_zero_business_failure() {
    let c = Case::new();
    c.single(c.item("失败"));
    assert_eq!(c.run("single").unwrap()["outcome"], "all_failed");
}
#[test]
fn success_and_already_validate_real_output() {
    for s in ["成功", "已存在"] {
        let c = Case::new();
        c.single(c.item(s));
        let r = c.run("single").unwrap();
        assert_eq!(r["succeeded"], 1);
        assert_eq!(r["verified_outputs"][0]["bytes"], 34);
    }
}
#[test]
fn partial_batch_and_already_not_double_counted() {
    let mut c = Case::new();
    c.batch(vec![c.item("已存在"), c.item("失败")], 2, false);
    let r = c.run("batch").unwrap();
    assert_eq!(r["outcome"], "partial_failure");
    assert_eq!(r["succeeded"], 1);
    assert_eq!(r["already_present"], 1);
}
#[test]
fn cancelled_unprocessed_not_success() {
    let mut c = Case::new();
    c.batch(vec![c.item("取消")], 3, true);
    let r = c.run("batch").unwrap();
    assert_eq!(r["outcome"], "cancelled");
    assert_eq!(r["not_processed"], 2);
    assert_eq!(r["succeeded"], 0);
}
#[test]
fn missing_or_tampered_output_rejected() {
    for missing in [false, true] {
        let c = Case::new();
        c.single(c.item("成功"));
        let p = c.root.join("outputs/音 İ ß.wav");
        if missing {
            fs::remove_file(p).unwrap()
        } else {
            fs::write(p, b"tampered").unwrap()
        };
        assert!(c.run("single").is_err());
    }
}
#[test]
fn unknown_status_and_failure_output_rejected() {
    let c = Case::new();
    c.single(c.item("UNKNOWN"));
    assert!(c.run("single").is_err());
    let mut v = c.item("成功");
    v["Status"] = json!("失败");
    c.single(v);
    assert!(c.run("single").is_err());
}
#[test]
fn request_hash_and_binding_rejected() {
    let c = Case::new();
    c.single(c.item("成功"));
    assert!(evaluate(&c.root, &c.request, &"0".repeat(64), &c.stdout, "single", 0).is_err());
    let mut v: Value = serde_json::from_slice(&fs::read(&c.stdout).unwrap()).unwrap();
    v["receipt"]["RequestSha256"] = json!("0".repeat(64));
    save(&c.stdout, &v);
    assert!(c.run("single").is_err());
}
#[test]
fn repeated_final_and_missing_final_rejected() {
    let mut c = Case::new();
    c.batch(vec![c.item("成功")], 1, false);
    let b = fs::read_to_string(&c.stdout).unwrap();
    let final_line = b.lines().last().unwrap();
    fs::write(&c.stdout, format!("{b}{final_line}\n")).unwrap();
    assert!(c.run("batch").is_err());
    fs::write(&c.stdout, "{\"event\":{\"Kind\":\"completed\"}}\n").unwrap();
    assert!(c.run("batch").is_err());
}
#[test]
fn tampered_receipt_report_and_counts_rejected() {
    for kind in ["receipt", "report", "count"] {
        let mut c = Case::new();
        c.batch(vec![c.item("成功")], 1, false);
        let p = c.root.join(if kind == "report" {
            "report.json"
        } else {
            "receipt.json"
        });
        if kind == "count" {
            let mut v: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
            v["Processed"] = json!(2);
            let h = save(&p, &v);
            save(&c.stdout, &json!({"ok":true,"path":p,"sha256":h}));
        } else {
            fs::write(p, b"{}").unwrap();
        }
        assert!(c.run("batch").is_err());
    }
}
#[test]
fn outside_or_ads_output_rejected() {
    let c = Case::new();
    let mut v = c.item("成功");
    v["OutputPath"] = json!(c.root.join("../outside.wav"));
    c.single(v);
    assert!(c.run("single").is_err());
    let mut v = c.item("成功");
    v["OutputPath"] = json!(c.root.join("outputs/x.wav:stream"));
    c.single(v);
    assert!(c.run("single").is_err());
}
#[test]
fn duplicate_json_keys_and_nonzero_process_rejected() {
    let c = Case::new();
    fs::write(&c.stdout, "{\"ok\":false,\"ok\":true}").unwrap();
    assert!(c.run("single").is_err());
    assert!(evaluate(&c.root, &c.request, &c.hash, &c.stdout, "single", 3).is_err());
}
#[test]
fn incomplete_non_cancelled_batch_rejected() {
    let mut c = Case::new();
    c.batch(vec![c.item("成功")], 2, false);
    assert!(c.run("batch").is_err());
}
