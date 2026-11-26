// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded display of owned, SHA-checked artwork. Never reads music or applies it.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;

const ITEM_LIMIT: usize = 32;
const IMAGE_LIMIT: usize = 1024 * 1024;
const TOTAL_LIMIT: usize = 4 * 1024 * 1024;

fn image(c: &Controller, saved: &Value, remaining: usize) -> Result<(Value, usize)> {
    let path = Path::new(saved["path"].as_str().ok_or("封面位置尚未核验")?);
    huaidj_audio_prepare::validate_owned_output(&c.state, path)?;
    if fs::metadata(path).map_err(|e|e.to_string())?.len() > IMAGE_LIMIT.min(remaining) as u64 {
        return Err("这张图片将在查看时读取".into());
    }
    let pin = ReadOnlyFile::open(path)?;
    if !saved["sha256"].is_string() || pin.fact()["sha256"] != saved["sha256"] {
        return Err("封面内容已变化，请重新查看".into());
    }
    let bytes = pin.raw_limit(IMAGE_LIMIT.min(remaining) as u64)?;
    let (mime, width, height) = huaidj_identity_cover::validate_image(&bytes)
        .ok_or("封面格式尚未核验")?;
    pin.check()?;
    Ok((json!({"image_sha256":saved["sha256"],"mime":mime,"width":width,"height":height,
        "url":format!("data:{mime};base64,{}",base64::engine::general_purpose::STANDARD.encode(&bytes)),
        "recording_identity":"unknown","review_only":true}), bytes.len()))
}

pub(super) fn snapshot(c: &Controller) -> Value {
    let mut result = json!({"items":[],"held":[],"audio_read_attempts":0,"network_requests":0,
        "source_write":false,"rb_write":false,"automatic_apply":false});
    let Some(report) = c.last.as_ref().filter(|r|r["adapter_task"]=="cover") else {return result;};
    let Some(library) = c.library.as_ref() else {return result;};
    if report["adapter_database_sha256"]!=library["database_sha256"]
        || report["adapter_playlist_id"]!=library["worklist_scope"]["playlist_id"]
        || report["inventory"]!=library["inventory"] {return result;}
    let mut selected = vec![];
    let copy = &report["selected_cover"];
    if copy["object_ref"].is_string() && copy["audio"]["path"].is_string() && copy["image"].is_object() {
        selected.push((copy["object_ref"].clone(),copy["audio"]["path"].clone(),copy["image"].clone()));
    } else {
        for entry in report["local_index"]["entries"].as_array().into_iter().flatten().take(100) {
            let rows = report["objects"].as_array().into_iter().flatten()
                .filter(|r|r["object_ref"]==entry["object_ref"]).collect::<Vec<_>>();
            if rows.len()!=1 || rows[0]["history"]["excluded"]!=false {continue;}
            let candidates = entry["candidates"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            // Multiple candidates need explicit comparison; never pick one for display.
            if candidates.len()!=1 || candidates[0]["state"]!="review_required" {continue;}
            selected.push((entry["object_ref"].clone(),rows[0]["path"].clone(),candidates[0]["image"].clone()));
        }
    }
    let mut remaining = TOTAL_LIMIT;
    for (object_ref, source_path, saved) in selected.into_iter().take(ITEM_LIMIT) {
        match image(c,&saved,remaining) {
            Ok((mut thumb, used)) => {
                remaining -= used;thumb["object_ref"]=object_ref;thumb["source_path"]=source_path;
                result["items"].as_array_mut().unwrap().push(thumb);
            },
            Err(reason) => result["held"].as_array_mut().unwrap().push(json!({"object_ref":object_ref,"reason":reason})),
        }
    }
    result
}

#[cfg(test)] mod tests {
    use super::*;
    fn fixture() -> (Controller,PathBuf) {
        let root=std::env::temp_dir().join(format!("cover-display-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let backend=root.join("backend.exe");fs::write(&backend,b"nonexecuted generated fixture").unwrap();
        let mut c=Controller::new(Tool::Prepare,backend,root).unwrap();
        let dir=c.job(&c.state.join("资料库封面")).unwrap();let path=dir.join("artwork.png");
        fs::write(&path,base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aCfoAAAAASUVORK5CYII=").unwrap()).unwrap();
        c.library=Some(json!({"database_sha256":"snapshot","inventory":"inventory","worklist_scope":{"playlist_id":"playlist"}}));
        c.last=Some(json!({"adapter_task":"cover","adapter_database_sha256":"snapshot","inventory":"inventory","adapter_playlist_id":"playlist",
            "objects":[{"object_ref":"track","path":c.state.join("absent.ncm"),"history":{"excluded":false}}],
            "local_index":{"entries":[{"object_ref":"track","candidates":[{"state":"review_required","image":ReadOnlyFile::open(&path).unwrap().fact()}]}]}}));
        (c,path)
    }
    #[test] fn owned_artwork_is_displayable_without_music_or_execution_authority() {
        let(c,_)=fixture();let before=c.last.clone();let result=snapshot(&c);
        assert_eq!(result["items"].as_array().unwrap().len(),1);assert_eq!(result["items"][0]["width"],1);
        assert_eq!(result["items"][0]["review_only"],true);assert_eq!(result["items"][0]["recording_identity"],"unknown");
        assert_eq!(result["audio_read_attempts"],0);assert_eq!(result["network_requests"],0);assert_eq!(result["automatic_apply"],false);
        assert!(!Path::new(c.last.as_ref().unwrap()["objects"][0]["path"].as_str().unwrap()).exists());assert_eq!(c.last,before);
    }
    #[test] fn altered_or_foreign_artwork_never_enters_display_payload() {
        let(mut c,path)=fixture();fs::write(&path,b"changed after indexing").unwrap();let result=snapshot(&c);
        assert_eq!(result["items"],json!([]));assert_eq!(result["held"].as_array().unwrap().len(),1);
        c.last.as_mut().unwrap()["local_index"]["entries"][0]["candidates"][0]["image"]["path"]=json!(c.state.parent().unwrap().join("foreign.png"));
        assert_eq!(snapshot(&c)["items"],json!([]));
    }
    #[test] fn exclusion_ambiguity_and_scope_change_prevent_automatic_image_read() {
        let(mut c,path)=fixture();fs::write(path,b"invalid bytes prove the image is not read").unwrap();
        c.last.as_mut().unwrap()["objects"][0]["history"]["excluded"]=json!(true);let result=snapshot(&c);
        assert_eq!(result["items"],json!([]));assert_eq!(result["held"],json!([]));
        c.last.as_mut().unwrap()["objects"][0]["history"]["excluded"]=json!(false);
        let item=c.last.as_ref().unwrap()["local_index"]["entries"][0]["candidates"][0].clone();
        c.last.as_mut().unwrap()["local_index"]["entries"][0]["candidates"].as_array_mut().unwrap().push(item);
        assert_eq!(snapshot(&c)["held"],json!([]));
        c.library.as_mut().unwrap()["worklist_scope"]["playlist_id"]=json!("other");assert_eq!(snapshot(&c)["items"],json!([]));
    }
}
