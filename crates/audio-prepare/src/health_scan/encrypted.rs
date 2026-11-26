//! Bind measurements of decoded original bytes to the read-only encrypted input.
use super::*;
use huaidj_conversion_core::{CancellationScope, dj_unpack, ncm};

pub(super) struct Keys {
    file: Option<Lease>,
    database: Option<Lease>,
}
impl Keys {
    pub(super) fn open(file: Option<&Path>, database: Option<&Path>) -> Result<Self> {
        let open = |p: &Path, limit| -> Result<Lease> {
            let pin = Lease::open(p)?;
            if pin.fact["bytes"].as_u64().unwrap_or(u64::MAX) > limit {
                return Err("health_explicit_key_file_limit".into());
            }
            Ok(pin)
        };
        Ok(Self {
            file: file.map(|p| open(p, 32768)).transpose()?,
            database: database.map(|p| open(p, 128 * 1024 * 1024)).transpose()?,
        })
    }
    fn paths(&self) -> (Option<&Path>, Option<&Path>) {
        (self.file.as_ref().and_then(|p| p.fact["path"].as_str()).map(Path::new),
         self.database.as_ref().and_then(|p| p.fact["path"].as_str()).map(Path::new))
    }
    pub(super) fn check(&self) -> Result<()> {
        for p in self.file.iter().chain(self.database.iter()) { p.check()?; }
        Ok(())
    }
    fn facts(&self) -> Value {
        json!({"key_file":self.file.as_ref().map(|p|&p.fact),"key_database":self.database.as_ref().map(|p|&p.fact)})
    }
}
pub(super) fn kind(pin: &Lease) -> Result<Option<String>> {
    let path = Path::new(pin.fact["path"].as_str().ok_or("encrypted_source_path")?);
    let mut f = pin.file.try_clone().map_err(|e|e.to_string())?;
    f.seek(SeekFrom::Start(0)).map_err(|e|e.to_string())?;
    let mut h=[0;8];let size=f.read(&mut h).map_err(|e|e.to_string())?;
    if (size==8 && &h==b"CTENFDAM") || path.extension().and_then(|v|v.to_str()).is_some_and(|v|v.eq_ignore_ascii_case("ncm")) {
        return Ok(Some("NCM".into()));
    }
    dj_unpack::kind(path).map_err(|e|e.to_string())
}
pub(super) struct Decoded {
    pub(super) audio: Lease,
    pub(super) binding: Value,
}
pub(super) fn prepare(pin:&Lease,container:&str,dir:&Path,owned:&Path,out:&Path,keys:&Keys,marker:Option<&Path>) -> Result<Decoded> {
    validate_owned_output(owned,dir)?;
    let source=Path::new(pin.fact["path"].as_str().ok_or("encrypted_source_path")?);
    let _scope=CancellationScope::new(marker.map(Path::to_path_buf));
    let receipt_path=if container=="NCM" {
        ncm::unpack(source,dir).map_err(|e|e.to_string())?
    } else {
        let (file,database)=keys.paths();
        let r=dj_unpack::unpack(source,dir,file,database).map_err(|e|e.to_string())?;
        let p=dir.join("result.json");save(&p,&serde_json::to_value(r).map_err(|e|e.to_string())?)?;p
    };
    let receipt=Lease::open(&receipt_path)?;
    let raw:Value=load(&receipt_path)?;
    let audio=Lease::open(Path::new(raw["AudioPath"].as_str().ok_or("encrypted_audio_path")?))?;
    let request_path=out.join("request.json");let request=Lease::open(&request_path)?;
    let binding=json!({"schema":"mixtape.health-decoded-source.v1","container":container,"source_fact":pin.fact,
        "decoded_fact":audio.fact,"receipt":{"path":receipt_path,"sha256":receipt.fact["sha256"]},
        "keys":if container=="NCM"{Value::Null}else{keys.facts()},"owned_workdir":owned,"output_root":out,
        "request":{"path":request_path,"sha256":request.fact["sha256"]},"source_authenticity":"unknown"});
    let verified=verify_binding(&binding,pin)?;
    if verified.fact!=audio.fact {return Err("encrypted_decoded_identity_changed".into());}
    receipt.check()?;request.check()?;keys.check()?;pin.check()?;
    Ok(Decoded{audio,binding})
}
fn request_binding(binding:&Value,pin:&Lease) -> Result<Value> {
    let owned=Path::new(binding["owned_workdir"].as_str().ok_or("encrypted_owned_workdir")?);
    let out=Path::new(binding["output_root"].as_str().ok_or("encrypted_output_root")?);
    validate_owned_output(owned,out)?;
    let r=&binding["request"];let path=Path::new(r["path"].as_str().ok_or("encrypted_request_path")?);
    if path!=out.join("request.json") || binding["source_fact"]!=pin.fact || binding["source_authenticity"]!="unknown" {
        return Err("encrypted_request_or_source_binding_changed".into());
    }
    let (request,raw)=document_limit(path,r["sha256"].as_str().ok_or("encrypted_request_sha")?,4*1024*1024)?;
    let q:Request=serde_json::from_slice(&raw).map_err(|e|e.to_string())?;
    let source=Path::new(pin.fact["path"].as_str().ok_or("encrypted_source_path")?);
    if q.schema!="mixtape.health-scan-request.v1" || q.owned_workdir.as_deref().is_some_and(|p|p!=owned)
        || (!q.sources.iter().any(|p|p==source) && !q.roots.iter().any(|p|source.starts_with(p)))
        || source.starts_with(out) || kind(pin)?.as_deref()!=binding["container"].as_str() {
        return Err("encrypted_saved_request_scope_changed".into());
    }
    if binding["container"]!="NCM" {
        for (name,path) in [("key_file",q.key_file.as_deref()),("key_database",q.key_database.as_deref())] {
            if binding["keys"][name]["path"].as_str().map(Path::new)!=path {return Err("encrypted_explicit_key_scope_changed".into());}
        }
    } else if !binding["keys"].is_null() {return Err("ncm_external_key_binding".into());}
    request.check()?;Ok(serde_json::to_value(q).map_err(|e|e.to_string())?)
}
fn verify_binding(binding:&Value,pin:&Lease) -> Result<Lease> {
    if binding["schema"]!="mixtape.health-decoded-source.v1" {return Err("encrypted_binding_schema".into());}
    let q=request_binding(binding,pin)?;
    let out=Path::new(binding["output_root"].as_str().ok_or("encrypted_output_root")?);
    let r=&binding["receipt"];let rp=Path::new(r["path"].as_str().ok_or("encrypted_receipt_path")?);
    let ap=Path::new(binding["decoded_fact"]["path"].as_str().ok_or("encrypted_decoded_path")?);
    if !rp.starts_with(out.join("decoded")) || rp.file_name().and_then(|v|v.to_str())!=Some("result.json") || ap.parent()!=rp.parent() {
        return Err("encrypted_receipt_output_scope_changed".into());
    }
    let (receipt,raw)=document_limit(rp,r["sha256"].as_str().ok_or("encrypted_receipt_sha")?,1024*1024)?;
    let v:Value=serde_json::from_slice(&raw).map_err(|e|e.to_string())?;
    let format=v["Format"].as_str().ok_or("encrypted_format")?;
    if format.is_empty() || format.len()>12 || !format.bytes().all(|b|b.is_ascii_alphanumeric())
        || ap.file_name()!=Some(std::ffi::OsStr::new(&format!("audio.{format}")))
        || v["AudioPath"]!=binding["decoded_fact"]["path"] || v["AudioSha256"]!=binding["decoded_fact"]["sha256"] {
        return Err("encrypted_receipt_audio_binding_changed".into());
    }
    let audio=Lease::open(ap)?;
    if audio.fact!=binding["decoded_fact"] {return Err("encrypted_decoded_fact_changed".into());}
    let source=Path::new(pin.fact["path"].as_str().ok_or("encrypted_source_path")?);
    let keys=if binding["container"]=="NCM" {Keys::open(None,None)?}else{
        let k=Keys::open(q["key_file"].as_str().map(Path::new),q["key_database"].as_str().map(Path::new))?;
        if k.facts()!=binding["keys"] {return Err("encrypted_key_content_changed".into());}k
    };
    if binding["container"]=="NCM" {
        if v["SourcePath"]!=pin.fact["path"] || v["SourceSha256"]!=pin.fact["sha256"] {return Err("ncm_original_binding_changed".into());}
        ncm::verify(source,&ncm::receipt(rp).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
    } else {
        if v["InputPath"]!=pin.fact["path"] || v["InputSha256"]!=pin.fact["sha256"] || v["AudioBytes"]!=audio.fact["bytes"] {
            return Err("dj_original_binding_changed".into());
        }
        let (file,database)=keys.paths();
        dj_unpack::verify(source,&dj_unpack::receipt(rp).map_err(|e|e.to_string())?,file,database).map_err(|e|e.to_string())?;
    }
    for p in [&receipt,&audio,pin] {p.check()?;}keys.check()?;Ok(audio)
}
pub(super) fn verify(item:&Value,pin:&Lease) -> Result<Lease> {
    let _scope=CancellationScope::new(None);
    if !item["unpack_error"].is_null() {return Err("encrypted_success_and_failure_conflict".into());}
    verify_binding(&item["decoded_source"],pin)
}
pub(super) fn explanation(quality:&mut Value,binding:&Value) {
    if !binding.is_null() {
        quality["input_container"]=binding["container"].clone();
        quality["decoded_source_sha256"]=binding["decoded_fact"]["sha256"].clone();
        quality["measurement_stage"]=json!("decoded_original_audio_no_transcode");
    }
}
pub(super) fn failed(pin:&Lease,container:&str,error:&str,dir:&Path,owned:&Path,out:&Path,keys:&Keys) -> Result<Value> {
    fs::create_dir(dir).map_err(|e|e.to_string())?;
    let request=out.join("request.json");
    let attempt=json!({"schema":"mixtape.health-unpack-error.v1","source_fact":pin.fact,"container":container,
        "error":error,"keys":if container=="NCM"{Value::Null}else{keys.facts()},"owned_workdir":owned,"output_root":out,
        "request":{"path":request,"sha256":hash(&bytes(&request)?)},"source_authenticity":"unknown","measurement":"not_run"});
    let p=dir.join("unpack-error.json");save(&p,&attempt)?;
    let scan=json!({"path":pin.fact["path"],"status":"encrypted_unavailable","error":{"code":"encrypted_decode_unavailable","detail":error}});
    let spectrum=json!({"state":"not_measured","source_authenticity":"unknown"});
    let quality=quality::explain(&scan,&spectrum,&Value::Null);
    Ok(json!({"fact":pin.fact,"scan":scan,"spectrum":spectrum,"quality":quality,
        "unpack_error":{"path":p,"sha256":hash(&bytes(&p)?)},"cache_reused":false,"taste_rating":null}))
}
pub(super) fn failure(item:&Value,pin:&Lease) -> Result<Value> {
    let r=&item["unpack_error"];let p=Path::new(r["path"].as_str().ok_or("encrypted_error_path")?);
    let (doc,raw)=document_limit(p,r["sha256"].as_str().ok_or("encrypted_error_sha")?,1024*1024)?;
    let attempt:Value=serde_json::from_slice(&raw).map_err(|e|e.to_string())?;
    request_binding(&attempt,pin)?;
    if attempt["schema"]!="mixtape.health-unpack-error.v1" || attempt["measurement"]!="not_run"
        || !p.starts_with(Path::new(attempt["output_root"].as_str().ok_or("encrypted_output_root")?).join("decoded"))
        || !item["decoded_source"].is_null() || item["cache_reused"]!=false || !item["precision_probe"].is_null()
        || !item["spectrum_process"].is_null() || !item["spectrum_source"].is_null() || !item["scan_report"].is_null() {
        return Err("encrypted_unmeasured_declaration_changed".into());
    }
    let scan=json!({"path":pin.fact["path"],"status":"encrypted_unavailable","error":{"code":"encrypted_decode_unavailable","detail":attempt["error"]}});
    let spectrum=json!({"state":"not_measured","source_authenticity":"unknown"});
    if item["scan"]!=scan || item["spectrum"]!=spectrum {return Err("encrypted_failure_promoted_or_changed".into());}
    let mut v=item.clone();v["quality"]=quality::explain(&scan,&spectrum,&Value::Null);
    doc.check()?;pin.check()?;Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(bytes:&[u8]) -> (PathBuf,Lease,PathBuf,Keys) {
        let root=std::env::temp_dir().join(format!("health-encrypted-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let source=root.join("original.qmc0");fs::write(&source,bytes).unwrap();
        let out=root.join("scan");fs::create_dir(&out).unwrap();fs::create_dir(out.join("decoded")).unwrap();
        save(&out.join("request.json"),&json!({"schema":"mixtape.health-scan-request.v1","owned_workdir":root,"sources":[source],"roots":[],"cache":null,"cancel_marker":null})).unwrap();
        (root,Lease::open(&source).unwrap(),out,Keys::open(None,None).unwrap())
    }
    #[test]
    fn original_and_decoded_receipt_cannot_be_swapped_or_relabelled() {
        let mut bytes=include_bytes!("../../../../third_party/dj-audio-bridge/fixtures/synthetic-qmc/qmc0_static_raw.bin").to_vec();
        bytes.extend(include_bytes!("../../../../third_party/dj-audio-bridge/fixtures/synthetic-qmc/qmc0_static_suffix.bin"));
        let (root,pin,out,keys)=fixture(&bytes);
        let d=prepare(&pin,"qmc0",&out.join("decoded/input-0"),&root,&out,&keys,None).unwrap();
        assert!(verify_binding(&d.binding,&pin).is_ok());
        for field in ["container","source_fact","decoded_fact","receipt","keys"] {
            let mut b=d.binding.clone();b[field]=json!("tampered");assert!(verify_binding(&b,&pin).is_err(),"{field}");
        }
        let binding=d.binding.clone();let path=PathBuf::from(d.audio.fact["path"].as_str().unwrap());drop(d);
        fs::write(&path,b"different decoded audio").unwrap();assert!(verify_binding(&binding,&pin).is_err());pin.check().unwrap();
    }
    #[test]
    fn decode_failure_is_unmeasured_and_cannot_be_promoted() {
        let (root,pin,out,keys)=fixture(b"bad short encrypted data");
        let error=prepare(&pin,"qmc0",&out.join("decoded/input-0"),&root,&out,&keys,None).err().unwrap();
        let item=failed(&pin,"qmc0",&error,&out.join("decoded/error-0"),&root,&out,&keys).unwrap();
        assert!(failure(&item,&pin).is_ok());assert!(!reusable(&item));assert_eq!(item["quality"]["source_authenticity"],"unknown");
        for field in ["scan","spectrum","quality","decoded_source","cache_reused"] {
            let mut wrong=item.clone();wrong[field]=json!({"status":"success"});
            if field=="quality" {assert_ne!(failure(&wrong,&pin).unwrap()["quality"],wrong["quality"]);}else{assert!(failure(&wrong,&pin).is_err());}
        }
    }
    #[test]
    fn explicit_keys_are_bounded_and_cancellation_keeps_source() {
        let (root,pin,out,keys)=fixture(b"encrypted");let p=root.join("provided.key");fs::write(&p,vec![b'a';32769]).unwrap();
        assert!(Keys::open(Some(&p),None).is_err());
        let marker=root.join("cancel.json");fs::write(&marker,b"{}").unwrap();
        assert!(prepare(&pin,"qmc0",&out.join("decoded/input-0"),&root,&out,&keys,Some(&marker)).is_err());
        assert!(!out.join("decoded/input-0").exists());pin.check().unwrap();
    }
}
