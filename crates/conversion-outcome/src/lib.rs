//! Read-only outcome verification for an explicitly owned task directory.
//! This verifies request/receipt/output bytes, not source authenticity or artwork lineage.
#[cfg(not(windows))]
compile_error!("This candidate requires Windows and its directory sharing semantics");
use serde::{
    de::{self, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer,
};
use serde_json::{json, Map, Number, Value};
use sha2::{Digest, Sha256};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::{
    collections::HashSet,
    fmt,
    fs::{File, OpenOptions},
    io::Read,
    path::{Component, Path, PathBuf},
};
#[repr(C)]
struct WinInfo {
    fields: [u32; 13],
}
#[link(name = "kernel32")]
extern "system" {
    fn GetFileInformationByHandle(handle: *mut u8, info: *mut WinInfo) -> i32;
}
fn links(file: &File) -> Result<u32, String> {
    let mut info = WinInfo { fields: [0; 13] };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(info.fields[10])
}
const JSON_LIMIT: u64 = 8 * 1024 * 1024;

struct Strict(Value);
impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Strict;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON without duplicate keys")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Strict, E> {
                Ok(Strict(Value::Bool(v)))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Strict, E> {
                Ok(Strict(Value::Number(v.into())))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Strict, E> {
                Ok(Strict(Value::Number(v.into())))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Strict, E> {
                Number::from_f64(v)
                    .map(|n| Strict(Value::Number(n)))
                    .ok_or_else(|| E::custom("nonfinite JSON"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Strict, E> {
                Ok(Strict(Value::String(v.into())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Strict, E> {
                Ok(Strict(Value::String(v)))
            }
            fn visit_none<E: de::Error>(self) -> Result<Strict, E> {
                Ok(Strict(Value::Null))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Strict, E> {
                Ok(Strict(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Strict, A::Error> {
                let mut v = Vec::new();
                while let Some(x) = a.next_element::<Strict>()? {
                    v.push(x.0);
                }
                Ok(Strict(Value::Array(v)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Strict, A::Error> {
                let mut v = Map::new();
                while let Some(k) = a.next_key::<String>()? {
                    if v.contains_key(&k) {
                        return Err(de::Error::custom("duplicate JSON key"));
                    }
                    v.insert(k, a.next_value::<Strict>()?.0);
                }
                Ok(Strict(Value::Object(v)))
            }
        }
        d.deserialize_any(V)
    }
}
fn parse(b: &[u8]) -> Result<Value, String> {
    serde_json::from_slice::<Strict>(b)
        .map(|v| v.0)
        .map_err(|e| format!("invalid JSON: {e}"))
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str, String> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing string {k}"))
}
fn count(v: &Value, k: &str) -> Result<u64, String> {
    v[k].as_u64().ok_or_else(|| format!("invalid count {k}"))
}
fn digest(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn sha(s: &str) -> Result<String, String> {
    if s.len() != 64 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("invalid SHA256".into());
    }
    Ok(s.to_ascii_lowercase())
}
fn same_sha(actual: &str, expected: &str) -> Result<(), String> {
    if actual != sha(expected)? {
        return Err("SHA256 mismatch".into());
    }
    Ok(())
}
fn lexical(p: &Path) -> Result<(), String> {
    if !p.is_absolute() {
        return Err("absolute local path required".into());
    }
    for c in p.components() {
        match c {
            Component::Prefix(x) => {
                if !matches!(x.kind(), std::path::Prefix::Disk(_)) {
                    return Err("only ordinary drive paths supported".into());
                }
            }
            Component::RootDir => {}
            Component::Normal(s) => {
                let s = s.to_str().ok_or("non-Unicode path")?;
                if s.ends_with(['.', ' ']) || s.contains([':', '*', '?', '"', '<', '>', '|']) {
                    return Err("unsafe path component".into());
                }
                let stem = s.split('.').next().unwrap().to_ascii_uppercase();
                if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                    || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                        && stem.len() == 4
                        && matches!(stem.as_bytes()[3], b'1'..=b'9'))
                {
                    return Err("device path rejected".into());
                }
            }
            _ => return Err("relative path component rejected".into()),
        }
    }
    Ok(())
}
/// Validate ordinary local paths before launching an integrated workflow.
pub fn validate_local_path(p: &Path) -> Result<(), String> {
    lexical(p)
}
fn pin_dirs(p: &Path) -> Result<Vec<File>, String> {
    let mut ancestors: Vec<_> = p.ancestors().collect();
    ancestors.reverse();
    let mut pins = Vec::new();
    for d in ancestors {
        let f = OpenOptions::new()
            .access_mode(0)
            .share_mode(1)
            .custom_flags(0x02200000)
            .open(d)
            .map_err(|e| format!("pin {}: {e}", d.display()))?;
        let m = f.metadata().map_err(|e| e.to_string())?;
        if !m.is_dir() || m.file_attributes() & 0x400 != 0 {
            return Err("reparse/non-directory ancestor rejected".into());
        }
        pins.push(f);
    }
    Ok(pins)
}
struct Scope {
    root: PathBuf,
    _pins: Vec<File>,
}
impl Scope {
    fn new(root: &Path) -> Result<Self, String> {
        lexical(root)?;
        Ok(Self {
            root: root.into(),
            _pins: pin_dirs(root)?,
        })
    }
    fn open(&self, p: &Path) -> Result<(File, Vec<File>), String> {
        lexical(p)?;
        if p == self.root || !p.starts_with(&self.root) {
            return Err("path outside owned task root".into());
        }
        let pins = pin_dirs(p.parent().ok_or("no parent")?)?;
        let f = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .custom_flags(0x00200000)
            .open(p)
            .map_err(|e| format!("read {}: {e}", p.display()))?;
        let m = f.metadata().map_err(|e| e.to_string())?;
        if !m.is_file() || m.file_attributes() & 0x400 != 0 || links(&f)? != 1 {
            return Err("ordinary non-reparse single-link file required".into());
        }
        Ok((f, pins))
    }
    fn bytes(&self, p: &Path) -> Result<Vec<u8>, String> {
        let (f, _pins) = self.open(p)?;
        let mut b = Vec::new();
        f.take(JSON_LIMIT + 1)
            .read_to_end(&mut b)
            .map_err(|e| e.to_string())?;
        if b.len() as u64 > JSON_LIMIT {
            return Err("JSON limit exceeded".into());
        }
        Ok(b)
    }
    fn bound_json(&self, p: &Path, h: &str) -> Result<Value, String> {
        let b = self.bytes(p)?;
        same_sha(&digest(&b), h)?;
        parse(&b)
    }
    fn output(&self, p: &Path, h: &str, expected_bytes: u64) -> Result<Value, String> {
        let (mut f, _pins) = self.open(p)?;
        let mut hasher = Sha256::new();
        let mut bytes = 0;
        let mut buf = [0u8; 65536];
        loop {
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            bytes += n as u64;
        }
        let actual = format!("{:x}", hasher.finalize());
        same_sha(&actual, h)?;
        if bytes != expected_bytes {
            return Err("output size mismatch".into());
        }
        Ok(json!({"path":p,"sha256":actual,"bytes":bytes}))
    }
}
fn pipeline<'a>(
    receipt: &'a Value,
    request: &Value,
    request_hash: &str,
) -> Result<&'a Value, String> {
    if text(receipt, "Schema")? != "mixtape.conversion-pipeline.v1" {
        return Err("wrong pipeline schema".into());
    }
    same_sha(request_hash, text(receipt, "RequestSha256")?)?;
    if text(receipt, "RequestId")? != text(request, "RequestId")? {
        return Err("request ID mismatch".into());
    }
    if !receipt["Result"].is_object() {
        return Err("missing pipeline result".into());
    }
    if text(&receipt["Result"], "SourcePath")? != text(request, "SourcePath")? {
        return Err("result source path differs from request".into());
    }
    Ok(&receipt["Result"])
}
fn validate_request(req: &Value, root: &Path) -> Result<(), String> {
    text(req, "RequestId")?;
    for key in ["SourcePath", "OutputDirectory"] {
        let path = Path::new(text(req, key)?);
        lexical(path)?;
        if path == root || !path.starts_with(root) {
            return Err(format!("request {key} outside task root"));
        }
    }
    Ok(())
}

pub fn evaluate(
    root: &Path,
    request_path: &Path,
    expected_request_sha: &str,
    stdout_path: &Path,
    mode: &str,
    process_exit: i32,
) -> Result<Value, String> {
    if process_exit != 0 {
        return Err(format!("process/request failed, exit={process_exit}"));
    }
    if !matches!(mode, "single" | "batch") {
        return Err("mode must be single or batch".into());
    }
    let scope = Scope::new(root)?;
    let req_hash = sha(expected_request_sha)?;
    let request = scope.bound_json(request_path, &req_hash)?;
    let bytes = scope.bytes(stdout_path)?;
    let raw = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
    let mut lines = Vec::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        lines.push(parse(line.as_bytes())?);
    }
    if lines.is_empty() {
        return Err("missing final JSON".into());
    }
    let final_v = lines.last().unwrap();
    if final_v["ok"] != true {
        return Err("final ok not true".into());
    }
    let mut owned_items = Vec::new();
    let mut requests = Vec::new();
    let mut requested = 1;
    let mut cancelled = false;
    let mut report = None;
    if mode == "single" {
        if lines.len() != 1 {
            return Err("single output must be one JSON line".into());
        }
        validate_request(&request, root)?;
        owned_items.push(pipeline(&final_v["receipt"], &request, &req_hash)?.clone());
        requests.push(request.clone());
    } else {
        for event in &lines[..lines.len() - 1] {
            if !event.is_object()
                || !event["event"].is_object()
                || event.get("ok").is_some()
                || event.get("path").is_some()
                || event.get("receipt").is_some()
            {
                return Err("unexpected or duplicate terminal JSON".into());
            }
        }
        let receipt =
            scope.bound_json(Path::new(text(final_v, "path")?), text(final_v, "sha256")?)?;
        if text(&receipt, "Schema")? != "mixtape.conversion-batch.v1"
            || text(&receipt, "BatchId")? != text(&request, "BatchId")?
        {
            return Err("batch schema/ID mismatch".into());
        }
        same_sha(&req_hash, text(&receipt, "RequestSha256")?)?;
        let entries = request["Items"].as_array().ok_or("request Items missing")?;
        let items = receipt["Items"].as_array().ok_or("receipt Items missing")?;
        requested = count(&receipt, "Requested")?;
        let processed = count(&receipt, "Processed")?;
        cancelled = receipt["Cancelled"]
            .as_bool()
            .ok_or("Cancelled must be boolean")?;
        if requested == 0
            || requested > 256
            || requested != entries.len() as u64
            || processed != items.len() as u64
            || processed > requested
        {
            return Err("invalid requested/processed count".into());
        }
        let mut seen = HashSet::new();
        let batch_output = Path::new(text(&request, "OutputDirectory")?);
        lexical(batch_output)?;
        if batch_output == root || !batch_output.starts_with(root) {
            return Err("batch output outside root".into());
        }
        let mut request_hashes = Vec::new();
        for e in entries {
            let h = sha(text(e, "RequestSha256")?)?;
            let req = scope.bound_json(Path::new(text(e, "RequestPath")?), &h)?;
            validate_request(&req, root)?;
            if Path::new(text(&req, "OutputDirectory")?) != batch_output {
                return Err("child output directory differs from batch".into());
            }
            let id = text(&req, "RequestId")?;
            if !seen.insert(id.to_owned()) {
                return Err("duplicate request ID".into());
            }
            request_hashes.push(h);
            requests.push(req);
        }
        for (i, item) in items.iter().enumerate() {
            owned_items.push(pipeline(item, &requests[i], &request_hashes[i])?.clone());
        }
        if receipt["ReportPath"].is_null() {
            if !cancelled {
                return Err("completed batch has no report".into());
            }
        } else {
            let v = scope.bound_json(
                Path::new(text(&receipt, "ReportPath")?),
                text(&receipt, "ReportSha256")?,
            )?;
            if text(&v, "Schema")? != "mixtapekiller.ncm-converter-report.v2"
                || count(&v, "Total")? != processed
            {
                return Err("report schema/count mismatch".into());
            }
            if v["Items"].as_array() != Some(&owned_items) {
                return Err("report ordered Items differs from receipt Results".into());
            }
            report = Some(v);
        }
    }
    let mut succeeded = 0;
    let mut failed = 0;
    let mut cancelled_items = 0;
    let mut already = 0;
    let mut verified = Vec::new();
    for (item, req) in owned_items.iter().zip(&requests) {
        let s = text(item, "Status")?;
        match s {
            "成功" => succeeded += 1,
            "已存在" => {
                succeeded += 1;
                already += 1
            }
            "失败" => failed += 1,
            "取消" => cancelled_items += 1,
            _ => return Err("unknown business status".into()),
        }
        if matches!(s, "成功" | "已存在") {
            let p = Path::new(text(item, "OutputPath")?);
            let output = Path::new(text(req, "OutputDirectory")?);
            lexical(output)?;
            if !output.starts_with(root) || p == output || !p.starts_with(output) {
                return Err("output outside request directory".into());
            }
            verified.push(scope.output(
                p,
                text(item, "OutputSha256")?,
                count(item, "OutputBytes")?,
            )?);
        } else if !item["OutputPath"].is_null() {
            return Err("failed/cancelled item has published output".into());
        }
    }
    let processed = owned_items.len() as u64;
    if mode == "batch" && !cancelled && (processed != requested || cancelled_items > 0) {
        return Err("contradictory or incomplete noncancelled batch".into());
    }
    if let Some(r) = report {
        for (k, n) in [
            ("Succeeded", succeeded),
            ("AlreadyPresent", already),
            ("Failed", failed),
            ("Cancelled", cancelled_items),
        ] {
            if count(&r, k)? != n {
                return Err(format!("report {k} mismatch"));
            }
        }
    }
    let (outcome, adapter_exit) = if cancelled || cancelled_items > 0 {
        ("cancelled", 4)
    } else if processed != requested {
        return Err("incomplete noncancelled batch".into());
    } else if succeeded > 0 && failed == 0 {
        ("success", 0)
    } else if succeeded > 0 {
        ("partial_failure", 2)
    } else if failed > 0 {
        ("all_failed", 3)
    } else {
        return Err("empty outcome".into());
    };
    Ok(
        json!({"schema":"mixtape.ai-conversion-outcome.v1","outcome":outcome,"adapter_exit":adapter_exit,"original_process_exit":process_exit,"requested":requested,"processed":processed,"not_processed":requested-processed,"succeeded":succeeded,"already_present":already,"failed":failed,"cancelled_items":cancelled_items,"items":owned_items,"verified_outputs":verified,"request_sha256":req_hash,"evidence_scope":"owned task request/receipt/output bytes; not media integrity or artwork lineage","source_authenticity":"unknown"}),
    )
}
