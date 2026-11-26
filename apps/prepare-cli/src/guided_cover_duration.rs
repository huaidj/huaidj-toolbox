//! Optional, SHA-bound timeline observation for cover matching; no quality claim.
use super::*;
use huaidj_conversion_core::{dj_unpack, native, CancellationScope};
use huaidj_identity_cover::public_source::origin;
use std::io::{Read, Write};

const SCHEMA: &str = "mixtape.cover-audio-duration.v1";
const PROBE_SHA: &str = "51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b";
const DECODER_SHA: &str = "05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740";

fn valid_hash(v: &Value) -> bool {
    v.as_str().is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn path_key(v: &str) -> String { v.replace('\\', "/").to_lowercase() }
fn historical_snapshot(row:&Value)->Result<Option<&str>> {
    let value=&row["history"]["audio_snapshot_sha256"];
    if value.is_null() {return Ok(None);}
    require(valid_hash(value),"cover_duration_invalid_historical_snapshot")?;
    Ok(value.as_str())
}
pub(super) fn requested(a: &Args) -> Result<bool> {
    require(a.opt("--inspect-duration").map_or(true, |v| matches!(v, "yes" | "no")), "cover_duration_option")?;
    Ok(a.opt("--inspect-duration") == Some("yes"))
}
fn empty(state: &str, reason: &str, attempts: u64) -> Value {
    json!({"schema":SCHEMA,"state":state,"reason":reason,"source":null,"tool":null,"probe":null,
        "duration_ms":null,"basis":null,"decoder":null,"decoded":null,"audio_read_attempts":attempts,
        "audio_read_attempts_basis":"logical_source_probe_and_decode_attempts_not_total_filesystem_io","source_write":false,"rb_write":false})
}
fn supported_probe(probe: &Value) -> Result<()> {
    // Duration text can be a bitrate estimate. Probe establishes only a single
    // native audio stream; the timeline comes from complete decoded samples.
    let formats = probe["format"]["format_name"].as_str().ok_or("cover_duration_container_missing")?;
    require(!formats.is_empty() && formats.split(',').all(|n| matches!(n,
        "wav" | "flac" | "mp3" | "mov" | "mp4" | "m4a" | "3gp" | "3g2" | "mj2" | "aiff" | "aac" | "ogg" | "asf" | "wv" | "caf" | "ape")),
        "cover_duration_unsupported_or_composite_container")?;
    let audio = rows(probe, "streams")?.iter().filter(|s| s["codec_type"] == "audio").collect::<Vec<_>>();
    require(audio.len() == 1, "cover_duration_one_audio_stream_required")?;
    require(!rows(probe, "streams")?.iter().any(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1),
        "cover_duration_non_artwork_video")?;
    Ok(())
}
fn decoded_matches_probe(probe:&Value, decoded:&Value)->Result<()> {
    supported_probe(probe)?;
    let stream=rows(probe,"streams")?.iter().find(|s|s["codec_type"]=="audio").ok_or("cover_duration_audio_stream_missing")?;
    let rate=stream["sample_rate"].as_u64().or_else(||stream["sample_rate"].as_str()?.parse::<u64>().ok()).ok_or("cover_duration_probe_sample_rate")?;
    let channels=stream["channels"].as_u64().ok_or("cover_duration_probe_channels")?;
    require(rate>0 && channels>0 && decoded["sample_rate_hz"]==rate && decoded["channels"]==channels,
        "cover_duration_decoder_probe_dimensions_changed")
}
/// Pure validation: this does not open music, reports, tools or the database.
pub(super) fn query_metadata(row: &Value, observation: &Value) -> Result<Value> {
    let mut metadata = serde_json::to_value(online_cover::metadata(row)).map_err(|e| e.to_string())?;
    if observation.is_null() { return Ok(metadata); } // Historical metadata-only queues.
    require(observation["schema"] == SCHEMA && observation["source_write"] == false && observation["rb_write"] == false,
        "cover_duration_observation_contract")?;
    let known = metadata["duration_ms"].as_u64().is_some();
    match observation["state"].as_str() {
        Some("not_needed") => {
            require(known && observation["duration_ms"].is_null() && observation["audio_read_attempts"] == 0,
                "cover_duration_known_metadata_priority")?;
        },
        Some("unavailable") => {
            require(!known && observation["duration_ms"].is_null() && observation["audio_read_attempts"].as_u64().is_some_and(|n| n <= 2),
                "cover_duration_unavailable_contract")?;
        },
        Some("available") => {
            require(!known, "cover_duration_known_metadata_priority")?;
            let historical=historical_snapshot(row)?;
            require(valid_hash(&observation["source"]["sha256"])
                && historical.is_none_or(|expected|observation["source"]["sha256"].as_str().is_some_and(|actual|actual.eq_ignore_ascii_case(expected)))
                && observation["source"]["path"].as_str().zip(row["path"].as_str()).is_some_and(|(a,b)| path_key(a) == path_key(b))
                && observation["source"]["path"].as_str().is_some_and(|p| Path::new(p).is_absolute() && !p.starts_with(r"\\"))
                && observation["tool"]["sha256"] == PROBE_SHA
                && observation["tool"]["path"].as_str().is_some_and(|p| Path::new(p).is_absolute() && !p.starts_with(r"\\"))
                && observation["decoder"]["sha256"] == DECODER_SHA
                && observation["decoder"]["path"].as_str().is_some_and(|p| Path::new(p).is_absolute() && !p.starts_with(r"\\"))
                && observation["audio_read_attempts"] == 2,
                "cover_duration_source_or_tool_binding_changed")?;
            let ext=Path::new(text(row,"path")?).extension().and_then(|v|v.to_str()).unwrap_or("").to_ascii_lowercase();
            require(ext!="ncm" && !dj_unpack::is_encrypted_extension(&ext),"cover_duration_encrypted_proof_rejected")?;
            supported_probe(&observation["probe"])?;
            let duration = native::validate_decoded_audio_duration(&observation["decoded"]).map_err(|e| e.to_string())?;
            decoded_matches_probe(&observation["probe"],&observation["decoded"])?;
            require(duration > 0 && duration <= 86_400_000 && observation["duration_ms"] == duration && observation["basis"] == "full_decoded_sample_count",
                "cover_duration_probe_binding_changed")?;
            metadata["duration_ms"] = json!(duration);
        },
        _ => return Err("cover_duration_observation_state".into()),
    }
    Ok(metadata)
}
pub(super) fn observe(row: &Value, root: &Path, dir: &Path, marker: &Path) -> Result<Value> {
    require(!marker.exists(), "cover_duration_cancelled")?;
    if online_cover::metadata(row).duration_ms.is_some() { return Ok(empty("not_needed", "signed_library_duration_retained", 0)); }
    let historical=historical_snapshot(row)?;
    let path = Path::new(text(row, "path")?);
    let ext = path.extension().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext=="ncm" || dj_unpack::is_encrypted_extension(&ext) {
        return Ok(empty("unavailable", "encrypted_source_not_opened_or_required", 0));
    }
    require(!marker.exists(), "cover_duration_cancelled")?;
    let _scope = CancellationScope::new(Some(marker.to_owned()));
    let source = match ReadOnlyFile::open(path) {
        Ok(pin) => pin,
        Err(reason) => return Ok(empty("unavailable", &format!("audio_not_readable:{reason}"), 1)),
    };
    require(historical.is_none_or(|expected|source.fact()["sha256"].as_str().is_some_and(|actual|actual.eq_ignore_ascii_case(expected))),
        "cover_duration_source_snapshot_changed")?;
    let mut prefix = [0; 8];
    let ncm = fs::File::open(path).and_then(|mut f| f.read_exact(&mut prefix)).is_ok() && prefix == *b"CTENFDAM";
    if ncm || dj_unpack::kind(path).map_err(|e| e.to_string())?.is_some() {
        source.check()?;
        let mut v = empty("unavailable", "encrypted_source_not_probed", 1); v["source"] = source.fact(); return Ok(v);
    }
    let tp = tools(root, dir)?;
    let document = ReadOnlyFile::open(&tp)?;
    let t = document.json()?;
    let tool = ReadOnlyFile::open(Path::new(text(&t["scan_ffprobe"], "path")?))?;
    let decoder = ReadOnlyFile::open(Path::new(text(&t["scan_ffmpeg"], "path")?))?;
    require(t["schema"] == "mixtape.audio-prepare-tools.v2" && tool.fact()["sha256"] == PROBE_SHA
        && t["scan_ffprobe"]["sha256"] == tool.fact()["sha256"] && decoder.fact()["sha256"] == DECODER_SHA
        && t["scan_ffmpeg"]["sha256"] == decoder.fact()["sha256"], "cover_duration_tool_changed")?;
    let result = native::probe_file(Path::new(text(&t["scan_ffprobe"], "path")?), path).map_err(|e| e.to_string());
    source.check()?; tool.check()?; decoder.check()?; document.check()?;
    require(!marker.exists(), "cover_duration_cancelled")?;
    let mut v = empty("unavailable", "audio_timeline_not_confirmed", 1);
    v["source"] = source.fact(); v["tool"] = tool.fact(); v["decoder"] = decoder.fact();
    match result {
        Ok(probe) => {
            match supported_probe(&probe) {
                Ok(()) => {
                    v["audio_read_attempts"] = json!(2);
                    match native::decoded_audio_duration(Path::new(text(&t["scan_ffmpeg"], "path")?), path) {
                        Ok(decoded) => {
                            let duration=native::validate_decoded_audio_duration(&decoded).map_err(|e|e.to_string())?;
                            match decoded_matches_probe(&probe,&decoded) {
                                Ok(())=>{v["state"] = json!("available"); v["reason"] = Value::Null; v["duration_ms"] = json!(duration);v["basis"] = json!("full_decoded_sample_count");},
                                Err(reason)=>v["reason"]=json!(reason),
                            }
                            v["decoded"] = decoded;
                        },
                        Err(reason) => v["reason"] = json!(format!("audio_decode_unavailable:{reason}")),
                    }
                },
                Err(reason) => v["reason"] = json!(reason),
            }
            v["probe"] = probe;
        },
        Err(reason) => v["reason"] = json!(format!("audio_probe_unavailable:{reason}")),
    }
    source.check()?; tool.check()?; decoder.check()?; document.check()?;
    // A completed, validated timeline can be sealed by cached_observe even
    // when cancellation just arrived; the caller still stops before discovery.
    if v["state"]!="available" {require(!marker.exists(), "cover_duration_cancelled")?;}
    query_metadata(row, &v)?;
    Ok(v)
}

const CACHE_SCHEMA:&str="mixtape.cover-audio-duration-cache.v1";
fn row_key(row:&Value)->Result<String> {
    Ok(huaidj_batch_workflow::hash(&serde_json::to_vec(row).map_err(|e|e.to_string())?))
}
fn current_cost(mut observation:Value)->Value {
    observation["duration_cache_reused"]=json!(false);
    observation["current_audio_read_attempts"]=observation["audio_read_attempts"].clone();
    observation["source_binding_revalidation_attempts"]=json!(0);
    observation
}
fn read_cached(row:&Value,root:&Path,folder:&Path,path:&Path,key:&str,marker:&Path)->Result<Value> {
    require(!marker.exists(),"cover_duration_cancelled")?;
    let pin=ReadOnlyFile::open(path)?;let cached=pin.json()?;
    origin::verify_online_queue(root,folder,&cached).map_err(|e|format!("{}:{}",e.reason,e.stage))?;
    require(cached["schema"]==CACHE_SCHEMA && cached["row_sha256"]==key && cached["observation"]["state"]=="available",
        "cover_duration_cache_row_changed")?;
    let mut observation=cached["observation"].clone();query_metadata(row,&observation)?;
    let source=match ReadOnlyFile::open(Path::new(text(row,"path")?)) {
        Ok(source)=>source,
        Err(reason)=>{
            pin.check()?;require(!marker.exists(),"cover_duration_cancelled")?;
            let mut held=current_cost(empty("unavailable",&format!("cached_audio_not_readable:{reason}"),0));
            held["duration_cache_reused"]=json!(true);held["source_binding_revalidation_attempts"]=json!(1);return Ok(held);
        },
    };
    let historical=historical_snapshot(row)?;
    require(source.fact()["sha256"]==observation["source"]["sha256"]
        && historical.is_none_or(|expected|source.fact()["sha256"].as_str().is_some_and(|actual|actual.eq_ignore_ascii_case(expected))),
        "cover_duration_cached_source_changed")?;
    source.check()?;pin.check()?;require(!marker.exists(),"cover_duration_cancelled")?;
    observation["duration_cache_reused"]=json!(true);observation["current_audio_read_attempts"]=json!(0);
    observation["source_binding_revalidation_attempts"]=json!(1);Ok(observation)
}
fn staged_document(folder:&Path,key:&str,value:&Value)->Result<PathBuf> {
    static STAGE_ID:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
    let stamp=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e|e.to_string())?.as_nanos();
    for _ in 0..32 {
        let serial=STAGE_ID.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
        let temp=folder.join(format!("{key}-{}-{stamp}-{serial}.tmp",std::process::id()));
        let mut file=match fs::OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file)=>file,
            Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>continue,
            Err(e)=>return Err(e.to_string()),
        };
        file.write_all(&serde_json::to_vec(value).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
        file.flush().map_err(|e|e.to_string())?;file.sync_all().map_err(|e|e.to_string())?;
        return Ok(temp);
    }
    Err("cover_duration_temp_collision_limit".into())
}
#[cfg(windows)]
fn atomic_move_no_replace(temp:&Path,target:&Path)->std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name="kernel32")]
    unsafe extern "system" {fn MoveFileExW(source:*const u16,destination:*const u16,flags:u32)->i32;}
    fn wide(path:&Path)->Vec<u16> {
        let mut value=vec![92,92,63,92];
        value.extend(path.as_os_str().encode_wide().map(|c|if c==47{92}else{c}));value.push(0);value
    }
    let source=wide(temp);let destination=wide(target);
    // Same-directory publication. WRITE_THROUGH only: no REPLACE_EXISTING and
    // no cross-volume COPY_ALLOWED, so an existing winner cannot be overwritten.
    if unsafe{MoveFileExW(source.as_ptr(),destination.as_ptr(),0x8)}!=0 {Ok(())}
    else {Err(std::io::Error::last_os_error())}
}
#[cfg(not(windows))]
fn atomic_move_no_replace(temp:&Path,target:&Path)->std::io::Result<()> {
    fs::hard_link(temp,target)?;fs::remove_file(temp)
}
fn publish_document(root:&Path,folder:&Path,temp:&Path,target:&Path,value:&Value)->Result<bool> {
    require(temp.parent()==Some(folder) && target.parent()==Some(folder) && temp.extension().is_some_and(|e|e=="tmp"),
        "cover_duration_temp_scope")?;
    let pin=ReadOnlyFile::open(temp)?;require(pin.json()?==*value,"cover_duration_temp_document_changed")?;
    origin::verify_online_queue(root,folder,value).map_err(|e|format!("{}:{}",e.reason,e.stage))?;
    pin.check()?;drop(pin);
    match atomic_move_no_replace(temp,target) {
        Ok(())=>Ok(true),
        Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>Ok(false),
        Err(e)=>Err(e.to_string()),
    }
}
fn remove_own_stage(folder:&Path,temp:&Path,value:&Value)->Result<()> {
    require(temp.parent()==Some(folder) && temp.extension().is_some_and(|e|e=="tmp"),"cover_duration_temp_scope")?;
    let pin=ReadOnlyFile::open(temp)?;require(pin.json()?==*value,"cover_duration_temp_document_changed")?;
    pin.check()?;drop(pin);fs::remove_file(temp).map_err(|e|e.to_string())
}
fn cached_with(row:&Value,root:&Path,marker:&Path,producer:impl FnOnce()->Result<Value>)->Result<Value> {
    require(!marker.exists(),"cover_duration_cancelled")?;
    let key=row_key(row)?;let folder=root.join("cover-duration-cache");let path=folder.join(format!("{key}.json"));
    huaidj_audio_prepare::validate_owned_output(root,&path)?;
    huaidj_identity_cover::source_index::no_links(&folder)?;
    // Existing invalid/partial signatures are errors, never silent cache misses.
    match fs::symlink_metadata(&path) {
        Ok(_)=>return read_cached(row,root,&folder,&path,&key,marker),
        Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},
        Err(e)=>return Err(e.to_string()),
    }
    let observation=current_cost(producer()?);query_metadata(row,&observation)?;
    if observation["state"]!="available" {require(!marker.exists(),"cover_duration_cancelled")?;return Ok(observation);}
    huaidj_identity_cover::source_index::no_links(&folder)?;
    fs::create_dir_all(&folder).map_err(|e|e.to_string())?;
    let _directories=huaidj_audio_prepare::declared_owned_dirs(root,&folder)?;
    let mut cached=json!({"schema":CACHE_SCHEMA,"owned_workdir":root,"session":folder,"automatic_apply":false,
        "source_write":false,"rb_write":false,"row_sha256":key,"observation":observation});
    origin::seal_online_queue(root,&folder,&mut cached).map_err(|e|format!("{}:{}",e.reason,e.stage))?;
    let temp=staged_document(&folder,&key,&cached)?;
    if !publish_document(root,&folder,&temp,&path,&cached)? {
        let mut raced=read_cached(row,root,&folder,&path,&key,marker)?;
        remove_own_stage(&folder,&temp,&cached)?;
        raced["current_audio_read_attempts"]=observation["current_audio_read_attempts"].clone();
        raced["cache_publication_race_after_fresh_observation"]=json!(true);return Ok(raced);
    }
    // Preserve this immutable observation even when cancellation arrived during
    // publication. A later identical signed history can reuse it after checks.
    require(!marker.exists(),"cover_duration_cancelled")?;
    Ok(observation)
}
pub(super) fn cached_observe(row:&Value,root:&Path,dir:&Path,marker:&Path)->Result<Value> {
    cached_with(row,root,marker,||observe(row,root,dir,marker))
}

