use crate::{capabilities, evaluate, hash, Request, VERSION};
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path},
};

fn error(code: i32, detail: impl ToString) -> (i32, Value) {
    (
        code,
        json!({"schema":"mixtape.purchase-budget.report.v1","status":if code==2{"invalid_request"}else{"failed"},
        "exit_code":code,"tool_version":VERSION,"detail":detail.to_string(),"side_effects":[],
        "no_payment_performed":true,"online_search":"not_run"}),
    )
}
fn required_null_fields(v: &Value) -> Result<(), String> {
    fn has(v: &Value, fields: &[&str]) -> Result<(), String> {
        if fields.iter().all(|k| v.get(k).is_some()) {
            Ok(())
        } else {
            Err("required_field_missing_use_explicit_null".into())
        }
    }
    has(&v["budget"], &["limit_cny_cents"])?;
    if let Some(a) = v["requirements"].as_array() {
        for r in a {
            has(
                r,
                &[
                    "title",
                    "artist",
                    "version",
                    "remixer",
                    "isrc",
                    "duration_seconds",
                    "alias_of",
                ],
            )?;
        }
    }
    if let Some(a) = v["quotes"].as_array() {
        for q in a {
            has(
                q,
                &[
                    "updated_epoch",
                    "downloadable",
                    "purchasable",
                    "eligibility_verified",
                ],
            )?;
            has(&q["price"], &["amount"])?;
            for key in ["tax", "format_fee", "mandatory_fee"] {
                has(&q["price"][key], &["amount"])?;
            }
            has(
                &q["source"],
                &[
                    "observed_epoch",
                    "collected_epoch",
                    "evidence_sha256",
                    "snapshot_ref",
                ],
            )?;
            if let Some(a) = q["recordings"].as_array() {
                for r in a {
                    has(
                        r,
                        &[
                            "title",
                            "artist",
                            "version",
                            "remixer",
                            "isrc",
                            "duration_seconds",
                        ],
                    )?;
                }
            }
        }
    }
    if let Some(a) = v["fx"].as_array() {
        for f in a {
            has(
                f,
                &["rate_as_of_epoch", "collected_epoch", "evidence_sha256"],
            )?;
        }
    }
    Ok(())
}
fn verify_snapshots(q: &Request, base: &Path) -> Result<(), String> {
    for o in &q.quotes {
        if let (Some(reference), Some(expected)) =
            (&o.source.snapshot_ref, &o.source.evidence_sha256)
        {
            let relative = Path::new(reference);
            if relative.is_absolute()
                || relative
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_)))
            {
                return Err("snapshot_must_be_owned_relative_text_path".into());
            }
            let path = base
                .join(relative)
                .canonicalize()
                .map_err(|e| format!("snapshot_read: {e}"))?;
            if !path.starts_with(base)
                || !matches!(
                    path.extension().and_then(|s| s.to_str()),
                    Some("txt" | "json" | "html" | "md")
                )
            {
                return Err("snapshot_outside_input_directory_or_not_text".into());
            }
            if fs::metadata(&path).map_err(|e| e.to_string())?.len() > 1_048_576 {
                return Err("snapshot_too_large".into());
            }
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            std::str::from_utf8(&bytes).map_err(|_| "snapshot_not_utf8")?;
            if !hash(&bytes).eq_ignore_ascii_case(expected) {
                return Err("snapshot_hash_mismatch".into());
            }
        }
    }
    Ok(())
}
pub fn cli(args: &[String]) -> (i32, Value) {
    if args == ["purchase", "capabilities", "--json"] {
        return (0, capabilities());
    }
    if args.len() != 8
        || args[..3] != ["purchase", "budget", "plan"]
        || args.last().map(String::as_str) != Some("--json")
    {
        return error(
            2,
            "purchase budget plan --request ABS_JSON --out ABS_NEW_DIR --json",
        );
    }
    let mut request = None;
    let mut out = None;
    for pair in args[3..7].chunks_exact(2) {
        match pair[0].as_str() {
            "--request" if request.is_none() => request = Some(Path::new(&pair[1])),
            "--out" if out.is_none() => out = Some(Path::new(&pair[1])),
            _ => return error(2, "unknown_or_duplicate_flag"),
        }
    }
    let (Some(request), Some(out)) = (request, out) else {
        return error(2, "missing_flag");
    };
    if !request.is_absolute()
        || !out.is_absolute()
        || out.file_name().is_none()
        || out
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return error(2, "absolute_clean_paths_required");
    }
    if out.exists() {
        return error(3, "output_directory_already_exists_no_overwrite");
    }
    let mut file = match fs::File::open(request) {
        Ok(f) => f,
        Err(e) => return error(3, e),
    };
    let mut bytes = Vec::new();
    if let Err(e) = (&mut file).take(4_194_305).read_to_end(&mut bytes) {
        return error(3, e);
    }
    if bytes.len() > 4_194_304 {
        return error(2, "request_too_large");
    }
    let v: Value = match serde_json::from_slice(&bytes) {
        Ok(q) => q,
        Err(e) => return error(2, e),
    };
    if let Err(e) = required_null_fields(&v) {
        return error(2, e);
    }
    // Deserialize original bytes as well: duplicate object fields must not be hidden by Value parsing.
    let q: Request = match serde_json::from_slice(&bytes) {
        Ok(q) => q,
        Err(e) => return error(2, e),
    };
    let base = match request.parent().unwrap().canonicalize() {
        Ok(p) => p,
        Err(e) => return error(3, e),
    };
    if let Err(e) = verify_snapshots(&q, &base) {
        return error(2, e);
    }
    let mut report = match evaluate(q) {
        Ok(r) => r,
        Err(e) => return error(2, e),
    };
    report["request_sha256"] = json!(hash(&bytes));
    let report_path = out.join("report.json");
    report["side_effects"] = json!([{"action":"create_output_directory","path":out},{"action":"create_report","path":report_path}]);
    let serialized = serde_json::to_vec(&report).expect("report JSON");
    if let Err(e) = fs::create_dir(out) {
        return error(3, e);
    }
    let result = (|| -> std::io::Result<()> {
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&report_path)?;
        output.write_all(&serialized)?;
        output.sync_all()
    })();
    if let Err(e) = result {
        let (code, mut failure) = error(3, e);
        failure["side_effects"] = json!([{"action":"created_output_directory","path":out},
            {"action":"report_publication_failed","path":report_path,"partial_file_possible":true}]);
        return (code, failure);
    }
    (report["exit_code"].as_i64().unwrap() as i32, report)
}
