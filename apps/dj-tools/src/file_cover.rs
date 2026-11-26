//! Display bound pictures, then explicitly preview and create one owned copy.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_conversion_core::{dj_unpack, ncm, CancellationScope};
fn require(ok: bool, message: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(message.into())
    }
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .ok_or_else(|| format!("本地封面资料缺失：{k}"))
}
fn pinned(v: &Value) -> Result<ReadOnlyFile> {
    let p = ReadOnlyFile::open(Path::new(text(v, "path")?))?;
    require(
        p.fact()["sha256"] == v["sha256"],
        "图片、音乐或解码记录已变化，请重新读取",
    )?;
    Ok(p)
}
pub(super) fn check(c: &Controller) -> Result<Value> {
    require(
        matches!(c.tool, Tool::Prepare),
        "本地封面请使用音频准备工具",
    )?;
    let shown = c.last.as_ref().ok_or("请先读取本地封面")?;
    require(
        shown["adapter_task"] == "filecovers" && shown["cover_preparation"].is_null(),
        "本次封面任务已变化",
    )?;
    let dir = Path::new(text(shown, "session")?);
    huaidj_audio_prepare::validate_owned_output(&c.state, dir)?;
    let doc = ReadOnlyFile::open(&dir.join("user-report.json"))?;
    require(
        doc.fact()["sha256"] == shown["report_sha256"],
        "本地封面结果已变化",
    )?;
    let report = doc.json()?;
    require(
        report["items"] == shown["items"]
            && report["session"] == shown["session"]
            && report["source_write"] == false
            && report["rb_write"] == false,
        "本地封面结果绑定不一致",
    )?;
    let request = pinned(&report["request"])?;
    require(
        report["request"]["path"] == json!(dir.join("request.json")),
        "本地封面请求位置变化",
    )?;
    let q = request.json()?;
    require(
        q["schema"] == "mixtape.file-cover-request.v1",
        "本地封面请求不支持",
    )?;
    let _scope = CancellationScope::new(None);
    for row in report["items"].as_array().ok_or("封面清单未完成")? {
        let source = pinned(&row["source"])?;
        require(
            source.fact() == row["source"]
                && q["sources"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|p| p == &row["source"]["path"]))
                && c.files.iter().any(|p| json!(p) == row["source"]["path"]),
            "封面曲目不在已添加的范围",
        )?;
        if let Some(image) = row["image"].as_object() {
            let ip = Path::new(image["path"].as_str().ok_or("图片位置缺失")?);
            huaidj_audio_prepare::validate_owned_output(dir, ip)?;
            let art = pinned(&row["image"])?;
            require(
                huaidj_identity_cover::validate_image(&art.raw_limit(8 * 1024 * 1024)?).is_some(),
                "图片格式检查失败",
            )?;
            art.check()?;
        }
        let b = &row["decoded_source"];
        if b.is_object() {
            require(
                b["schema"] == "mixtape.file-cover-decoded-source.v1"
                    && b["source_fact"] == row["source"],
                "解码与原音乐关联变化",
            )?;
            let decoded = pinned(&b["decoded_fact"])?;
            let receipt = pinned(&b["receipt"])?;
            huaidj_audio_prepare::validate_owned_output(
                dir,
                Path::new(text(&b["decoded_fact"], "path")?),
            )?;
            huaidj_audio_prepare::validate_owned_output(
                dir,
                Path::new(text(&b["receipt"], "path")?),
            )?;
            require(decoded.fact() == b["decoded_fact"], "解码内容身份变化")?;
            let source_path = Path::new(text(&row["source"], "path")?);
            let receipt_path = Path::new(text(&b["receipt"], "path")?);
            if b["container"] == "NCM" {
                ncm::verify(
                    source_path,
                    &ncm::receipt(receipt_path).map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?;
            } else {
                require(b["keys"] == q["key_inputs"], "解码密钥关联变化")?;
                let mut keys = vec![];
                for key in ["key_file", "key_database"] {
                    if b["keys"][key].is_object() {
                        let p = pinned(&b["keys"][key])?;
                        require(p.fact() == b["keys"][key], "密钥身份已变化")?;
                        keys.push(p);
                    }
                }
                dj_unpack::verify(
                    source_path,
                    &dj_unpack::receipt(receipt_path).map_err(|e| e.to_string())?,
                    b["keys"]["key_file"]["path"].as_str().map(Path::new),
                    b["keys"]["key_database"]["path"].as_str().map(Path::new),
                )
                .map_err(|e| e.to_string())?;
                for p in keys {
                    p.check()?;
                }
            }
            decoded.check()?;
            receipt.check()?;
        }
        source.check()?;
    }
    doc.check()?;
    request.check()?;
    Ok(report)
}
pub(super) fn preview(c: &Controller, key: usize) -> Result<Value> {
    let path = c.selected(&[key])?.remove(0);
    let report = check(c)?;
    let rows = report["items"].as_array().ok_or("封面清单未完成")?;
    let matching: Vec<_> = rows
        .iter()
        .filter(|r| r["source"]["path"] == json!(path))
        .collect();
    require(matching.len() == 1, "本地封面曲目不唯一")?;
    let row = matching[0];
    require(
        row["state"] == "review_required",
        "这首音乐暂时没有可显示的本地封面",
    )?;
    let art = pinned(&row["image"])?;
    let bytes = art.raw_limit(8 * 1024 * 1024)?;
    let id = format!(
        "file-image-{}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos(),
        std::process::id()
    );
    art.check()?;
    Ok(
        json!({"file_key":key,"request_id":id,"sha256":row["image"]["sha256"],"mime":row["image"]["mime"],
        "url":format!("data:{};base64,{}",text(&row["image"],"mime")?,base64::engine::general_purpose::STANDARD.encode(bytes)),
        "source":row["source"],"image":row["image"],"role":"source_image","verified_identifier":false}),
    )
}
pub(super) fn prepare(c: &Controller, image: &Value, emit: &dyn Fn(Value)) -> Result<Value> {
    let report = check(c)?;
    let key = image["file_key"].as_u64().ok_or("所选曲目缺失")? as usize;
    let path = c.selected(&[key])?.remove(0);
    let matching: Vec<_> = report["items"]
        .as_array()
        .ok_or("封面清单缺失")?
        .iter()
        .filter(|r| r["source"]["path"] == json!(path) && r["image"]["sha256"] == image["sha256"])
        .collect();
    require(
        matching.len() == 1
            && matching[0]["source"] == image["source"]
            && matching[0]["image"] == image["image"],
        "已查看的图片与音乐关联已变化",
    )?;
    let request = pinned(&report["request"])?;
    require(
        request.json()?["key_inputs"] == provided_keys::facts(c.provided_key.as_ref()),
        "歌曲密钥选择已变化，请重新读取本地封面",
    )?;
    let (mut args, _keys) = provided_keys::args(c.provided_key.as_ref())?;
    let art = pinned(&image["image"])?;
    let source = pinned(&image["source"])?;
    if c.cancel.load(Ordering::SeqCst) {
        return Err("已停止，尚未准备封面副本".into());
    }
    let root = c.job(&c.output)?;
    args.extend([
        "--source".into(),
        path.to_string_lossy().into_owned(),
        "--preset".into(),
        "Original".into(),
        "--artwork".into(),
        text(&image["image"], "path")?.into(),
        "--review".into(),
        "用户查看并确认文件内图片，仅用于原音乐的新副本；录音与发行身份尚未验证".into(),
    ]);
    let mut preview = c.call("prepare", &root, &args, emit)?;
    source.check()?;
    art.check()?;
    request.check()?;
    preview["adapter_task"] = json!("filecovers");
    preview["cover_preparation"] = json!("preview");
    preview["selected_file_cover"] = image.clone();
    preview["summary_text"] =
        json!("已准备带封面的新副本，保留原编码。确认后创建，原文件保持只读。");
    Ok(preview)
}
pub(super) fn apply(c: &Controller, expected: &str, emit: &dyn Fn(Value)) -> Result<Value> {
    let (_key_args,_key_pins)=provided_keys::args(c.provided_key.as_ref())?;
    let report = c.last.as_ref().ok_or("请先准备封面副本预览")?;
    require(
        report["adapter_task"] == "filecovers"
            && report["cover_preparation"] == "preview"
            && report["preview_sha256"] == expected,
        "本地封面预览已变化或已处理",
    )?;
    let dir = Path::new(text(report, "preview")?);
    huaidj_audio_prepare::validate_owned_output(&c.output, dir)?;
    let image = &report["selected_file_cover"];
    let source = pinned(&image["source"])?;
    let art = pinned(&image["image"])?;
    if c.cancel.load(Ordering::SeqCst) {
        return Err("已停止，尚未创建音乐副本".into());
    }
    let root = dir.parent().ok_or("封面任务目录缺失")?;
    let mut result = c.call(
        "apply",
        root,
        &[
            "--preview".into(),
            dir.to_string_lossy().into_owned(),
            "--preview-sha".into(),
            expected.into(),
        ],
        emit,
    )?;
    result["adapter_task"] = json!("cover");
    export_outputs(&mut result, root, &c.cancel)?;
    result["adapter_task"] = json!("filecovers");
    result["cover_preparation"] = json!("finished");
    result["selected_file_cover"] = image.clone();
    source.check()?;
    art.check()?;
    Ok(result)
}
