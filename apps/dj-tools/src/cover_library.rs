//! Desktop adapter for the direct cover-library write.
//!
//! The reviewed scan (`cover_auto`) stays the decision maker: this module only
//! turns its pending selections into an owned request for the shared writer,
//! which renders the three rekordbox artwork sizes and sets
//! `djmdContent.ImagePath` after a fresh backup and a re-checked CAS. No new
//! copies of the music are created; the audio files are never opened for write.
use super::*;

fn one<'a>(rows: &'a [Value], object_ref: &str) -> Result<&'a Value> {
    let found = rows.iter().filter(|r| r["object_ref"] == object_ref).collect::<Vec<_>>();
    if found.len() != 1 {
        return Err("封面曲目身份不唯一，请重新扫描".into());
    }
    Ok(found[0])
}

/// Everything that would be written right now: one entry per pending item whose
/// reviewed selection still re-derives to the same image and the same current
/// audio bytes. The UI shows the count; the writer re-checks all of it.
pub(super) fn plan(c: &Controller) -> Result<Vec<Value>> {
    let report = c.last.as_ref().ok_or("请先扫描缺失封面")?;
    if report["adapter_task"] != "cover" {
        return Err("当前页面不是封面清单，请先扫描缺失封面".into());
    }
    let items = report["automatic_cover"]["items"].as_array().ok_or("封面扫描结果缺失")?;
    let objects = report["objects"].as_array().ok_or("封面曲目清单缺失")?;
    let mut changes = vec![];
    for item in items.iter().filter(|i| i["state"] == "pending") {
        let object_ref = item["selection"]["object_ref"].as_str().ok_or("封面曲目身份缺失")?;
        if cover_auto::selection(report, object_ref).is_err() {
            continue;
        }
        let row = one(objects, object_ref)?;
        let checked = cover_auto::inspected(report, object_ref)?;
        let entry = one(
            report["local_index"]["entries"].as_array().ok_or("封面候选清单缺失")?,
            object_ref,
        )?;
        let candidate = entry["candidates"]
            .as_array()
            .and_then(|a| a.get(item["selection"]["candidate"].as_u64()? as usize))
            .ok_or("封面候选已变化，请重新扫描")?;
        changes.push(json!({
            "object_ref":object_ref,
            "track_id":row["track_id"],
            "uuid":row["uuid"],
            "title":row["title"],
            "artist":row["artist"],
            "id":row["track_id"],
            "audio":row["path"],
            "audio_sha256":checked["source_sha256"],
            "source_image":candidate["image"]["path"],
            "source_image_sha256":candidate["image"]["sha256"],
            "image_sha256":item["selection"]["image_sha256"]
        }));
    }
    Ok(changes)
}

pub(super) fn write(c: &mut Controller, expected: &str, emit: &dyn Fn(Value)) -> Result<()> {
    if !matches!(c.tool, Tool::Prepare) {
        return Err("封面补全请使用音频准备工具".into());
    }
    let report = c.last.clone().ok_or("请先扫描缺失封面")?;
    // The scan binding (policy + scope + choices + inspection) must still hold.
    cover_auto::verify(&report).map_err(|e| e.to_string())?;
    if report["automatic_cover"]["scan_sha256"] != json!(expected) {
        return Err("封面扫描结果已变化，请重新扫描后再写入".into());
    }
    let changes = plan(c)?;
    if changes.is_empty() {
        return Err("没有可写入的封面：先扫描缺失封面，或先确认要用的图片".into());
    }
    let library = c.library.as_ref().ok_or("请先读取曲库")?;
    let database = library["database"].as_str().ok_or("曲库位置尚未读取")?;
    let database_sha256 = library["database_sha256"].as_str().ok_or("曲库资料尚未核验")?;
    let library_dir = Path::new(database).parent().ok_or("曲库目录缺失")?;
    let root = c.job(&c.state.join("封面写库"))?;
    let request = json!({
        "schema":"mixtape.cover-library-write-request.v1",
        "owned_workdir":root,
        "library":library_dir,
        "mode":"configured_library",
        "database_sha256":database_sha256,
        // The guided layer owns the session and rewrites this path; it must
        // still parse as an owned absolute path here.
        "output":root.join("write"),
        "ffmpeg":Value::Null,
        "ffmpeg_sha256":Value::Null,
        "changes":changes.iter().map(|change|json!({
            "id":change["track_id"],
            "uuid":change["uuid"],
            "audio":change["audio"],
            "audio_sha256":change["audio_sha256"],
            "source_image":change["source_image"],
            "source_image_sha256":change["source_image_sha256"]
        })).collect::<Vec<_>>()
    });
    let path = root.join("cover-library-write-request.json");
    huaidj_batch_workflow::save(&path, &request)?;
    emit(json!({"phase":"cover_write","message":format!("正在把 {} 首封面写进 rekordbox 曲库：写前备份、单写者、写完回读；原音乐文件不改动。",changes.len()),"progress":{"phase":"cover_write","current":0,"total":changes.len(),"label":"准备写入"}}));
    let result = c.call(
        "cover-library-write",
        &root,
        &[
            "--request".into(),
            path.to_string_lossy().into_owned(),
            "--request-sha".into(),
            huaidj_batch_workflow::file_hash(&path)?,
        ],
        emit,
    )?;
    let mut next = report;
    let written = result["updates"].as_array().map_or(0, Vec::len);
    let cancelled = result["status"] == "cancelled_before_write";
    if !cancelled && written != changes.len() {
        return Err("封面写库没有完成全部曲目，请查看处理记录".into());
    }
    let written_ids = result["updates"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|u| u["id"].as_str().map(str::to_owned))
        .collect::<std::collections::BTreeSet<_>>();
    for item in next["automatic_cover"]["items"]
        .as_array_mut()
        .ok_or("封面扫描结果缺失")?
    {
        if item["state"] != "pending" {
            continue;
        }
        if let Some(id) = item["selection"]["track_id"].as_str().filter(|id| written_ids.contains(*id)) {
            let _ = id;
            item["state"] = json!("written_to_library");
        }
    }
    next["cover_library_write"] = json!({
        "schema":result["schema"],
        "status":result["status"],
        "written":written,
        "planned":changes.len(),
        "database_sha256_before":result["database_sha256_before"],
        "database_sha256_after":result["database_sha256_after"],
        "backup":result["backup"],
        "readback":result["readback"],
        "assets":result["updates"].as_array().into_iter().flatten().flat_map(|u|u["assets"].as_array().into_iter().flatten().cloned()).collect::<Vec<_>>(),
        "orphan_artwork":result["orphan_artwork"],
        "single_writer_pid":result["single_writer_pid"],
        "original_library_write":result["original_library_write"],
        "rb_write":result["rb_write"],
        "source_write":result["source_write"],
        "audio_write":result["audio_write"]
    });
    next["summary_text"] = result["summary_text"].clone();
    c.last = Some(next);
    cover_queue::checkpoint(c)
}
