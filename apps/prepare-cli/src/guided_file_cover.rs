//! Recover local pictures without converting or changing the source audio.
use super::*;
use huaidj_conversion_core::{dj_unpack, native, ncm, CancellationScope};
use std::io::Read;
fn observe(exe:&Path,source:&Path,dir:&Path,inspect_embedding:bool)->Result<(Option<Value>,bool)> {
    if !inspect_embedding{return native::archive_observed_artwork(exe,source,dir).map(|v|(v,false)).map_err(|e|e.to_string());}
    if let Some(v)=native::archive_embedded_artwork(exe,source,dir).map_err(|e|e.to_string())?{return Ok((Some(v),true));}
    let local=native::inspect_local_artwork(source).map_err(|e|e.to_string())?;
    if local["retained"].is_object(){return native::archive_observed_artwork(exe,source,dir).map(|v|(v,false)).map_err(|e|e.to_string());}
    Ok((None,false))
}

fn item(
    source: &Path,
    dir: &Path,
    ffmpeg: &Path,
    keys: &provided_keys::Keys,
    marker: &Path,
    inspect_embedding:bool,
) -> Result<Value> {
    let pin = ReadOnlyFile::open(source)?;
    let mut magic = [0; 8];
    let mut f = std::fs::File::open(source).map_err(|e| e.to_string())?;
    let is_ncm = (f.read_exact(&mut magic).is_ok() && &magic == b"CTENFDAM")
        || source
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case("ncm"));
    let kind = if is_ncm {
        Some("NCM".to_owned())
    } else {
        dj_unpack::kind(source).map_err(|e| e.to_string())?
    };
    let _scope = CancellationScope::new(Some(marker.to_owned()));
    let mut image = if kind.as_deref() == Some("NCM") {
        native::archive_observed_artwork(ffmpeg, source, dir).map_err(|e| e.to_string())?
    } else {
        None
    };
    let mut embedded=inspect_embedding&&image.is_some();
    let mut binding = Value::Null;
    let mut stage = if is_ncm && image.is_some() {
        "ncm_header_only"
    } else {
        "local_original_audio"
    };
    if image.is_none() {
        if let Some(container) = kind {
            let work = dir.join("decoded");
            let rp = if container == "NCM" {
                ncm::unpack(source, &work).map_err(|e| e.to_string())?
            } else {
                let r = dj_unpack::unpack(
                    source,
                    &work,
                    keys.file_path().as_deref(),
                    keys.database_path().as_deref(),
                )
                .map_err(|e| e.to_string())?;
                let p = work.join("result.json");
                save(&p, &serde_json::to_value(r).map_err(|e| e.to_string())?)?;
                p
            };
            let receipt = ReadOnlyFile::open(&rp)?;
            let raw = receipt.json()?;
            let decoded = ReadOnlyFile::open(Path::new(text(&raw, "AudioPath")?))?;
            require(
                decoded.fact()["sha256"] == raw["AudioSha256"],
                "file_cover_decoded_hash_changed",
            )?;
            if container == "NCM" {
                ncm::verify(source, &ncm::receipt(&rp).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            } else {
                dj_unpack::verify(
                    source,
                    &dj_unpack::receipt(&rp).map_err(|e| e.to_string())?,
                    keys.file_path().as_deref(),
                    keys.database_path().as_deref(),
                )
                .map_err(|e| e.to_string())?;
            }
            (image,embedded)=observe(ffmpeg,Path::new(text(&raw,"AudioPath")?),dir,inspect_embedding)?;
            binding = json!({"schema":"mixtape.file-cover-decoded-source.v1","container":container,"source_fact":pin.fact(),
                "decoded_fact":decoded.fact(),"receipt":{"path":rp,"sha256":receipt.fact()["sha256"]},
                "keys":if container=="NCM"{Value::Null}else{keys.facts()},"source_authenticity":"unknown"});
            receipt.check()?;
            decoded.check()?;
            stage = "decoded_original_audio_no_transcode";
        } else {
            (image,embedded)=observe(ffmpeg,source,dir,inspect_embedding)?;
        }
    }
    let state = if image.is_some() {
        "review_required"
    } else {
        "no_local_image"
    };
    pin.check()?;
    keys.check()?;
    Ok(
        json!({"source":pin.fact(),"image":image,"decoded_source":binding,"state":state,
        "inspection_stage":stage,"embedded_artwork_observed":embedded,"embedding_inspected":inspect_embedding,"audio_measurement":"not_run","source_authenticity":"unknown","verified_identifier":false}),
    )
}
pub(super) fn run(a: &Args, root: &Path) -> Result<Value> {
    let sources = a.many("--source");
    require(
        !sources.is_empty() && sources.len() <= 10000 && a.many("--root").is_empty(),
        "file_cover_requires_explicit_sources",
    )?;
    let unique: BTreeSet<_> = sources.iter().map(|p| key(p)).collect();
    require(
        unique.len() == sources.len(),
        "file_cover_duplicate_sources",
    )?;
    let keys = provided_keys::Keys::open(a)?;
    require(a.opt("--inspect-embedding").map_or(true,|v|matches!(v,"yes"|"no")),"file_cover_embedding_option")?;
    let inspect_embedding=a.opt("--inspect-embedding")==Some("yes");
    let dir = unique_dir(root, "file-covers")?;
    let tp = tools(root, &dir)?;
    let t = read(&tp)?;
    let ffmpeg = ReadOnlyFile::open(Path::new(text(&t["conversion_ffmpeg"], "path")?))?;
    require(
        ffmpeg.fact()["sha256"] == t["conversion_ffmpeg"]["sha256"]
            && t["conversion_ffmpeg"]["sha256"]
                == "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3",
        "file_cover_tool_changed",
    )?;
    let marker = a
        .opt("--cancel-marker")
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("cancel.json"));
    huaidj_audio_prepare::validate_owned_output(root, &marker)?;
    save(
        &dir.join("request.json"),
        &json!({"schema":"mixtape.file-cover-request.v1","sources":sources,"owned_workdir":root,"key_inputs":keys.facts(),"cancel_marker":marker,"inspect_embedding":inspect_embedding}),
    )?;
    let mut items = vec![];
    let mut stopped = false;
    for (at, path) in sources.iter().enumerate() {
        if marker.exists() {
            stopped = true;
            break;
        }
        let p = Path::new(path);
        let work = dir.join(format!("input-{at:05}"));
        fs::create_dir(&work).map_err(|e| e.to_string())?;
        note(&dir, "正在只读恢复本地图片，未转换音乐")?;
        let result = match item(
            p,
            &work,
            Path::new(text(&t["conversion_ffmpeg"], "path")?),
            &keys,
            &marker,
            inspect_embedding,
        ) {
            Ok(v) => v,
            Err(e) => {
                if marker.exists() {
                    stopped = true;
                    break;
                }
                let pin = ReadOnlyFile::open(p)?;
                json!({"source":pin.fact(),"state":"unavailable","error":e,"image":null,"decoded_source":null,"audio_measurement":"not_run","source_authenticity":"unknown","verified_identifier":false})
            }
        };
        items.push(result);
        save(
            &dir.join(format!("checkpoint-{at:05}.json")),
            &json!({"items":items,"source_write":false,"rb_write":false}),
        )?;
    }
    keys.check()?;
    ffmpeg.check()?;
    let images = items
        .iter()
        .filter(|v| v["state"] == "review_required")
        .count();
    let unavailable = items.iter().filter(|v| v["state"] == "unavailable").count();
    let status = if stopped {
        "cancelled"
    } else if unavailable > 0 {
        "partial"
    } else {
        "completed"
    };
    let mut report = finish(
        &dir,
        json!({"adapter_task":"filecovers","items":items,"status":status,"exit_code":if stopped{5}else if unavailable>0{4}else{0},
        "ready_images":images,"request":{"path":dir.join("request.json"),"sha256":sha(&dir.join("request.json"))?},"tools_sha256":sha(&tp)?,
        "summary_text":format!("找到 {images} 张本地图片，请核对歌曲和版本；未转换或改写音乐。{unavailable} 首暂未完成。"),
        "source_authenticity":"unknown","actual_transcode":false,"audio_measurement":"not_run"}),
    )?;
    report["report_sha256"] = json!(sha(&dir.join("user-report.json"))?);
    Ok(report)
}
