// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed, hash-bound reuse of the separately delivered Rust Curator. This
//! bridge measures and reviews suggestions. Database writes require a separate,
//! target-bound confirmation, and reuse Curator's backup/CAS/readback writer.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

pub(crate) const CLI_SHA: &str = "9e923e0f8deed5d7aefa19c86474d83dbebbbdd82cdfa264e2c242bbf15b13f7";
pub(crate) const MANIFEST_SHA: &str = "8f0bd66a2dba3a0c328b4745c97040ed754fa586d33aad97ce0f977178b096ee";
const FFMPEG_SHA: &str = "05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740";
const LIMIT: u64 = 32 * 1024 * 1024;

struct Service {
    exe: PathBuf,
    ffmpeg: PathBuf,
    pins: Vec<ReadOnlyFile>,
}
impl Service {
    fn load(backend: &Path) -> Result<Self> {
        let base = backend.parent().ok_or("后台工具位置无效")?;
        let exe = base.join("tools/curator/MixtapeCuratorCli.exe");
        let manifest = base.join("tools/curator/PACKAGE_MANIFEST.json");
        let ffmpeg = base.join("tools/scan/ffmpeg.exe");
        let mut pins = vec![];
        for (p, sha) in [(&exe, CLI_SHA), (&manifest, MANIFEST_SHA), (&ffmpeg, FFMPEG_SHA)] {
            huaidj_conversion_outcome::validate_local_path(p)?;
            huaidj_identity_cover::source_index::no_links(p)?;
            let pin = ReadOnlyFile::open(p)
                .map_err(|_| "整理组件尚未完整安装，请更新整套 坏DJ工具箱 后重试。")?;
            if pin.fact()["sha256"] != sha {
                return Err("整理组件版本已变化，请更新整套工具；当前曲库保持原样。".into());
            }
            pins.push(pin);
        }
        let s = Self { exe, ffmpeg, pins };
        s.check()?;
        Ok(s)
    }
    fn check(&self) -> Result<()> {
        for p in &self.pins { p.check()?; }
        Ok(())
    }
    fn call(&self, args: &[String], cancel: &Arc<AtomicBool>, marker: Option<&Path>, emit: &dyn Fn(Value)) -> Result<Value> {
        self.check()?;
        if cancel.load(Ordering::SeqCst) { return Err("处理已停止，已保存结果保留。".into()); }
        let mut command = Command::new(&self.exe);
        command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)] {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command.spawn().map_err(|e| format!("整理组件未启动：{e}"))?;
        // Drain both pipes even after a size limit. A full pipe must not deadlock
        // cancellation or turn a large report into a successful partial result.
        fn drain(mut stream: impl Read) -> std::io::Result<Vec<u8>> {
            let mut raw = vec![];
            stream.by_ref().take(LIMIT + 1).read_to_end(&mut raw)?;
            std::io::copy(&mut stream, &mut std::io::sink())?;
            Ok(raw)
        }
        let out = child.stdout.take().ok_or("整理组件输出不可用")?;
        let err = child.stderr.take().ok_or("整理组件状态不可用")?;
        let out = std::thread::spawn(move || drain(out));
        let err = std::thread::spawn(move || drain(err));
        let mut cancelled = false;
        let status = loop {
            if let Some(s) = child.try_wait().map_err(|e| e.to_string())? { break s; }
            if cancel.load(Ordering::SeqCst) && !cancelled {
                if let Some(p) = marker {
                    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(p).map_err(|e|e.to_string())?;
                    file.write_all(b"cancel").map_err(|e|e.to_string())?;
                }
                cancelled = true;
                emit(json!({"phase":"stopping","message":"正在保存已完成的整理结果；未处理音乐保持原样。"}));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        let stdout = out.join().map_err(|_| "整理结果读取失败")?.map_err(|e|e.to_string())?;
        let stderr = err.join().map_err(|_| "整理状态读取失败")?.map_err(|e|e.to_string())?;
        self.check()?;
        if stdout.len() as u64 > LIMIT || stderr.len() as u64 > LIMIT {
            return Err("整理结果过大，请按歌单分批处理；已生成记录保留。".into());
        }
        if !status.success() {
            let reason = serde_json::from_slice::<Value>(&stderr).ok()
                .and_then(|v| v["error"].as_str().map(str::to_owned)).unwrap_or_else(|| "查看已保存处理记录".into());
            return Err(format!("整理未完成：{reason}"));
        }
        serde_json::from_slice(&stdout).map_err(|_| "整理结果无法核验，当前曲库保持原样。".into())
    }
}

pub(super) fn check(backend: &Path) -> Result<Value> {
    let s = Service::load(backend)?;
    Ok(json!({"version":"0.3.4","cli":s.pins[0].fact(),"manifest":s.pins[1].fact(),"ffmpeg":s.pins[2].fact(),"model_assets_loaded":false,"native_window_created":false}))
}
fn read(path: &Path) -> Result<(Value, ReadOnlyFile)> {
    let pin = ReadOnlyFile::open(path)?;
    let raw = pin.organization_document_bytes().map_err(|e| if e == "document_limit" {
        "资料库保护记录超过当前 128 MiB 上限；已生成记录保留，原曲库未修改。".to_owned()
    } else { e })?;
    let v = serde_json::from_slice(&raw).map_err(|_| "整理记录无法读取")?;
    pin.check()?;
    Ok((v, pin))
}
fn save_new(path: &Path, value: &Value) -> Result<()> {
    // Records are staged as a sibling `.tmp` and published with one rename: a
    // crash, a full disk or a killed process can no longer leave a truncated
    // record under its real name, and the retry is no longer stuck on
    // `AlreadyExists` (B2 M-4/M-12). The target must be an absolute local path
    // outside every reparse point, and the directory has to exist: no write may
    // escape the validated record tree.
    huaidj_conversion_outcome::validate_local_path(path)?;
    huaidj_identity_cover::source_index::no_links(path)?;
    if !path.parent().is_some_and(|parent| parent.is_dir()) {
        return Err("记录目录不存在，未写入任何内容。".into());
    }
    let bytes=serde_json::to_vec_pretty(value).map_err(|e|e.to_string())?;
    huaidj_rekordbox_scope::document::save_bytes(path,&bytes).map_err(|e|e.to_string())
}
fn path_arg(p: &Path) -> String { p.to_string_lossy().into_owned() }

// Keep existing exclusion and ambiguous-membership decisions. Passing an
// explicit track list prevents the second tool from silently widening scope.
fn selection(library: &Value, playlist: Option<&str>) -> Result<Value> {
    let scope = &library["worklist_scope"];
    if scope["schema"] != "mixtape.library-worklist-scope.v1" || scope["playlist_id"] != json!(playlist) {
        return Err("歌单范围已变化，请重新选择后分析。".into());
    }
    let ids = scope["eligible_ids"].as_array().ok_or("音乐范围未核验")?;
    let unique = ids.iter().filter_map(Value::as_str).collect::<BTreeSet<_>>();
    if unique.is_empty() || unique.len() != ids.len() || ids.len() > 100000 {
        return Err("当前范围没有可核验音乐，或范围存在重复记录。".into());
    }
    Ok(json!({"all":false,"track_ids":ids,"playlist_ids":[],"playlist_names":[],"folder_ids":[]}))
}
fn fields(plan: &Value) -> Result<Vec<Value>> {
    if plan["schema"] != "mixtape.curation-plan.v1" { return Err("整理预览版本不符".into()); }
    let mut out = vec![];
    for change in plan["changes"].as_array().ok_or("整理预览缺少字段")? {
        for (field, after) in change["after"].as_object().ok_or("整理预览字段无效")? {
            if !["Rating", "Commnt"].contains(&field.as_str()) { return Err("此入口仅支持星级与备注建议".into()); }
            out.push(json!({"id":change["id"],"title":change["before"]["Title"],"field":field,"before":change["before"][field],"after":after}));
        }
        if change["tags"].as_array().is_some_and(|v|!v.is_empty()) { return Err("风格模型尚未接入此入口".into()); }
    }
    Ok(out)
}

// These are explicit personal classification choices, not verified release
// evidence. Curator remains the only DB writer, with its original guards.
fn style_plan(snapshot:&Value, report:&Value)->Result<Value> {
    style::validate_decisions(report,&report["style_decisions"])?;
    if snapshot["database"]!=report["database"]["path"] ||
        snapshot["database_sha256"]!=report["database"]["sha256"] {
        return Err("分类记录与当前资料库不一致，请重新分析。".into());
    }
    let selected=report["selected_ids"].as_array().ok_or("分类范围缺失")?;
    let unique=selected.iter().filter_map(Value::as_str).collect::<BTreeSet<_>>();
    if unique.len()!=selected.len() || unique.is_empty() {return Err("分类范围重复或无效".into());}
    let rows=snapshot["tables"]["djmdContent"].as_array().ok_or("曲库快照缺少音乐资料")?;
    let mut changes=vec![];let mut audio_facts=vec![];
    let mut groups=BTreeMap::<String,Vec<Value>>::new();
    for decision in report["style_decisions"].as_array().unwrap() {
        let id=decision["id"].as_str().ok_or("分类身份缺失")?;
        if !unique.contains(id) {return Err("分类选择超出本次歌单".into());}
        let matches:Vec<_>=rows.iter().filter(|r|r["ID"]==id).collect();
        if matches.len()!=1 {return Err("分类曲目在资料库中不唯一".into());}
        let row=matches[0];
        let item=report["items"].as_array().unwrap().iter().find(|r|r["id"]==id).unwrap();
        if row["UUID"]!=decision["uuid"] || row["FolderPath"]!=item["path"] ||
            row["rb_local_deleted"].as_i64().unwrap_or(0)!=0 {
            return Err("分类曲目身份或位置已变化".into());
        }
        let name=decision["class_name"].as_str().ok_or("分类名称缺失")?.split("---").last().unwrap();
        if name.is_empty() || name.trim()!=name || name.chars().count()>255 || name.chars().any(char::is_control) {
            return Err("风格名称无法用于分类标签".into());
        }
        let sha=&decision["audio"]["sha256"];
        if !sha.as_str().is_some_and(|s|s.len()==64 && s.bytes().all(|b|b.is_ascii_hexdigit())) {
            return Err("分类音频依据缺失".into());
        }
        changes.push(json!({"id":id,"uuid":decision["uuid"],"path":item["path"],"audio_sha256":sha,"before":row,"after":{},"tags":[name]}));
        audio_facts.push(json!({"id":id,"uuid":decision["uuid"],"path":item["path"],"audio_sha256":sha}));
        groups.entry(name.into()).or_default().push(json!(id));
    }
    let groups:Vec<_>=groups.into_iter().map(|(name,ids)|json!({"path":["风格",name],"track_ids":ids})).collect();
    Ok(json!({"schema":"mixtape.curation-plan.v1","snapshot":snapshot,
        "selection":{"all":false,"track_ids":selected,"playlist_ids":[],"playlist_names":[],"folder_ids":[]},
        "selected":{"ids":selected},"audio_facts":audio_facts,"reference_scope":{"reference_all":false},
        "options":{"rating":false,"notes":false,"tags":true,"overwrite_rating":false,"reference_all":false,"require_release":true,"presets":["style"],"tag_parent":"Genre"},
        "energy_recipe":"not_measured_by_style_review","changes":changes,"groups":groups,
        "provenance":{"schema":"mixtape.explicit-style-review.v1","analysis":report["analysis"],"decision_file":report["decision_file"],"source_confidence":"unknown","release_verified":false,"automatic_verified_source_classification":false}}))
}
fn style_fields(plan:&Value)->Result<Vec<Value>> {
    let mut fields=vec![];
    for ch in plan["changes"].as_array().ok_or("分类预览缺失")? {
        fields.push(json!({"id":ch["id"],"title":ch["before"]["Title"],"field":"Style","before":null,"after":ch["tags"]}));
    }Ok(fields)
}
fn report_fields(c:&Controller,r:&Value,plan:&Value)->Result<Vec<Value>> {
    if r["organization_kind"]=="ratings" {return fields(plan);}
    if r["organization_kind"]!="organize" {return Err("整理预览类型无效".into());}
    style::verify_basis(c,r)?;
    let snapshot_fact=&r["style_snapshot"];
    if !r["curation_files"].as_array().is_some_and(|files|files.contains(snapshot_fact)) {
        return Err("分类快照依据缺失".into());
    }
    let (snapshot,pin)=read(Path::new(snapshot_fact["path"].as_str().ok_or("分类快照缺失")?))?;
    if pin.fact()!=*snapshot_fact || style_plan(&snapshot,r)?!=*plan {
        return Err("分类预览与明确选定的风格不一致，未执行写入。".into());
    }
    style_fields(plan)
}
pub(super) fn prepare_styles(c:&Controller,r:&Value,emit:&dyn Fn(Value))->Result<Value> {
    let s=Service::load(&c.backend)?;
    style::verify_basis(c,r)?;
    let db=target(c,&json!({"snapshot":{"database":r["database"]["path"]}}))?;
    let db_pin=ReadOnlyFile::open(&db)?;
    if db_pin.fact()!=r["database"] {return Err("曲库已有后续变化，请重新分析后选择。".into());}
    let root=Path::new(r["session"].as_str().ok_or("分类记录位置缺失")?);
    huaidj_audio_prepare::validate_owned_output(&c.state,root)?;
    let snapshot_file=root.join("style-snapshot.json");
    emit(json!({"phase":"preparing","message":"正在核对选定风格与资料库，准备分类标签和新歌单；尚未写入。"}));
    s.call(&["snapshot".into(),path_arg(&db),path_arg(&snapshot_file)],&c.cancel,None,emit)?;
    let (snapshot,snapshot_pin)=read(&snapshot_file)?;
    let plan=style_plan(&snapshot,r)?;
    let plan_file=root.join("style-plan.json");save_new(&plan_file,&plan)?;
    let (_,plan_pin)=read(&plan_file)?;let sha=canonical(&plan)?;
    let fields=style_fields(&plan)?;
    let accepted:Vec<_>=fields.iter().map(|f|json!({"id":f["id"],"field":"Style"})).collect();
    let mut result=r.clone();
    for key in ["application_receipt","restored_result","confirmation","confirmation_file","confirmation_sha256","write_attempt","operation_error","failure_receipt","failed_operation_backup","restore_journal_archive","observed_without_execution"] {
        result.as_object_mut().unwrap().remove(key);
    }
    result["schema"]=json!("mixtape.dj-organization.v1");result["organization_kind"]=json!("organize");
    result["organization_stage"]=json!("adopted");result["status"]=json!("review_required");
    result["style_snapshot"]=snapshot_pin.fact();result["plan"]=plan_pin.fact();result["plan_sha256"]=json!(sha);
    result["adopted_plan"]=plan_pin.fact();result["adopted_plan_sha256"]=json!(sha);
    result["review_fields"]=json!(fields);result["accepted_fields"]=json!(accepted);
    result["curation_files"].as_array_mut().ok_or("分类记录无效")?.extend([snapshot_pin.fact(),plan_pin.fact()]);
    result["summary_text"]=json!(format!("已保存 {} 首风格选择。应用后添加曲风标签及新分类歌单；原 Genre、人工标签、备注和 Cue 点保留。发行来源仍待核实。",accepted.len()));
    db_pin.check()?;s.check()?;check_saved(c,&result)?;
    save_new(&root.join("user-report.json"),&result)?;Ok(result)
}

pub(super) fn analyze(c: &Controller, playlist: Option<&str>, emit: &dyn Fn(Value)) -> Result<Value> {
    let s = Service::load(&c.backend)?;
    let library = c.library.as_ref().ok_or("请先读取 rekordbox 曲库")?;
    let sel = selection(library, playlist)?;
    let db = Path::new(library["database"].as_str().ok_or("曲库位置未核验")?);
    let db_pin = ReadOnlyFile::open(db)?;
    if !library["database_sha256"].is_string() || db_pin.fact()["sha256"] != library["database_sha256"] {
        return Err("曲库已变化或仍在使用。请关闭 rekordbox，重新检测后再分析。".into());
    }
    let root = c.job(&c.state.join("处理记录"))?;
    emit(json!({"phase":"preparing","message":"正在核对所选音乐，保留人工评分、备注与 Cue 点。"}));
    let snapshot = root.join("snapshot.json");
    s.call(&["snapshot".into(),path_arg(db),path_arg(&snapshot)],&c.cancel,None,emit)?;
    let (cat, cat_pin) = read(&snapshot)?;
    if cat["database_sha256"] != library["database_sha256"] { return Err("资料库快照已变化，请重新读取曲库。".into()); }
    let request = root.join("analysis-request.json");
    let cache = c.state.join("整理缓存");
    huaidj_audio_prepare::validate_owned_output(&c.state,&cache)?;
    save_new(&request,&json!({"snapshot":cat,"selection":sel,"reference_all":false,"ffmpeg":s.ffmpeg,"assets":null,"cache":cache,"release_matches":{},"search_bandcamp":false,"network_max_pages":0}))?;
    let analysis = root.join("analysis.json");
    let marker = root.join("cancel.marker");
    emit(json!({"phase":"running","message":"正在测量相对能量和音量，生成星级与备注建议。"}));
    s.call(&["analyze".into(),path_arg(&request),path_arg(&analysis),path_arg(&marker)],&c.cancel,Some(&marker),emit)?;
    let (measured, analysis_pin) = read(&analysis)?;
    // Curator persists partial measurements on cancellation. Do not invoke a
    // second operation after cancellation; the saved request/result can be read.
    if c.cancel.load(Ordering::SeqCst) {
        db_pin.check()?;cat_pin.check()?;analysis_pin.check()?;
        return Ok(json!({"schema":"mixtape.dj-organization.v1","session":root,"adapter_task":"organize","organization_kind":"ratings","adapter_playlist_id":playlist,"status":"cancelled","summary_text":"已停止；已完成的测量保存在处理记录中，曲库未修改。","source_write":false,"rb_write":false,"curation_files":[cat_pin.fact(),analysis_pin.fact()]}));
    }
    let selection_path = root.join("selection.json");
    let options = root.join("options.json");
    let plan_path = root.join("plan.json");
    save_new(&selection_path,&sel)?;
    save_new(&options,&json!({"rating":true,"notes":true,"tags":false,"overwrite_rating":false,"reference_all":false,"presets":[],"require_release":true}))?;
    let planned = s.call(&["plan".into(),path_arg(&snapshot),path_arg(&selection_path),path_arg(&analysis),path_arg(&options),path_arg(&plan_path)],&c.cancel,None,emit)?;
    let (plan, plan_pin) = read(&plan_path)?;
    let review = fields(&plan)?;
    db_pin.check()?;cat_pin.check()?;analysis_pin.check()?;plan_pin.check()?;
    let mut report = json!({"schema":"mixtape.dj-organization.v1","session":root,"adapter_task":"organize","organization_kind":"ratings","adapter_playlist_id":playlist,"status":"review_required","organization_stage":"preview","plan":plan_pin.fact(),"plan_sha256":planned["approval_sha256"],"review_fields":review,"items":plan["preview"],"held":measured["held"],"scope_holds":library["worklist_scope"]["holds"],"cache_hits":measured["cache_hits"],"energy_recipe":plan["energy_recipe"],"style_classification":"NOT_RUN_MODEL_NOT_LOADED","network_requests":0,"model_assets_loaded":false,"source_write":false,"rb_write":false,"production_accepted":false,"curator":s.pins[0].fact(),"curation_files":[cat_pin.fact(),analysis_pin.fact(),plan_pin.fact()]});
    report["summary_text"] = json!(format!("已测量并生成 {} 项星级与备注建议。逐项勾选后可保存；人工星级保留，未写入曲库。",review.len()));
    save_new(&root.join("user-report.json"),&report)?;
    Ok(report)
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptedField { pub id: String, pub field: String }

pub(super) fn check_saved(c: &Controller, report: &Value) -> Result<()> {
    let s = Service::load(&c.backend)?;
    let state = report["organization_stage"].as_str().unwrap_or("");
    let write = match state {
        "preview" | "adopted" | "apply_preview" | "write_refused" => json!(false),
        "applied" | "restore_preview" | "restored" => json!(true),
        "applying" | "restoring" | "reconcile_required" => Value::Null,
        _ if report["status"] == "cancelled" => json!(false),
        _ => return Err("整理记录状态无法核验。".into()),
    };
    if report["schema"] != "mixtape.dj-organization.v1" || report["source_write"] != false || report["rb_write"] != write {
        return Err("整理记录的写入状态无法核验。".into());
    }
    for fact in report["curation_files"].as_array().ok_or("整理记录缺少校验依据")? {
        let path=Path::new(fact["path"].as_str().ok_or("整理记录位置无效")?);
        huaidj_audio_prepare::validate_owned_output(&c.state,path)?;
        let pin=ReadOnlyFile::open(path)?;
        if pin.fact()!=*fact {return Err("保存的整理记录已变化，请核对处理记录。".into());}
        pin.check()?;
    }
    if report["plan"].is_object() {
        let path=Path::new(report["plan"]["path"].as_str().ok_or("整理预览位置无效")?);
        huaidj_audio_prepare::validate_owned_output(&c.state,path)?;
        let (plan,pin)=read(path)?;
        if pin.fact()!=report["plan"] || json!(report_fields(c,report,&plan)?)!=report["review_fields"] ||
            report["plan_sha256"]!=huaidj_batch_workflow::hash(&serde_json::to_vec(&plan).map_err(|e|e.to_string())?) {
            return Err("整理预览内容或字段选择已变化。".into());
        }
    }
    if report["adopted_plan"].is_object() {
        let (original,_) = read(Path::new(report["plan"]["path"].as_str().ok_or("缺少预览")?))?;
        let (adopted,pin) = read(Path::new(report["adopted_plan"]["path"].as_str().ok_or("缺少选定建议")?))?;
        if pin.fact()!=report["adopted_plan"] || canonical(&adopted)?!=report["adopted_plan_sha256"] {
            return Err("已保存的建议发生变化。".into());
        }
        if report["organization_kind"]=="organize" {
            let expected:Vec<_>=report_fields(c,report,&adopted)?.iter().map(|f|json!({"id":f["id"],"field":"Style"})).collect();
            if original!=adopted || report["accepted_fields"]!=json!(expected) {
                return Err("应用范围与已保存的风格选择不同".into());
            }
        } else {
            validate_adoption(&original,&adopted,&serde_json::from_value::<Vec<AcceptedField>>(report["accepted_fields"].clone()).map_err(|_|"字段选择无效")?)?;
        }
    }
    if report["application_receipt"].is_object() {
        application_receipt(c,report)?;
    }
    s.check()
}

pub(super) fn adopt(c: &Controller, plan_sha256: &str, accepted: &[AcceptedField], emit: &dyn Fn(Value)) -> Result<Value> {
    let s = Service::load(&c.backend)?;
    let r = c.last.as_ref().ok_or("请先生成本次整理预览")?;
    check_saved(c,r)?;
    if !matches!(r["organization_stage"].as_str(),Some("preview"|"adopted"|"apply_preview"|"write_refused")) {
        return Err("这次整理已进入应用或撤销步骤，请查看结果；新建议需要重新分析。".into());
    }
    if r["schema"] != "mixtape.dj-organization.v1" || r["organization_kind"] != "ratings" || r["plan_sha256"] != plan_sha256 {
        return Err("整理预览已变化，请重新查看建议。".into());
    }
    let path = Path::new(r["plan"]["path"].as_str().ok_or("整理预览缺少位置")?);
    huaidj_audio_prepare::validate_owned_output(&c.state,path)?;
    let (_, pin) = read(path)?;
    if pin.fact() != r["plan"] { return Err("整理预览内容已变化，请重新分析。".into()); }
    let root = c.job(&c.state.join("处理记录"))?;
    let accepted_path = root.join("accepted-fields.json");
    let adopted_path = root.join("adopted-plan.json");
    save_new(&accepted_path,&serde_json::to_value(accepted).map_err(|e|e.to_string())?)?;
    let result = s.call(&["adopt".into(),path_arg(path),path_arg(&accepted_path),path_arg(&adopted_path)],&c.cancel,None,emit)?;
    let (_, adopted_pin) = read(&adopted_path)?;
    pin.check()?;
    let mut report = r.clone();
    report["session"]=json!(root);report["organization_stage"]=json!("adopted");
    report["accepted_fields"]=serde_json::to_value(accepted).map_err(|e|e.to_string())?;
    report["adopted_plan"]=adopted_pin.fact();report["adopted_plan_sha256"]=result["approval_sha256"].clone();
    report["curation_files"].as_array_mut().ok_or("整理记录不完整")?.push(adopted_pin.fact());
    report["summary_text"]=json!(format!("已保存 {} 项选定建议。曲库未修改；可预览后确认应用。",accepted.len()));
    save_new(&root.join("user-report.json"),&report)?;
    Ok(report)
}

pub(super) fn canonical(v: &Value) -> Result<String> {
    Ok(huaidj_batch_workflow::hash(&serde_json::to_vec(v).map_err(|e|e.to_string())?))
}

// Source-only continuation uses the same pinned CLI and owned document guards.
// No analyze command, media decoder, model or database writer is invoked here.
pub(super) fn source_snapshot(c:&Controller,db:&Path,out:&Path,emit:&dyn Fn(Value))->Result<Value> {
    let s=Service::load(&c.backend)?;
    s.call(&["snapshot".into(),path_arg(db),path_arg(out)],&c.cancel,None,emit)?;
    let (snapshot,pin)=read(out)?;pin.check()?;Ok(snapshot)
}
pub(super) fn source_continue(c:&Controller,request:&Path,previous:&Path,out:&Path,marker:&Path,emit:&dyn Fn(Value))->Result<Value> {
    let s=Service::load(&c.backend)?;
    let value=s.call(&["continue-sources".into(),path_arg(request),path_arg(previous),path_arg(out),path_arg(marker)],&c.cancel,Some(marker),emit)?;
    let (saved,pin)=read(out)?;
    if saved!=value{return Err("来源续查与保存结果不一致".into());}
    pin.check()?;Ok(saved)
}
fn validate_adoption(original: &Value, adopted: &Value, accepted: &[AcceptedField]) -> Result<()> {
    let expected = accepted.iter().map(|f|(f.id.as_str(),f.field.as_str())).collect::<BTreeSet<_>>();
    if expected.is_empty() || expected.len()!=accepted.len() || adopted["groups"]!=json!([]) {
        return Err("只允许本次明确选定的星级与备注字段。".into());
    }
    for k in ["snapshot","audio_facts","selection","selected","reference_scope","options","energy_recipe"] {
        if original[k]!=adopted[k] { return Err("建议的来源、范围或音频依据发生变化。".into()); }
    }
    let actual_fields=fields(adopted)?;
    let actual=actual_fields.iter().map(|f|(f["id"].as_str().unwrap_or(""),f["field"].as_str().unwrap_or(""))).collect::<BTreeSet<_>>();
    let originals=fields(original)?;
    if actual!=expected || actual.len()!=actual_fields.len() || actual_fields.iter().any(|f|!originals.contains(f)) {
        return Err("选定建议与原预览不一致。".into());
    }
    for change in adopted["changes"].as_array().ok_or("建议无效")? {
        let old=original["changes"].as_array().ok_or("预览无效")?.iter().find(|v|v["id"]==change["id"]).ok_or("范围外音乐")?;
        for k in ["before","path","uuid","audio_sha256","tags"] {
            if old[k]!=change[k] {return Err("音乐身份或人工资料发生变化。".into());}
        }
    }
    Ok(())
}
fn fixed_local_database(path: &Path) -> Result<()> {
    huaidj_conversion_outcome::validate_local_path(path)?;
    huaidj_identity_cover::source_index::no_links(path)?;
    #[cfg(windows)] {
        use std::path::{Component,Prefix};
        #[link(name="kernel32")]
        unsafe extern "system" { fn GetDriveTypeW(root: *const u16) -> u32; }
        let drive=match path.components().next() {
            Some(Component::Prefix(p))=>match p.kind(){Prefix::Disk(d)|Prefix::VerbatimDisk(d)=>d,_=>return Err("此入口不写入网络或外接设备资料库。".into())},
            _=>return Err("资料库路径未核验。".into()),
        };
        let root=format!("{}:\\",drive as char).encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        if unsafe{GetDriveTypeW(root.as_ptr())}!=3 {return Err("此入口仅处理本机资料库，不写入可移动盘或网络盘。".into());}
    }
    Ok(())
}
fn target(c: &Controller, plan: &Value) -> Result<PathBuf> {
    let db=PathBuf::from(plan["snapshot"]["database"].as_str().ok_or("建议没有关联曲库")?);
    let detected=c.library.as_ref().and_then(|v|v["database"].as_str()).ok_or("请先重新检测本机 rekordbox 曲库，再应用或撤销。")?;
    fixed_local_database(&db)?;
    if db.canonicalize().map_err(|e|e.to_string())?!=Path::new(detected).canonicalize().map_err(|e|e.to_string())? {
        return Err("当前曲库与这份建议不同，未执行写入。".into());
    }
    Ok(db)
}
fn application_receipt(c: &Controller, r: &Value) -> Result<(Value,ReadOnlyFile)> {
    let p=Path::new(r["application_receipt"]["path"].as_str().ok_or("缺少本次写入记录")?);
    huaidj_audio_prepare::validate_owned_output(&c.state,p)?;
    let (v,pin)=read(p)?;
    if pin.fact()!=r["application_receipt"] || v["schema"]!="mixtape.curation-receipt.v1" || v["status"]!="verified" ||
        v["plan_sha256"]!=r["adopted_plan_sha256"] || v["production_write"]!=true || v["source_audio_write"]!=false ||
        v["whole_database_protected"]!=true || v["fresh_restore_verified"]!=true || v["independent_reopen_readback"]!=true {
        return Err("写入记录未通过核验，不能据此撤销。".into());
    }
    let (plan,_)=read(Path::new(r["adopted_plan"]["path"].as_str().ok_or("缺少本次建议")?))?;
    if v["database"]!=plan["snapshot"]["database"] || v["before_sha256"]!=plan["snapshot"]["database_sha256"] || v["backup_sha256"]!=v["before_sha256"] {
        return Err("写入记录与原曲库不一致。".into());
    }
    for (pkey,hkey) in [("backup","backup_sha256")] {
        let p=Path::new(v[pkey].as_str().ok_or("备份位置无效")?);
        huaidj_audio_prepare::validate_owned_output(&c.state,p)?;
        let backup=ReadOnlyFile::open(p)?;
        if backup.fact()["sha256"]!=v[hkey] {return Err("备份已变化，停止撤销。".into());}
        backup.check()?;
    }
    let xml=&v["playlist_xml"];
    if plan["groups"].as_array().is_some_and(|g|!g.is_empty()) && !xml.is_object() {
        return Err("分类歌单缺少成对备份记录，停止撤销。".into());
    }
    if xml.is_object() {
        if xml["path"]!=plan["snapshot"]["playlist_xml"]["path"] ||
            xml["backup_sha256"]!=plan["snapshot"]["playlist_xml"]["sha256"] {
            return Err("歌单备份与本次分类前的版本不一致。".into());
        }
        let p=Path::new(xml["backup"].as_str().ok_or("歌单备份位置缺失")?);
        huaidj_audio_prepare::validate_owned_output(&c.state,p)?;
        let backup=ReadOnlyFile::open(p)?;
        if backup.fact()["sha256"]!=xml["backup_sha256"] {return Err("歌单备份已变化，停止撤销。".into());}
        backup.check()?;
    }
    Ok((v,pin))
}

fn expected_xml<'a>(plan:&'a Value,receipt:Option<&'a Value>,after_apply:bool)->&'a Value {
    if after_apply {
        if let Some(receipt)=receipt {
            if receipt["playlist_xml"].is_object() {return &receipt["playlist_xml"];}
        }
    }
    &plan["snapshot"]["playlist_xml"]
}
fn check_xml_version(plan:&Value,receipt:Option<&Value>,after_apply:bool)->Result<()> {
    let expected=expected_xml(plan,receipt,after_apply);
    let db=Path::new(plan["snapshot"]["database"].as_str().ok_or("资料库位置缺失")?);
    let path=db.parent().ok_or("资料库目录缺失")?.join("masterPlaylists6.xml");
    if path.exists()!=expected.is_object() {return Err("歌单资料已有后续变化。".into());}
    if expected.is_object() {
        let pin=ReadOnlyFile::open(&path)?;
        if pin.fact()["path"]!=expected["path"] || pin.fact()["sha256"]!=expected["sha256"] {
            return Err("歌单资料与本次应用或撤销的版本不同。".into());
        }pin.check()?;
    }Ok(())
}

// Preparing a confirmation is read-only. The target snapshot also enforces
// Rekordbox-closed and journal guards through the existing Curator component.
pub(super) fn preview_write(c: &Controller, operation: &str, approved_plan: Option<&str>, emit: &dyn Fn(Value)) -> Result<Value> {
    let s=Service::load(&c.backend)?;
    let r=c.last.as_ref().ok_or("请先打开本次整理记录")?;
    check_saved(c,r)?;
    let state=r["organization_stage"].as_str().unwrap_or("");
    if !matches!((operation,state),("apply","adopted"|"apply_preview"|"write_refused")|("restore","applied"|"restore_preview")) {
        return Err("本次整理尚未到可应用或撤销的步骤。".into());
    }
    let (plan,_)=read(Path::new(r["adopted_plan"]["path"].as_str().ok_or("请先保存选定建议")?))?;
    let db=target(c,&plan)?;
    if operation=="apply" && approved_plan!=r["adopted_plan_sha256"].as_str() {return Err("选定建议已变化。".into());}
    let receipt=if operation=="restore"{Some(application_receipt(c,r)?.0)}else{None};
    let expected=receipt.as_ref().map(|v|&v["database_sha256"]).unwrap_or(&plan["snapshot"]["database_sha256"]);
    let root=c.job(&c.state.join("处理记录"))?;
    let snapshot=root.join("current-database.json");
    s.call(&["snapshot".into(),path_arg(&db),path_arg(&snapshot)],&c.cancel,None,emit)?;
    let (current,sp)=read(&snapshot)?;
    let db_pin=ReadOnlyFile::open(&db)?;
    if current["database_sha256"]!=*expected || db_pin.fact()["sha256"]!=*expected {
        return Err("曲库已有后续变化，未执行写入；请重新分析或保留目前版本。".into());
    }
    let xml=if current["playlist_xml"].is_object(){
        let p=Path::new(current["playlist_xml"]["path"].as_str().ok_or("歌单记录无效")?);
        let pin=ReadOnlyFile::open(p)?;let f=pin.fact();pin.check()?;f
    }else{Value::Null};
    let expected_xml=expected_xml(&plan,receipt.as_ref(),operation=="restore");
    if xml.is_object()!=expected_xml.is_object() || (xml.is_object() && xml["sha256"]!=expected_xml["sha256"]) {
        return Err("歌单资料已有后续变化，未执行应用或撤销。".into());
    }
    let journals=if operation=="restore"{restore_journals(c,&db)?}else{Value::Null};
    let document=json!({"schema":"mixtape.dj-organization-confirmation.v1","operation":operation,"organization_kind":r["organization_kind"],"database":db_pin.fact(),"playlist_xml":xml,"adopted_plan":r["adopted_plan"],"adopted_plan_sha256":r["adopted_plan_sha256"],"receipt":r["application_receipt"],"receipt_sha256":receipt.as_ref().map(canonical).transpose()?,"tracks":plan["changes"].as_array().map_or(0,Vec::len),"fields":r["accepted_fields"].as_array().map_or(0,Vec::len),"classification_playlists":plan["groups"].as_array().map_or(0,Vec::len),"source_confidence":r["source_confidence"],"backup_required":true,"prior_restore_journals":journals});
    let p=root.join("confirmation.json");save_new(&p,&document)?;let (_,pin)=read(&p)?;
    let mut report=r.clone();report["session"]=json!(root);report["organization_stage"]=json!(format!("{operation}_preview"));
    report["confirmation"]=document.clone();report["confirmation_file"]=pin.fact();report["confirmation_sha256"]=json!(canonical(&document)?);
    report["curation_files"].as_array_mut().ok_or("记录无效")?.extend([sp.fact(),pin.fact()]);
    report["summary_text"]=json!(if operation=="apply"{"应用预览已核对。确认后仅写入选定字段，并保存可验证备份。"}else{"撤销预览已核对。确认后恢复本次整理前的资料库，并保留当前版本。"});
    db_pin.check()?;save_new(&root.join("user-report.json"),&report)?;Ok(report)
}
fn validate_confirmation(r: &Value, operation: &str, sha: &str) -> Result<()> {
    let d=&r["confirmation"];
    if r["organization_stage"]!=format!("{operation}_preview") || d["schema"]!="mixtape.dj-organization-confirmation.v1" ||
        d["operation"]!=operation || r["confirmation_sha256"]!=sha || canonical(d)?!=sha ||
        d["adopted_plan"]!=r["adopted_plan"] || d["adopted_plan_sha256"]!=r["adopted_plan_sha256"] || d["receipt"]!=r["application_receipt"] {
        return Err("确认范围已变化，请重新预览；未执行写入。".into());
    }
    let (stored,pin)=read(Path::new(r["confirmation_file"]["path"].as_str().ok_or("确认记录无效")?))?;
    if stored!=*d || pin.fact()!=r["confirmation_file"] {return Err("确认记录已变化。".into());}
    for f in [&d["database"],&d["playlist_xml"]] {
        if f.is_object(){let pin=ReadOnlyFile::open(Path::new(f["path"].as_str().ok_or("确认位置无效")?))?;
            if pin.fact()!=*f {return Err("资料库或歌单已有后续变化，未执行写入。".into());}pin.check()?;}
    }
    Ok(())
}

fn restore_journals(c: &Controller, db: &Path) -> Result<Value> {
    let mut paths=vec![db.with_extension("before-restore.db"),db.with_extension("restore-status.json"),db.with_extension("restore-receipt.json")];
    let xml=db.parent().ok_or("资料库目录缺失")?.join("masterPlaylists6.xml");
    let old_xml=xml.with_extension("before-restore.xml");
    if !paths.iter().any(|p|p.exists()) && !old_xml.exists(){return Ok(Value::Null);}
    if !paths.iter().all(|p|p.is_file()) || db.with_extension("restore-verified.db").exists() || xml.with_extension("restore-verified.xml").exists() {
        return Err("旧撤销尚未收口，已有记录保留；不能覆盖历史恢复文件。".into());
    }
    let (prior,record)=recent::prior_restore(c,db)?.ok_or("发现旧恢复文件，但没有可核验的 坏DJ工具箱 记录；文件保留，未执行撤销。")?;
    let (previous,_)=application_receipt(c,&prior)?;
    let (restored,_)=read(Path::new(prior["restored_result"]["path"].as_str().ok_or("恢复依据缺失")?))?;
    let (actual,_)=read(&paths[2])?;
    let (status,_)=read(&paths[1])?;
    let preserved=ReadOnlyFile::open(&paths[0])?;
    let paired=previous["playlist_xml"].is_object();
    let expected_status=json!({"status":"restore_attempted","reconcile_on_failure":true,"preserved_database":paths[0],"preserved_XML":if paired{json!(old_xml)}else{Value::Null}});
    if restored!=actual || actual["status"]!="restored" || actual["database"]!=json!(db) || actual["sha256"]!=previous["backup_sha256"] ||
        actual["preserved_previous"]!=json!(paths[0]) || preserved.fact()["sha256"]!=previous["database_sha256"] || status!=expected_status ||
        db.with_extension("before-restore.xml").exists() {
        return Err("历史恢复文件与原记录不一致，未移动或覆盖它们。".into());
    }
    if paired {
        let pin=ReadOnlyFile::open(&old_xml)?;
        if previous["playlist_xml"]["path"]!=json!(xml) ||
            actual["playlist_xml"]["path"]!=json!(xml) || actual["playlist_xml"]["preserved_previous"]!=json!(old_xml) ||
            actual["playlist_xml"]["sha256"]!=previous["playlist_xml"]["backup_sha256"] ||
            pin.fact()["sha256"]!=previous["playlist_xml"]["sha256"] {
            return Err("历史歌单恢复文件与原记录不一致，文件保留。".into());
        }pin.check()?;paths.push(old_xml);
    } else if old_xml.exists() || actual["playlist_xml"].is_object() {
        return Err("发现未关联的歌单恢复文件，文件保留，停止撤销。".into());
    }
    let facts=paths.iter().map(|p|ReadOnlyFile::open(p).map(|pin|pin.fact())).collect::<Result<Vec<_>>>()?;
    preserved.check()?;Ok(json!({"prior_record":record,"files":facts,"action":"copy_hash_verify_then_remove_owned_old_journals","database_write":false}))
}
#[derive(Debug)]
struct ArchiveLock { _lock:huaidj_rekordbox_scope::writer_lock::WriterLock }
impl ArchiveLock {
    fn acquire(db:&Path,approved:&str,state:&Path)->Result<Self>{
        // Same lock name as the pinned Curator; concurrent Curator writers are
        // excluded while the proven old recovery journals are being archived.
        // The file now states its own owner (pid, that process' start time, host,
        // role, creation time). A lock left behind by a crashed run is judged
        // stale, taken over and recorded as evidence instead of refusing every
        // later operation forever with no way out (B1-02). Old `pid=<n>` content
        // is still honoured: a pid that is still running refuses.
        let path=PathBuf::from(format!("{}.huaidj-writer.lock",db.display()));
        let evidence_file=state.join("writer-lock-evidence.json");
        let evidence=huaidj_rekordbox_scope::writer_lock::Evidence{root:state,file:&evidence_file};
        let lock=huaidj_rekordbox_scope::writer_lock::acquire(&path,&format!("curation-archive-{approved}"),Some(evidence))
            .map_err(|e|format!("另一项资料库操作仍在进行，请稍后重试（{e}）。"))?;
        Ok(Self{_lock:lock})
    }
}
/// Delete exactly the objects that were archived. Each path must still be the
/// file the archived record describes: the handle that is marked for deletion is
/// the same handle whose bytes, size and FileID were just re-verified, so the
/// removal cannot follow a path that was swapped in the meantime.
fn remove_archived_originals(records:&[Value])->Result<Vec<Value>>{
    let mut removed=vec![];
    for record in records {
        let path=Path::new(record["path"].as_str().ok_or("恢复文件位置无效")?);
        huaidj_conversion_outcome::validate_local_path(path)?;
        huaidj_identity_cover::source_index::no_links(path)?;
        let library=path.parent().ok_or("恢复文件目录无效")?;
        // The three intermediate recovery files are siblings of the live
        // database. Anything else is refused before a handle is opened.
        if !library.join("master.db").is_file(){return Err("恢复文件不在资料库目录内，未删除任何内容。".into());}
        let file=open_for_delete(path)?;
        let fact=handle_fact(&file)?;
        if fact["sha256"]!=record["sha256"] || fact["bytes"]!=record["bytes"] || fact["file_id"]!=record["file_id"] {
            return Err("删除前的对象与已归档记录不一致，文件保留，未删除任何内容。".into());
        }
        mark_delete_on_close(&file)?;
        drop(file);
        if path.exists(){return Err("恢复文件未能移除，已停止并保留现场。".into());}
        removed.push(json!({"path":record["path"],"sha256":record["sha256"],"bytes":record["bytes"],"file_id":record["file_id"]}));
    }
    Ok(removed)
}
/// DELETE access with FILE_SHARE_READ only: fails with a sharing violation while
/// any other handle has the file open for writing or deletion.
fn open_for_delete(path:&Path)->Result<fs::File>{
    #[cfg(windows)]
    {use std::os::windows::fs::OpenOptionsExt;
        // GENERIC_READ | DELETE
        return fs::OpenOptions::new().access_mode(0x8001_0000).share_mode(1).open(path)
            .map_err(|e|format!("恢复文件正被占用或无法打开，文件保留（{e}）。"));}
    #[cfg(not(windows))]
    {fs::OpenOptions::new().read(true).open(path).map_err(|e|format!("恢复文件无法打开，文件保留（{e}）。"))}
}
fn handle_fact(file:&fs::File)->Result<Value>{
    use std::io::Read;
    // Read through the very handle that is about to be marked for deletion: no
    // path lookup happens between the identity check and the removal.
    let mut reader=file.try_clone().map_err(|e|e.to_string())?;
    let mut raw=Vec::new();
    reader.read_to_end(&mut raw).map_err(|e|e.to_string())?;
    Ok(json!({"sha256":huaidj_batch_workflow::hash(&raw),"bytes":raw.len() as u64,"file_id":handle_file_id(file)?}))
}
#[cfg(windows)]
fn handle_file_id(file:&fs::File)->Result<String>{
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    #[derive(Default)]
    struct Info{attrs:u32,creation:[u32;2],access:[u32;2],write:[u32;2],volume:u32,size_high:u32,size_low:u32,links:u32,index_high:u32,index_low:u32}
    #[link(name="kernel32")]
    unsafe extern "system" {fn GetFileInformationByHandle(h:*mut std::ffi::c_void,i:*mut Info)->i32;}
    let mut info=Info::default();
    if unsafe{GetFileInformationByHandle(file.as_raw_handle(),&mut info)}==0{return Err("恢复文件身份无法核验，文件保留。".into());}
    if info.links!=1{return Err("恢复文件存在硬链接别名，文件保留。".into());}
    Ok(format!("{:08x}:{:08x}{:08x}",info.volume,info.index_high,info.index_low))
}
#[cfg(not(windows))]
fn handle_file_id(_file:&fs::File)->Result<String>{Err("恢复文件身份无法核验，文件保留。".into())}
#[cfg(windows)]
fn mark_delete_on_close(file:&fs::File)->Result<()>{
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    struct IoStatus{status:usize,information:usize}
    #[repr(C)]
    struct Disposition{delete:u8}
    #[link(name="ntdll")]
    extern "system" {
        fn NtSetInformationFile(handle:*mut std::ffi::c_void,io:*mut IoStatus,info:*const u8,size:u32,class:u32)->i32;
        fn RtlNtStatusToDosError(status:i32)->u32;
    }
    // FileDispositionInformation = 13 (same handle information class the
    // no-replace publisher already uses): the file is removed when the last
    // handle closes, so the removal cannot follow a re-resolved path.
    const FILE_DISPOSITION_INFORMATION:u32=13;
    let info=Disposition{delete:1};
    let mut io=IoStatus{status:0,information:0};
    let status=unsafe{NtSetInformationFile(file.as_raw_handle().cast(),&mut io,(&info as *const Disposition).cast::<u8>(),std::mem::size_of::<Disposition>() as u32,FILE_DISPOSITION_INFORMATION)};
    if status<0{
        return Err(format!("恢复文件无法标记移除，文件保留（NTSTATUS {status:#010x}，{}）。",
            std::io::Error::from_raw_os_error(unsafe{RtlNtStatusToDosError(status)} as i32)));
    }
    Ok(())
}
#[cfg(not(windows))]
fn mark_delete_on_close(_file:&fs::File)->Result<()>{Err("恢复文件无法标记移除，文件保留。".into())}
fn archive_journals(c:&Controller,r:&Value,root:&Path,db:&Path)->Result<Option<(Value,Vec<Value>)>>{
    let expected=&r["confirmation"]["prior_restore_journals"];
    if expected.is_null(){
        if !restore_journals(c,db)?.is_null(){return Err("恢复记录在确认后变化，请重新预览。".into());}
        return Ok(None);
    }
    let _lock=ArchiveLock::acquire(db,r["confirmation_sha256"].as_str().ok_or("缺少确认")?,&c.state)?;
    validate_confirmation(r,"restore",r["confirmation_sha256"].as_str().ok_or("缺少确认")?)?;
    if restore_journals(c,db)?!=*expected{return Err("历史恢复文件在确认后变化。".into());}
    let archive=root.join("prior-restore-journals");fs::create_dir(&archive).map_err(|e|e.to_string())?;
    let mut originals=vec![];let mut copied=vec![];
    for old in expected["files"].as_array().ok_or("历史恢复清单无效")?{
        let src=Path::new(old["path"].as_str().ok_or("恢复文件位置无效")?);let pin=ReadOnlyFile::open(src)?;
        if pin.fact()!=*old{return Err("恢复文件已变化。".into());}
        let dest=archive.join(src.file_name().ok_or("恢复文件名无效")?);
        let mut input=fs::File::open(src).map_err(|e|e.to_string())?;
        let mut output=fs::OpenOptions::new().create_new(true).write(true).open(&dest).map_err(|e|e.to_string())?;
        std::io::copy(&mut input,&mut output).map_err(|e|e.to_string())?;output.sync_all().map_err(|e|e.to_string())?;
        drop(output);drop(input);
        let saved=ReadOnlyFile::open(&dest)?;let f=saved.fact();
        if f["sha256"]!=old["sha256"] || f["bytes"]!=old["bytes"]{return Err("历史恢复文件归档校验失败，原文件保留。".into());}
        saved.check()?;pin.check()?;copied.push(f);originals.push(pin);
    }
    let manifest=archive.join("archive.json");save_new(&manifest,&json!({"schema":"mixtape.dj-restore-journal-archive.v1","confirmation_sha256":r["confirmation_sha256"],"prior_proof":expected,"archived_files":copied,"original_music_write":false,"database_write":false}))?;
    for pin in &originals{pin.check()?;}
    // These exact three intermediate recovery files have complete verified
    // copies plus authenticated prior receipts. The live DB and audio stay put.
    // Releasing the leases is no longer enough to remove them: each path is
    // re-opened with DELETE access and re-verified (content, size, FileID) on
    // the very handle the delete uses, so a path swapped after archiving is
    // refused and preserved instead of deleting content that was never archived
    // (B2 M-1).
    let archived_facts=originals.iter().map(|pin|pin.fact()).collect::<Vec<_>>();
    drop(originals);
    let removed=remove_archived_originals(&archived_facts)?;
    let removal=archive.join("removal.json");
    save_new(&removal,&json!({"schema":"mixtape.dj-restore-journal-removal.v1","confirmation_sha256":r["confirmation_sha256"],"removed_after_verified_copy":removed,"original_music_write":false,"database_write":false}))?;
    let (_,pin)=read(&manifest)?;let f=pin.fact();copied.push(f.clone());
    let (_,removal_pin)=read(&removal)?;copied.push(removal_pin.fact());Ok(Some((f,copied)))
}

// Persist an attempt before crossing the mutation boundary. Errors retain the
// exact operation directory and never authorize an automatic retry.
pub(super) fn write(c: &mut Controller, operation: &str, confirmation_sha: &str, emit: &dyn Fn(Value)) -> Result<Value> {
    let s=Service::load(&c.backend)?;
    let r=c.last.as_ref().ok_or("请先预览本次应用或撤销")?.clone();
    check_saved(c,&r)?;validate_confirmation(&r,operation,confirmation_sha)?;
    let (plan,_)=read(Path::new(r["adopted_plan"]["path"].as_str().ok_or("缺少建议")?))?;
    let db=target(c,&plan)?;
    if c.cancel.load(Ordering::SeqCst){return Err("处理已停止，未执行写入。".into());}
    let root=c.job(&c.state.join("处理记录"))?;
    let operation_dir=root.join("database-operation");
    let mut report=r.clone();report["session"]=json!(root);report["organization_stage"]=json!(if operation=="apply"{"applying"}else{"restoring"});report["rb_write"]=Value::Null;
    report["write_attempt"]=json!({"operation":operation,"directory":operation_dir,"database":db,"confirmation_sha256":confirmation_sha,"automatic_retry":false});
    save_new(&root.join("pending-report.json"),&report)?;
    c.last=Some(report.clone());
    recent::checkpoint(c)?;
    emit(json!({"phase":"writing_database","message":"正在备份、写入并核对资料库；本步完成后可继续操作。"}));
    let args=if operation=="apply"{
        vec!["apply".into(),r["adopted_plan"]["path"].as_str().ok_or("缺少建议")?.into(),r["adopted_plan_sha256"].as_str().ok_or("缺少校验")?.into(),path_arg(&operation_dir),"--live".into()]
    }else{
        vec!["restore".into(),r["application_receipt"]["path"].as_str().ok_or("缺少写入记录")?.into(),r["confirmation"]["receipt_sha256"].as_str().ok_or("缺少撤销校验")?.into()]
    };
    // A transaction is indivisible: cancellation must not interrupt commit or
    // paired DB/XML recovery. No process is killed at this boundary.
    let commit_cancel=Arc::new(AtomicBool::new(false));
    let outcome=(||->Result<Value>{
        if operation=="restore" {
            if let Some((manifest,copied))=archive_journals(c,&r,&root,&db)? {
                report["restore_journal_archive"]=manifest;
                report["curation_files"].as_array_mut().ok_or("记录无效")?.extend(copied);
            }
        }
        let v=s.call(&args,&commit_cancel,None,emit)?;
        let db_pin=ReadOnlyFile::open(&db)?;
        if operation=="apply"{
            let (receipt,pin)=read(&operation_dir.join("receipt.json"))?;
            if receipt!=v || db_pin.fact()["sha256"]!=v["database_sha256"] {return Err("写入结果与独立记录不一致，需要核对已有结果。".into());}
            report["application_receipt"]=pin.fact();report["curation_files"].as_array_mut().ok_or("记录无效")?.push(pin.fact());
            application_receipt(c,&report)?;
            check_xml_version(&plan,Some(&v),true)?;
            report["organization_stage"]=json!("applied");report["status"]=json!("completed");
            report["summary_text"]=json!(format!("已应用 {} 项选定建议，备份和资料库回读通过。需要时可撤销本次整理。",r["accepted_fields"].as_array().map_or(0,Vec::len)));
        }else{
            let (receipt,_)=application_receipt(c,&r)?;
            if v["status"]!="restored" || v["database"]!=receipt["database"] || v["sha256"]!=receipt["backup_sha256"] || db_pin.fact()["sha256"]!=receipt["backup_sha256"] {
                return Err("撤销结果尚未通过核验，需要核对已有结果。".into());
            }
            let preserved=ReadOnlyFile::open(Path::new(v["preserved_previous"].as_str().ok_or("缺少撤销前版本")?))?;
            if preserved.fact()["sha256"]!=receipt["database_sha256"] {return Err("撤销前版本未通过校验。".into());}preserved.check()?;
            check_xml_version(&plan,Some(&receipt),false)?;
            if receipt["playlist_xml"].is_object() {
                if v["playlist_xml"]["path"]!=receipt["playlist_xml"]["path"] ||
                    v["playlist_xml"]["sha256"]!=receipt["playlist_xml"]["backup_sha256"] {
                    return Err("歌单撤销结果尚未通过核验。".into());
                }
                let old=ReadOnlyFile::open(Path::new(v["playlist_xml"]["preserved_previous"].as_str().ok_or("缺少撤销前歌单")?))?;
                if old.fact()["sha256"]!=receipt["playlist_xml"]["sha256"] {return Err("撤销前歌单未通过校验。".into());}old.check()?;
            }
            let p=root.join("restore-result.json");save_new(&p,&v)?;let (_,pin)=read(&p)?;
            report["restored_result"]=pin.fact();report["curation_files"].as_array_mut().ok_or("记录无效")?.push(pin.fact());
            report["organization_stage"]=json!("restored");report["status"]=json!("completed");
            report["summary_text"]=json!("本次整理已撤销。原备份已恢复并核对，撤销前版本也已保留。");
        }
        db_pin.check()?;report["rb_write"]=json!(true);Ok(v)
    })();
    if let Err(error)=outcome {
        report["organization_stage"]=json!("reconcile_required");report["status"]=json!("reconcile_required");
        report["summary_text"]=json!("本次操作尚未收口，备份和处理记录已保留；不会自动重试写入。");report["operation_error"]=json!(error);
        c.last=Some(report.clone());save_new(&root.join("user-report.json"),&report)?;
        return Err(format!("资料库操作需要核对：{error}。已有备份与处理记录保留，请勿重复应用。"));
    }
    if let Some(library)=c.library.as_mut(){library["organization_updated"]=json!(true);}
    c.last=Some(report.clone());
    save_new(&root.join("user-report.json"),&report)?;
    Ok(report)
}

// Reopening an interrupted attempt is observation, never a retry. An explicit
// terminal pre-commit failure plus byte-identical DB/XML proves no change.
pub(super) fn observe(c: &Controller, r: &Value) -> Result<Value> {
    check_saved(c,r)?;
    if !matches!(r["organization_stage"].as_str(),Some("applying"|"restoring"|"reconcile_required")) {
        return Ok(r.clone());
    }
    if let Some(report)=observe_success(c,r)? {return Ok(report);}
    if r["write_attempt"]["operation"]!="apply" {return Ok(r.clone());}
    let dir=Path::new(r["write_attempt"]["directory"].as_str().ok_or("操作位置无效")?);
    huaidj_audio_prepare::validate_owned_output(&c.state,dir)?;
    let p=dir.join("failure.json");
    if !p.is_file() || dir.join("COMMIT_ATTEMPTED.json").exists() || dir.join("receipt.json").exists(){return Ok(r.clone());}
    let (failure,fp)=read(&p)?;
    if failure["status"]!="failed_before_commit" {return Ok(r.clone());}
    let d=&r["confirmation"];
    if failure["database"]!=r["write_attempt"]["database"] || failure["database"]!=d["database"]["path"] {return Err("失败记录的目标不一致。".into());}
    let mut held=vec![fp];
    for fact in [&d["database"],&d["playlist_xml"]] {
        if fact.is_object(){
            let pin=ReadOnlyFile::open(Path::new(fact["path"].as_str().ok_or("目标无效")?))?;
            if pin.fact()!=*fact{return Ok(r.clone());}held.push(pin);
        }
    }
    let backup=dir.join("master.db.before.bak");
    if backup.is_file(){let pin=ReadOnlyFile::open(&backup)?;
        if pin.fact()["sha256"]!=d["database"]["sha256"]{return Err("失败操作备份无法核验。".into());}held.push(pin);}
    let root=c.job(&c.state.join("处理记录"))?;
    let mut report=r.clone();report["session"]=json!(root);report["organization_stage"]=json!("write_refused");report["status"]=json!("write_refused");report["rb_write"]=json!(false);
    report["failure_receipt"]=held[0].fact();
    report["curation_files"].as_array_mut().ok_or("记录无效")?.push(held[0].fact());
    if backup.is_file(){report["failed_operation_backup"]=held.last().unwrap().fact();report["curation_files"].as_array_mut().unwrap().push(held.last().unwrap().fact());}
    report["summary_text"]=json!("上次应用在提交前停止，已核对曲库和歌单未变。解除占用后可以重新预览；不会自动重试。");
    for pin in &held{pin.check()?;}save_new(&root.join("user-report.json"),&report)?;Ok(report)
}
fn observe_success(c:&Controller,r:&Value)->Result<Option<Value>>{
    let op=r["write_attempt"]["operation"].as_str().ok_or("缺少操作类型")?;
    let db=Path::new(r["write_attempt"]["database"].as_str().ok_or("缺少目标")?);
    fixed_local_database(db)?;
    let mut report=r.clone();let mut pins=vec![];
    if op=="apply"{
        let dir=Path::new(r["write_attempt"]["directory"].as_str().ok_or("缺少操作记录")?);
        huaidj_audio_prepare::validate_owned_output(&c.state,dir)?;let receipt=dir.join("receipt.json");
        if !receipt.is_file(){return Ok(None);}
        let (_,pin)=read(&receipt)?;report["application_receipt"]=pin.fact();
        let (v,_)=application_receipt(c,&report)?;
        let current=ReadOnlyFile::open(db)?;
        if v["database"]!=json!(db) || current.fact()["sha256"]!=v["database_sha256"]{return Ok(None);}current.check()?;
        report["organization_stage"]=json!("applied");report["summary_text"]=json!("已从保存记录核实应用完成，曲库与备份回读通过；可以撤销本次整理。");pins.push(pin.fact());
    }else if op=="restore"{
        let p=db.with_extension("restore-receipt.json");if !p.is_file(){return Ok(None);}
        let (v,pin)=read(&p)?;let (receipt,_)=application_receipt(c,r)?;let current=ReadOnlyFile::open(db)?;
        if v["status"]!="restored" || v["database"]!=json!(db) || v["sha256"]!=receipt["backup_sha256"] || current.fact()["sha256"]!=receipt["backup_sha256"] {return Ok(None);}
        let old=ReadOnlyFile::open(Path::new(v["preserved_previous"].as_str().ok_or("恢复前版本缺失")?))?;
        if old.fact()["sha256"]!=receipt["database_sha256"]{return Ok(None);}old.check()?;current.check()?;pin.check()?;
        let journals=&r["confirmation"]["prior_restore_journals"];
        if journals.is_object(){
            let archive=Path::new(r["session"].as_str().ok_or("操作位置无效")?).join("prior-restore-journals/archive.json");
            huaidj_audio_prepare::validate_owned_output(&c.state,&archive)?;let (m,mp)=read(&archive)?;
            let files=m["archived_files"].as_array().ok_or("历史归档无效")?;let sources=journals["files"].as_array().ok_or("历史范围无效")?;
            if m["schema"]!="mixtape.dj-restore-journal-archive.v1" || m["confirmation_sha256"]!=r["confirmation_sha256"] || m["prior_proof"]!=*journals || files.len()!=sources.len(){return Err("历史归档与本次撤销不符。".into());}
            for (f,src) in files.iter().zip(sources){
                let p=Path::new(f["path"].as_str().ok_or("历史归档位置无效")?);huaidj_audio_prepare::validate_owned_output(&c.state,p)?;
                let pin=ReadOnlyFile::open(p)?;
                if pin.fact()!=*f || f["sha256"]!=src["sha256"] || f["bytes"]!=src["bytes"]{return Err("历史归档校验失败。".into());}pin.check()?;pins.push(f.clone());
            }
            report["restore_journal_archive"]=mp.fact();pins.push(mp.fact());
        }
        report["observed_restore_result"]=v;report["organization_stage"]=json!("restored");report["summary_text"]=json!("已从保存记录核实撤销完成，原备份已恢复，撤销前版本与历史记录保留。");
    }else{return Err("操作类型无效。".into());}
    let (plan,_)=read(Path::new(r["adopted_plan"]["path"].as_str().ok_or("建议位置缺失")?))?;
    let (receipt,_)=application_receipt(c,&report)?;
    if check_xml_version(&plan,Some(&receipt),op=="apply").is_err(){return Ok(None);}
    if !receipt["playlist_xml"].is_object() && r["confirmation"]["playlist_xml"].is_object() {
        let expected=&r["confirmation"]["playlist_xml"];
        let pin=ReadOnlyFile::open(Path::new(expected["path"].as_str().ok_or("歌单位置缺失")?))?;
        if pin.fact()!=*expected {return Ok(None);}pin.check()?;
    }
    let root=c.job(&c.state.join("处理记录"))?;
    if op=="restore" {let value=report.as_object_mut().unwrap().remove("observed_restore_result").unwrap();let p=root.join("restore-result.json");save_new(&p,&value)?;let (_,pin)=read(&p)?;report["restored_result"]=pin.fact();pins.push(pin.fact());}
    report["session"]=json!(root);report["rb_write"]=json!(true);report["status"]=json!("completed");report["observed_without_execution"]=json!(true);
    report["curation_files"].as_array_mut().ok_or("记录无效")?.extend(pins);
    save_new(&root.join("user-report.json"),&report)?;Ok(Some(report))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn style_snapshot_fixture()->Value {
        json!({"database":"F:\\controlled.db","database_sha256":"b".repeat(64),"tables":{"djmdContent":[
            {"ID":"1","UUID":"u1","FolderPath":"F:\\generated.wav","Title":"Test","GenreID":"manual-genre","Rating":4,"Commnt":"manual notes","rb_local_deleted":0},
            {"ID":"2","UUID":"u2","FolderPath":"F:\\other.wav","Title":"Other","Rating":5,"Commnt":"keep"}]}})
    }
    #[test]
    fn explicit_style_plan_only_adds_confirmed_tags_and_scoped_playlists() {
        let r=style::review_fixture();let snapshot=style_snapshot_fixture();let p=style_plan(&snapshot,&r).unwrap();
        assert_eq!(p["changes"].as_array().unwrap().len(),1);
        assert_eq!(p["changes"][0]["before"],snapshot["tables"]["djmdContent"][0]);
        assert_eq!(p["changes"][0]["after"],json!({}));
        assert_eq!(p["changes"][0]["tags"],json!(["House"]));
        assert_eq!(p["groups"],json!([{"path":["风格","House"],"track_ids":["1"]}]));
        assert_eq!(p["options"]["require_release"],true);
        assert_eq!(p["options"]["rating"],false);assert_eq!(p["options"]["notes"],false);
        assert_eq!(p["provenance"]["release_verified"],false);assert_eq!(p["provenance"]["source_confidence"],"unknown");
        assert_eq!(style_fields(&p).unwrap().len(),1);
        assert!(fields(&p).is_err()); // Ratings still cannot inject tags/groups.
    }
    #[test]
    fn style_plan_rejects_changed_database_deleted_music_and_uuid() {
        let r=style::review_fixture();
        for (key,value) in [("UUID",json!("other")),("FolderPath",json!("F:\\different.wav")),("rb_local_deleted",json!(1))] {
            let mut snapshot=style_snapshot_fixture();snapshot["tables"]["djmdContent"][0][key]=value;
            assert!(style_plan(&snapshot,&r).is_err());
        }
        let mut snapshot=style_snapshot_fixture();snapshot["database_sha256"]=json!("changed");assert!(style_plan(&snapshot,&r).is_err());
    }
    #[test]
    fn style_plan_cannot_widen_scope_or_synthesize_missing_audio_evidence() {
        let snapshot=style_snapshot_fixture();let mut r=style::review_fixture();r["selected_ids"]=json!(["2"]);
        assert!(style_plan(&snapshot,&r).is_err());
        let mut r=style::review_fixture();r["style_decisions"][0]["audio"]["sha256"]=json!("short");r["items"][0]["audio"]=r["style_decisions"][0]["audio"].clone();
        assert!(style_plan(&snapshot,&r).is_err());
        let mut snapshot=style_snapshot_fixture();let row=snapshot["tables"]["djmdContent"][0].clone();snapshot["tables"]["djmdContent"].as_array_mut().unwrap().push(row);
        assert!(style_plan(&snapshot,&style::review_fixture()).is_err());
    }
    #[test]
    fn paired_xml_restore_uses_the_post_apply_version_then_restores_the_original() {
        let plan=json!({"snapshot":{"playlist_xml":{"path":"F:\\masterPlaylists6.xml","sha256":"original"}}});
        let receipt=json!({"playlist_xml":{"path":"F:\\masterPlaylists6.xml","sha256":"classified","backup_sha256":"original"}});
        assert_eq!(expected_xml(&plan,None,false)["sha256"],"original");
        assert_eq!(expected_xml(&plan,Some(&receipt),true)["sha256"],"classified");
        assert_eq!(expected_xml(&plan,Some(&receipt),false)["sha256"],"original");
        assert_eq!(expected_xml(&plan,Some(&json!({"playlist_xml":null})),true)["sha256"],"original");
    }
    #[test]
    fn existing_scope_cannot_widen_or_duplicate_selection() {
        let library=json!({"worklist_scope":{"schema":"mixtape.library-worklist-scope.v1","playlist_id":"p","eligible_ids":["3","1"],"holds":[{"track_id":"2","reason":"excluded"}]}});
        assert_eq!(selection(&library,Some("p")).unwrap()["track_ids"],json!(["3","1"]));
        assert!(selection(&library,None).is_err());
        let mut invalid=library;invalid["worklist_scope"]["eligible_ids"]=json!(["1","1"]);
        assert!(selection(&invalid,Some("p")).is_err());
    }
    #[test]
    fn review_exposes_real_before_after_and_rejects_other_fields() {
        let mut p=json!({"schema":"mixtape.curation-plan.v1","changes":[{"id":"1","before":{"Title":"Mix","Rating":0,"Commnt":"manual"},"after":{"Rating":3,"Commnt":"manual [MIXTAPE]+1.2dB[/MIXTAPE]"},"tags":[]}]});
        let f=fields(&p).unwrap();assert_eq!(f.len(),2);assert!(f.iter().any(|v|v["before"]=="manual"));
        p["changes"][0]["after"]["Cue"]=json!(1);assert!(fields(&p).is_err());
    }
    #[test]
    fn adoption_requires_exact_selected_fields_audio_identity_and_original_values() {
        let p=json!({"schema":"mixtape.curation-plan.v1","snapshot":{"database":"F:\\controlled.db"},"groups":[],"changes":[{"id":"1","before":{"Title":"Mix","Rating":0,"Commnt":"manual","UUID":"u"},"after":{"Rating":3,"Commnt":"manual block"},"tags":[],"uuid":"u","path":"F:\\tone.wav","audio_sha256":"a"}]});
        let selected=[AcceptedField{id:"1".into(),field:"Rating".into()}];
        let mut a=p.clone();a["changes"][0]["after"].as_object_mut().unwrap().remove("Commnt");
        assert!(validate_adoption(&p,&a,&selected).is_ok());
        let mut changed=a.clone();changed["changes"][0]["after"]["Rating"]=json!(5);assert!(validate_adoption(&p,&changed,&selected).is_err());
        let mut changed=a.clone();changed["changes"][0]["audio_sha256"]=json!("different");assert!(validate_adoption(&p,&changed,&selected).is_err());
        let mut changed=a.clone();changed["snapshot"]["database"]=json!("F:\\other.db");assert!(validate_adoption(&p,&changed,&selected).is_err());
        assert!(validate_adoption(&p,&a,&[AcceptedField{id:"1".into(),field:"Commnt".into()}]).is_err());
    }
    #[test]
    fn write_confirmation_binds_operation_plan_and_current_database_bytes() {
        let root=std::env::temp_dir().join(format!("confirmation-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let db=root.join("generated.db");fs::write(&db,b"generated controlled bytes").unwrap();
        let pin=ReadOnlyFile::open(&db).unwrap();
        let d=json!({"schema":"mixtape.dj-organization-confirmation.v1","operation":"apply","database":pin.fact(),"playlist_xml":null,"adopted_plan":{"path":"controlled"},"adopted_plan_sha256":"specific","receipt":null});
        let file=root.join("confirmation.json");save_new(&file,&d).unwrap();let (_,f)=read(&file).unwrap();
        let r=json!({"organization_stage":"apply_preview","confirmation":d,"confirmation_file":f.fact(),"confirmation_sha256":canonical(&d).unwrap(),"adopted_plan":d["adopted_plan"],"adopted_plan_sha256":"specific"});
        let approved=canonical(&d).unwrap();assert!(validate_confirmation(&r,"apply",&approved).is_ok());
        assert!(validate_confirmation(&r,"restore",&approved).is_err());assert!(validate_confirmation(&r,"apply","stale").is_err());
        drop(pin);fs::write(&db,b"later change").unwrap();assert!(validate_confirmation(&r,"apply",&approved).is_err());
    }
    #[test]
    fn mutation_actions_cannot_supply_database_paths_or_skip_confirmation() {
        for text in [r#"{"action":"apply_organization"}"#,r#"{"action":"restore_organization","confirmation_sha256":"x","database":"F:\\other.db"}"#,r#"{"action":"apply_organization","confirmation_sha256":"x","live":true}"#] {
            assert!(serde_json::from_str::<Action>(text).is_err());
        }
        assert!(serde_json::from_str::<Action>(r#"{"action":"preview_organization_restore"}"#).is_ok());
    }
    #[test]
    fn journal_archive_uses_curators_single_writer_lock_and_preserves_foreign_lock() {
        let root=std::env::temp_dir().join(format!("archive-lock-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let db=root.join("generated.db");let path=PathBuf::from(format!("{}.huaidj-writer.lock",db.display()));
        let first=ArchiveLock::acquire(&db,"controlled",&root).unwrap();assert!(path.is_file());
        // A live holder is still refused, both through its handle and through its record.
        assert!(ArchiveLock::acquire(&db,"second",&root).is_err());
        drop(first);assert!(!path.exists());
        // The lock states its owner instead of being an anonymous file.
        let second=ArchiveLock::acquire(&db,"controlled",&root).unwrap();
        let record=second._lock.record().unwrap();
        assert_eq!(record.schema,huaidj_rekordbox_scope::writer_lock::LOCK_SCHEMA);
        assert_eq!(record.pid,std::process::id());
        assert!(record.writer.starts_with("curation-archive-"));
        assert!(record.process_started_100ns>0);
        drop(second);
        // A foreign lock whose recorded owner is alive is refused and preserved.
        fs::write(&path,serde_json::to_vec(&json!({"schema":huaidj_rekordbox_scope::writer_lock::LOCK_SCHEMA,
            "writer":"other","pid":std::process::id(),"process_started_100ns":huaidj_rekordbox_scope::writer_lock::current_process_start().unwrap(),
            "host":huaidj_rekordbox_scope::writer_lock::host_name(),"created_unix_ms":1})).unwrap()).unwrap();
        let refused=ArchiveLock::acquire(&db,"controlled",&root).unwrap_err();
        assert!(refused.contains(huaidj_rekordbox_scope::writer_lock::REFUSED_OWNER_ALIVE),"{refused}");
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap()["writer"],"other");
        // A crashed owner's lock is taken over, and the old bytes plus the
        // decision are recorded as evidence before anything continues.
        fs::write(&path,b"pid=4294967294 operation=archive-crashed").unwrap();
        let recovered=ArchiveLock::acquire(&db,"controlled",&root).unwrap();
        let evidence:Value=serde_json::from_slice(&fs::read(root.join("writer-lock-evidence.json")).unwrap()).unwrap();
        let event=&evidence["events"][0];
        assert_eq!(event["lock"]["content_text"],"pid=4294967294 operation=archive-crashed");
        assert_eq!(event["action"]["kind"],"exclusive_takeover");
        assert_eq!(event["action"]["old_content_preserved_in_this_record"],true);
        drop(recovered);assert!(!path.exists());
    }
    #[test]
    fn archived_originals_are_removed_only_while_the_archived_identity_matches() {
        let root=std::env::temp_dir().join(format!("archive-delete-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let library=root.join("library");fs::create_dir(&library).unwrap();
        fs::write(library.join("master.db"),b"live database controlled fixture").unwrap();
        let journal=library.join("master.db.before-restore.db");fs::write(&journal,b"archived journal bytes").unwrap();
        let record=ReadOnlyFile::open(&journal).unwrap().fact();
        let removed=remove_archived_originals(std::slice::from_ref(&record)).unwrap();
        assert_eq!(removed.len(),1);assert_eq!(removed[0]["sha256"],record["sha256"]);assert!(!journal.exists());
        // A path whose content changed after archiving is refused and preserved.
        fs::write(&journal,b"archived journal bytes").unwrap();
        let record=ReadOnlyFile::open(&journal).unwrap().fact();
        fs::write(&journal,b"someone else wrote here").unwrap();
        assert!(remove_archived_originals(std::slice::from_ref(&record)).is_err());
        assert_eq!(fs::read(&journal).unwrap(),b"someone else wrote here");
        // A journal outside the database's own directory is refused.
        let outside=root.join("elsewhere.db");fs::write(&outside,b"archived journal bytes").unwrap();
        let outside_record=ReadOnlyFile::open(&outside).unwrap().fact();
        assert!(remove_archived_originals(std::slice::from_ref(&outside_record)).is_err());
        assert!(outside.exists());
        // A journal that another handle keeps open for writing is refused.
        fs::write(&journal,b"archived journal bytes").unwrap();
        let busy=ReadOnlyFile::open(&journal).unwrap();
        let record=busy.fact();
        assert!(remove_archived_originals(std::slice::from_ref(&record)).is_err());
        drop(busy);assert!(journal.exists());
    }
    #[test]
    fn records_are_published_atomically_and_never_overwrite_the_previous_one() {
        let root=std::env::temp_dir().join(format!("atomic-record-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let record=root.join("user-report.json");
        save_new(&record,&json!({"schema":"mixtape.dj-organization.v1","generation":1})).unwrap();
        assert!(save_new(&record,&json!({"schema":"mixtape.dj-organization.v1","generation":2})).is_err());
        let stored:Value=serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        assert_eq!(stored["generation"],1);
        // A complete document plus nothing else: no staging file survives.
        assert_eq!(fs::read_dir(&root).unwrap().filter_map(|e|e.ok()).count(),1);
        // Records outside the validated tree are refused before anything is written.
        assert!(save_new(Path::new("relative-record.json"),&json!({})).is_err());
        assert!(save_new(&root.join("..").join("escape.json"),&json!({})).is_err());
        assert!(!root.parent().unwrap().join("escape.json").exists());
        assert!(save_new(&root.join("missing-dir").join("record.json"),&json!({})).is_err());
    }
    #[test]
    fn full_library_documents_have_separate_bounds_and_pinned_identity() {
        let root=std::env::temp_dir().join(format!("library-document-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let path=root.join("generated-library.json");
        let mut file=fs::OpenOptions::new().write(true).create_new(true).open(&path).unwrap();
        file.write_all(br#"{"schema":"mixtape.curation-catalog.v1","tables":{}}"#).unwrap();
        let spaces=vec![b' ';1024*1024];for _ in 0..33 {file.write_all(&spaces).unwrap();}file.sync_all().unwrap();drop(file);
        let (value,pin)=read(&path).unwrap();assert_eq!(value["schema"],"mixtape.curation-catalog.v1");assert!(pin.fact()["bytes"].as_u64().unwrap()>32*1024*1024);
        assert_eq!(pin.raw_limit(32*1024*1024).unwrap_err(),"document_limit");pin.check().unwrap();drop(pin);
        let huge=root.join("oversized-generated-library.json");let file=fs::OpenOptions::new().write(true).create_new(true).open(&huge).unwrap();file.set_len(128*1024*1024+1).unwrap();drop(file);
        assert!(matches!(read(&huge),Err(e) if e.contains("128 MiB")));
    }
}