#[cfg(test)] mod tests {
    use super::*;
    /// Loud-skip guard for tests that need an owned on-disk scratch root.
    /// Set `MIXTAPE_TEST_DATA_ROOT` to a directory this suite may write into
    /// (example: `D:/mixtape-tests`); unset -> prints a SKIPPED notice and
    /// returns None. `MIXTAPE_TEST_DATA_ROOT_REQUIRED=1` fails instead.
    fn owned_root(case: &str) -> Option<PathBuf> {
        if let Some(value) = std::env::var_os("MIXTAPE_TEST_DATA_ROOT") {
            if !value.is_empty() {
                return Some(PathBuf::from(value));
            }
        }
        if std::env::var_os("MIXTAPE_TEST_DATA_ROOT_REQUIRED").as_deref()
            == Some(std::ffi::OsStr::new("1"))
        {
            panic!(
                "missing MIXTAPE_TEST_DATA_ROOT for {case}: set it to the owned scratch root (example: D:\\mixtape-tests)"
            );
        }
        eprintln!(
            "SKIPPED {case}: MIXTAPE_TEST_DATA_ROOT is not set.\n  \
             Set it to the owned scratch root this suite may write into, e.g.\n    \
             cmd.exe:    set \"MIXTAPE_TEST_DATA_ROOT=D:\\mixtape-tests\"\n    \
             PowerShell: $env:MIXTAPE_TEST_DATA_ROOT = 'D:\\mixtape-tests'\n  \
             With it unset these file-writing tests skip by design; set \
             MIXTAPE_TEST_DATA_ROOT_REQUIRED=1 to fail instead."
        );
        None
    }

    fn row() -> Value { json!({"path":"F:/owned/song.mp3","title":"Song (DJ Remix)","artist":"Artist","album":"Album","version":{"value":"DJ Remix"},"history":{"audio_snapshot_sha256":"a".repeat(64),"raw_metadata":{}}}) }
    fn proof() -> Value { json!({"schema":SCHEMA,"state":"available","source":{"path":"F:/owned/song.mp3","sha256":"a".repeat(64)},"tool":{"path":"F:/owned/scanner/ffprobe.exe","sha256":PROBE_SHA},"decoder":{"path":"F:/owned/scanner/ffmpeg.exe","sha256":DECODER_SHA},"probe":{"streams":[{"codec_type":"video","disposition":{"attached_pic":1},"duration":"999"},{"codec_type":"audio","sample_rate":"48000","channels":2,"duration":"123.5"}],"format":{"format_name":"mp3","duration":"123.5"}},"decoded":{"schema":"mixtape.decoded-audio-duration.v1","full_decode":true,"basis":"full_decoded_sample_count","sample_frames":5925888,"sample_rate_hz":48000,"channels":2,"packets":1450,"duration_ms":123456,"framehash_sha256":"c".repeat(64)},"duration_ms":123456,"basis":"full_decoded_sample_count","audio_read_attempts":2,"source_write":false,"rb_write":false}) }
    #[test] fn probe_only_checks_single_native_audio_not_estimated_duration() {
        let mut p = proof()["probe"].clone(); assert!(supported_probe(&p).is_ok());
        p["streams"][1]["duration"] = json!("NaN"); p["format"]["duration"] = json!(-1); assert!(supported_probe(&p).is_ok());
        p["format"]["format_name"] = json!("aac"); assert!(supported_probe(&p).is_ok());
        for format in ["hls", "concat", "mp3,hls", ""] { p["format"]["format_name"]=json!(format); assert!(supported_probe(&p).is_err()); }
        p = proof()["probe"].clone(); p["streams"].as_array_mut().unwrap().push(json!({"codec_type":"audio","duration":"123"})); assert!(supported_probe(&p).is_err());
        p = proof()["probe"].clone(); p["streams"][0]["disposition"]["attached_pic"]=json!(0); assert!(supported_probe(&p).is_err());
        p = proof()["probe"].clone(); p["streams"]=json!([{"codec_type":"video","disposition":{"attached_pic":1}}]); assert!(supported_probe(&p).is_err());
    }
    #[test] fn missing_duration_accepts_only_exact_source_tool_and_recomputed_proof() {
        let r = row(); let p = proof(); let m = query_metadata(&r, &p).unwrap();
        assert_eq!(m["duration_ms"], 123456); assert_eq!(m["title"], "Song (DJ Remix)"); assert_eq!(m["version"], "DJ Remix");
        for (field, value) in [("duration_ms",json!(123457)),("basis",json!("invented")),("audio_read_attempts",json!(0)),("source_write",json!(true))] { let mut v = p.clone(); v[field] = value; assert!(query_metadata(&r, &v).is_err()); }
        let mut v = p.clone(); v["source"]["sha256"] = json!("b".repeat(64)); assert!(query_metadata(&r, &v).is_err());
        let mut v = p.clone(); v["source"]["path"] = json!("F:/owned/other.mp3"); assert!(query_metadata(&r, &v).is_err());
        let mut v = p.clone(); v["tool"]["sha256"] = json!("b".repeat(64)); assert!(query_metadata(&r, &v).is_err());
        let mut v = p.clone(); v["decoder"]["sha256"] = json!("b".repeat(64)); assert!(query_metadata(&r, &v).is_err());
        let mut v = p.clone(); v["probe"]["streams"][1]["sample_rate"] = json!("44100"); assert!(query_metadata(&r, &v).is_err());
        let mut v = p.clone(); v["probe"]["streams"][1]["channels"] = json!(1); assert!(query_metadata(&r, &v).is_err());
        let mut v = p.clone(); v["decoded"]["sample_frames"] = json!(5925889); v["decoded"]["duration_ms"] = json!(42); assert!(query_metadata(&r, &v).is_err());
        let mut r = r; r["history"]["audio_snapshot_sha256"] = Value::Null; assert_eq!(query_metadata(&r,&p).unwrap()["duration_ms"],123456);
        r["history"]["audio_snapshot_sha256"]=json!("invalid");assert!(query_metadata(&r,&p).is_err());
    }
    #[test] fn valid_signed_seconds_win_and_legacy_metadata_only_is_unchanged() {
        let mut r = row(); assert!(query_metadata(&r, &Value::Null).unwrap()["duration_ms"].is_null());
        assert!(query_metadata(&r, &empty("unavailable", "missing", 0)).unwrap()["duration_ms"].is_null());
        r["history"]["raw_metadata"]["seconds"] = json!(200.0);
        assert_eq!(query_metadata(&r, &empty("not_needed", "known", 0)).unwrap()["duration_ms"], 200000);
        assert!(query_metadata(&r, &proof()).is_err());
        let a = Args::parse(&["cover-search","--inspect-duration","yes"].map(str::to_owned)).unwrap(); assert!(requested(&a).unwrap());
        let a = Args::parse(&["cover-search","--inspect-duration","maybe"].map(str::to_owned)).unwrap(); assert!(requested(&a).is_err());
    }
    fn cache_fixture()->Option<(PathBuf,PathBuf,Value,Value)> {
        static ID:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
        let base=owned_root("guided_cover_duration::cache_fixture")?;
        let root=base.join("cover-duration-cache-unit").join(format!("{}-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),ID.fetch_add(1,std::sync::atomic::Ordering::Relaxed)));
        fs::create_dir_all(&root).unwrap();let path=root.join("controlled-fixture.mp3");fs::write(&path,b"controlled injected duration proof; not decoded real audio").unwrap();
        let fact=ReadOnlyFile::open(&path).unwrap().fact();let mut row=row();row["path"]=json!(path);row["history"]["audio_snapshot_sha256"]=fact["sha256"].clone();
        let mut proof=proof();proof["source"]=fact;let marker=root.join("cancel.json");Some((root,marker,row,proof))
    }
    #[test] fn signed_cache_hit_revalidates_source_without_probe_or_decode() {
        let Some((root,marker,row,proof))=cache_fixture() else {return;};
        let first=cached_with(&row,&root,&marker,||Ok(proof)).unwrap();assert_eq!(first["current_audio_read_attempts"],2);assert_eq!(first["duration_cache_reused"],false);
        let second=cached_with(&row,&root,&marker,||panic!("cache hit must not probe or decode")).unwrap();
        assert_eq!(second["audio_read_attempts"],2);assert_eq!(second["current_audio_read_attempts"],0);assert_eq!(second["source_binding_revalidation_attempts"],1);assert_eq!(second["duration_cache_reused"],true);
        assert_eq!(query_metadata(&row,&second).unwrap()["duration_ms"],123456);
    }
    #[test] fn tampered_cache_is_rejected_without_falling_back_to_decoder() {
        let Some((root,marker,row,proof))=cache_fixture() else {return;};cached_with(&row,&root,&marker,||Ok(proof)).unwrap();
        let path=root.join("cover-duration-cache").join(format!("{}.json",row_key(&row).unwrap()));let mut value=read(&path).unwrap();
        value["observation"]["duration_ms"]=json!(123457);fs::write(&path,serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(cached_with(&row,&root,&marker,||panic!("tamper must not be a cache miss")).is_err());
    }
    #[test] fn changed_audio_hash_rejects_cached_duration_and_missing_audio_stays_held() {
        let Some((root,marker,row,proof))=cache_fixture() else {return;};cached_with(&row,&root,&marker,||Ok(proof)).unwrap();let source=Path::new(row["path"].as_str().unwrap());
        fs::write(source,b"changed controlled fixture").unwrap();
        assert_eq!(cached_with(&row,&root,&marker,||panic!("changed source must not be reprobed")).unwrap_err(),"cover_duration_cached_source_changed");
        fs::rename(source,root.join("changed-source-preserved.mp3")).unwrap();
        let held=cached_with(&row,&root,&marker,||panic!("missing cached source must stay unavailable")).unwrap();
        assert_eq!(held["state"],"unavailable");assert!(held["duration_ms"].is_null());assert_eq!(held["current_audio_read_attempts"],0);assert_eq!(held["source_binding_revalidation_attempts"],1);
    }
    #[test] fn cancellation_preserves_signed_observation_for_identical_history_resume() {
        let Some((root,marker,row,proof))=cache_fixture() else {return;};cached_with(&row,&root,&marker,||Ok(proof)).unwrap();
        let cache=root.join("cover-duration-cache").join(format!("{}.json",row_key(&row).unwrap()));let before=sha(&cache).unwrap();
        save(&marker,&json!({"cancel_requested":true})).unwrap();
        assert_eq!(cached_with(&row,&root,&marker,||panic!("cancelled work must not decode")).unwrap_err(),"cover_duration_cancelled");
        let mut known=row.clone();known["history"]["raw_metadata"]["seconds"]=json!(200.0);
        assert_eq!(observe(&known,&root,&root,&marker).unwrap_err(),"cover_duration_cancelled");
        let mut unknown=row.clone();unknown["history"]["audio_snapshot_sha256"]=Value::Null;
        assert_eq!(observe(&unknown,&root,&root,&marker).unwrap_err(),"cover_duration_cancelled");
        fs::rename(&marker,root.join("cancel-preserved.json")).unwrap();
        let resumed=cached_with(&row,&root,&marker,||panic!("resume after cancellation must reuse prior observation")).unwrap();
        assert_eq!(resumed["duration_cache_reused"],true);assert_eq!(resumed["current_audio_read_attempts"],0);assert_eq!(sha(&cache).unwrap(),before);
    }
    #[test] fn completed_observation_is_cached_when_cancel_arrives_before_publication() {
        let Some((root,marker,row,proof))=cache_fixture() else {return;};
        let stopped=cached_with(&row,&root,&marker,||{save(&marker,&json!({"cancel_requested":true}))?;Ok(proof)});
        assert_eq!(stopped.unwrap_err(),"cover_duration_cancelled");
        let cache=root.join("cover-duration-cache").join(format!("{}.json",row_key(&row).unwrap()));assert!(cache.is_file());
        fs::rename(&marker,root.join("cancel-preserved.json")).unwrap();
        let resumed=cached_with(&row,&root,&marker,||panic!("completed cancelled observation must not be decoded again")).unwrap();
        assert_eq!(resumed["duration_cache_reused"],true);assert_eq!(resumed["current_audio_read_attempts"],0);
    }
    #[test] fn normal_unknown_history_derives_signed_current_source_hash_then_reuses_it() {
        let Some((root,marker,mut row,proof))=cache_fixture() else {return;};row["history"]["audio_snapshot_sha256"]=Value::Null;
        let produced=std::sync::atomic::AtomicBool::new(false);
        let first=cached_with(&row,&root,&marker,||{produced.store(true,std::sync::atomic::Ordering::Relaxed);Ok(proof)}).unwrap();
        assert!(produced.load(std::sync::atomic::Ordering::Relaxed));assert_eq!(first["state"],"available");
        assert_eq!(first["source"]["sha256"],ReadOnlyFile::open(Path::new(row["path"].as_str().unwrap())).unwrap().fact()["sha256"]);
        let resumed=cached_with(&row,&root,&marker,||panic!("normal unknown-history row must reuse derived signed source hash")).unwrap();
        assert_eq!(resumed["current_audio_read_attempts"],0);assert_eq!(resumed["source_binding_revalidation_attempts"],1);
        let mut invalid=row.clone();invalid["history"]["audio_snapshot_sha256"]=json!("broken");
        assert_eq!(query_metadata(&invalid,&first).unwrap_err(),"cover_duration_invalid_historical_snapshot");
        assert_eq!(observe(&invalid,&root,&root,&marker).unwrap_err(),"cover_duration_invalid_historical_snapshot");
        let mut conflict=row;conflict["history"]["audio_snapshot_sha256"]=json!("d".repeat(64));
        assert!(query_metadata(&conflict,&first).is_err());
        assert_eq!(observe(&conflict,&root,&root,&marker).unwrap_err(),"cover_duration_source_snapshot_changed");
    }
    fn signed_cache_value(root:&Path,folder:&Path,row:&Value,proof:Value)->Value {
        let mut value=json!({"schema":CACHE_SCHEMA,"owned_workdir":root,"session":folder,"automatic_apply":false,"source_write":false,"rb_write":false,"row_sha256":row_key(row).unwrap(),"observation":current_cost(proof)});
        origin::seal_online_queue(root,folder,&mut value).unwrap();value
    }
    #[test] fn interrupted_temp_never_exposes_final_cache_and_does_not_poison_resume() {
        let Some((root,marker,row,proof))=cache_fixture() else {return;};let folder=root.join("cover-duration-cache");fs::create_dir(&folder).unwrap();
        let final_path=folder.join(format!("{}.json",row_key(&row).unwrap()));let abandoned=folder.join("abandoned-interrupted.tmp");
        fs::write(&abandoned,b"{\"schema\":\"incomplete").unwrap();assert!(!final_path.exists());
        let value=signed_cache_value(&root,&folder,&row,proof);let completed=staged_document(&folder,&row_key(&row).unwrap(),&value).unwrap();
        assert!(!final_path.exists());assert!(abandoned.is_file());
        assert!(publish_document(&root,&folder,&completed,&final_path,&value).unwrap());assert!(!completed.exists());
        let readback=read_cached(&row,&root,&folder,&final_path,&row_key(&row).unwrap(),&marker).unwrap();assert_eq!(readback["state"],"available");
        assert_eq!(fs::read(&abandoned).unwrap(),b"{\"schema\":\"incomplete");
    }
    #[test] fn two_completed_publishers_never_overwrite_a_readable_signed_winner() {
        let Some((root,marker,row,proof))=cache_fixture() else {return;};let folder=root.join("cover-duration-cache");fs::create_dir(&folder).unwrap();
        let key=row_key(&row).unwrap();let final_path=folder.join(format!("{key}.json"));
        let winner=signed_cache_value(&root,&folder,&row,proof.clone());let first=staged_document(&folder,&key,&winner).unwrap();
        let mut loser=signed_cache_value(&root,&folder,&row,proof);loser["competing_test_writer"]=json!(true);origin::seal_online_queue(&root,&folder,&mut loser).unwrap();
        let second=staged_document(&folder,&key,&loser).unwrap();assert!(!final_path.exists());
        assert!(publish_document(&root,&folder,&first,&final_path,&winner).unwrap());let original_sha=sha(&final_path).unwrap();
        assert!(!publish_document(&root,&folder,&second,&final_path,&loser).unwrap());assert_eq!(sha(&final_path).unwrap(),original_sha);
        assert_eq!(read(&final_path).unwrap(),winner);assert_eq!(read_cached(&row,&root,&folder,&final_path,&key,&marker).unwrap()["state"],"available");
        remove_own_stage(&folder,&second,&loser).unwrap();assert!(!second.exists());assert_eq!(sha(&final_path).unwrap(),original_sha);
    }
}
