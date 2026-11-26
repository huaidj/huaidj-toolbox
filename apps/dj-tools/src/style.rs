// SPDX-License-Identifier: GPL-3.0-or-later
//! DJ-facing offline classification. Human review is saved separately from a
//! verified release source. Explicit choices use the existing Curator writer.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_style_classifier::{Assets,Fact,Input,Request};
use std::collections::{BTreeMap,BTreeSet};
use std::io::Write;
#[derive(Debug,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub struct StyleChoice {pub id:String,pub class_name:String}
fn save(path:&Path,value:&Value)->Result<()> {
    let mut file=fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e|e.to_string())?;
    file.write_all(&serde_json::to_vec_pretty(value).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
    file.sync_all().map_err(|e|e.to_string())
}
fn fact(path:PathBuf,sha:&str)->Result<Fact> {
    huaidj_conversion_outcome::validate_local_path(&path)?;
    huaidj_identity_cover::source_index::no_links(&path)?;
    let bytes=fs::metadata(&path).map_err(|_|"分类资源尚未完整安装，请更新整套 坏DJ工具箱 后重试。")?.len();
    Ok(Fact{path,sha256:sha.into(),bytes})
}
fn assets(c:&Controller)->Result<Assets> {
    let root=c.backend.parent().ok_or("分类工具位置未确认")?;
    let model=root.join("models/style");
    Ok(Assets{model:fact(model.join("audio-model.onnx"),huaidj_style_classifier::MODEL_SHA)?,vectors:fact(model.join("text-vectors.json"),huaidj_style_classifier::VECTORS_SHA)?,runtime:fact(model.join("onnxruntime.dll"),huaidj_style_classifier::RUNTIME_SHA)?,ffmpeg:fact(root.join("tools/scan/ffmpeg.exe"),huaidj_style_classifier::FFMPEG_SHA)?})
}
pub(super) fn analyze(c:&Controller,playlist:Option<&str>,emit:&dyn Fn(Value))->Result<Value> {
    let library=c.library.as_ref().ok_or("请先读取 rekordbox 曲库")?;
    let scope=&library["worklist_scope"];
    if scope["schema"]!="mixtape.library-worklist-scope.v1" || scope["playlist_id"]!=json!(playlist) {return Err("歌单范围已变化，请重新读取后分类。".into());}
    let ids:Vec<String>=serde_json::from_value(scope["eligible_ids"].clone()).map_err(|_|"分类范围尚未核验")?;
    if ids.is_empty() || ids.len()>100000 || ids.iter().collect::<BTreeSet<_>>().len()!=ids.len() {return Err("当前没有可分类的音乐，或曲目范围不明确。".into());}
    let rows:BTreeMap<_,_>=library["objects"].as_array().ok_or("曲目资料未读取")?.iter().map(|r|(r["track_id"].as_str().unwrap_or("").to_owned(),r.clone())).collect();
    let mut inputs=vec![];
    for id in &ids {
        let row=rows.get(id).ok_or("曲目资料与所选歌单不一致")?;
        inputs.push(Input{id:id.clone(),uuid:row["uuid"].as_str().ok_or("曲目身份缺失，当前曲库保持原样")?.into(),path:PathBuf::from(row["path"].as_str().ok_or("曲目位置未读取")?)});
    }
    let database=Path::new(library["database"].as_str().ok_or("资料库位置未核验")?);
    let db=ReadOnlyFile::open(database)?;
    if db.fact()["sha256"]!=library["database_sha256"] {return Err("资料库已变化，请重新读取后分类。".into());}
    let root=c.job(&c.state.join("处理记录"))?;
    let cache=c.state.join("风格缓存");huaidj_audio_prepare::validate_owned_output(&c.state,&cache)?;
    fs::create_dir_all(&cache).map_err(|e|e.to_string())?;
    let request=Request{schema:"mixtape.style-request.v1".into(),assets:assets(c)?,inputs,cache};
    let request_file=root.join("style-request.json");save(&request_file,&serde_json::to_value(&request).map_err(|e|e.to_string())?)?;
    emit(json!({"phase":"preparing","message":"正在离线分析音乐风格；原文件、标签和 Cue 点保留。"}));
    let mut analysis=huaidj_style_classifier::analyze(&request,&c.cancel,emit).map_err(|e|format!("分类未完成：{e}。已保存的结果保留。"))?;
    db.check()?;
    let analysis_file=root.join("style-analysis.json");save(&analysis_file,&analysis)?;
    let analysis_pin=ReadOnlyFile::open(&analysis_file)?;let request_pin=ReadOnlyFile::open(&request_file)?;
    for item in analysis["items"].as_array_mut().ok_or("分类结果无法读取")? {
        let row=rows.get(item["id"].as_str().ok_or("分类曲目身份无效")?).ok_or("分类结果超出歌单")?;
        for name in ["title","artist","album","genre","notes","manual_rating","object_ref"] {item[name]=row[name].clone();}
        item["track_id"]=item["id"].clone();
    }
    let mut report=json!({"schema":"mixtape.dj-style.v1","session":root,"adapter_task":"organize","organization_kind":"organize","adapter_playlist_id":playlist,"status":analysis["status"],"items":analysis["items"],"database":db.fact(),"selected_ids":ids,"analysis":analysis_pin.fact(),"curation_files":[request_pin.fact(),analysis_pin.fact()],"cache_hits":analysis["cache_hits"],"held_count":analysis["held_count"],"remaining_count":analysis["remaining_count"],"selected_count":analysis["selected_count"],"processed_count":analysis["processed_count"],"decoded_segments":analysis["decoded_segments"],"model_session_loaded":analysis["model_session_loaded"],"model_revision":analysis["model_revision"],"scores_are_calibrated_probabilities":false,"source_confidence":"unknown","review_required":true,"scope_holds":scope["holds"],"source_write":false,"rb_write":false,"production_accepted":false});
    report["summary_text"]=json!(format!("已处理 {} 首；{} 首暂未完成，{} 首等待继续。风格供你确认，发行来源仍待核实；曲库未修改。",analysis["processed_count"],analysis["held_count"],analysis["remaining_count"]));
    save(&root.join("user-report.json"),&report)?;Ok(report)
}
pub(super) fn verify_saved(c:&Controller,report:&Value)->Result<()> {
    if report["schema"]!="mixtape.dj-style.v1" || report["rb_write"]!=false || report["source_write"]!=false {return Err("分类记录版本或保护状态无效".into());}
    verify_basis(c,report)
}
fn read_basis(c:&Controller,fact:&Value)->Result<Value> {
    let p=Path::new(fact["path"].as_str().ok_or("分类依据位置缺失")?);
    huaidj_audio_prepare::validate_owned_output(&c.state,p)?;
    let pin=ReadOnlyFile::open(p)?;
    if pin.fact()!=*fact {return Err("分类依据已变化，请重新核实。".into());}
    let v=serde_json::from_slice(&pin.organization_document_bytes()?).map_err(|_|"分类依据无法读取")?;
    pin.check()?;Ok(v)
}
pub(super) fn verify_basis(c:&Controller,report:&Value)->Result<()> {
    if !((report["schema"]=="mixtape.dj-style.v1") ||
        (report["schema"]=="mixtape.dj-organization.v1" && report["organization_kind"]=="organize")) ||
        report["source_write"]!=false || report["source_confidence"]!="unknown" ||
        report["scores_are_calibrated_probabilities"]!=false {
        return Err("分类记录的来源和保护状态无效".into());
    }
    for f in report["curation_files"].as_array().ok_or("分类记录缺少依据")? {
        let p=Path::new(f["path"].as_str().ok_or("分类依据位置缺失")?);
        huaidj_audio_prepare::validate_owned_output(&c.state,p)?;
        let pin=ReadOnlyFile::open(p)?;
        if pin.fact()!=*f {return Err("分类依据已变化，保存结果保留，请重新核实。".into());}
        pin.check()?;
    }
    let files=report["curation_files"].as_array().unwrap();
    if !files.contains(&report["analysis"]) {return Err("分类记录缺少原始分析依据".into());}
    let request=read_basis(c,files.first().ok_or("分类请求缺失")?)?;
    let analysis=read_basis(c,&report["analysis"])?;
    let ids:Vec<_>=request["inputs"].as_array().ok_or("分类范围缺失")?.iter().map(|r|r["id"].clone()).collect();
    if request["schema"]!="mixtape.style-request.v1" || json!(ids)!=report["selected_ids"] ||
        analysis["formal_library_write"]!=false || analysis["audio_uploaded"]!=false {
        return Err("分类依据与保存范围不一致".into());
    }
    let original=analysis["items"].as_array().ok_or("原始分类结果缺失")?;
    let current=report["items"].as_array().ok_or("分类结果缺失")?;
    if original.len()!=current.len() {return Err("分类结果范围已变化".into());}
    for (old,row) in original.iter().zip(current) {
        for key in ["id","uuid","path","state","audio","candidates"] {
            if old[key]!=row[key] {return Err("分类候选或音频身份已变化".into());}
        }
    }
    if report["decision_file"].is_object() {
        if !files.contains(&report["decision_file"]) {return Err("风格选择依据缺失".into());}
        let d=read_basis(c,&report["decision_file"])?;
        if d["schema"]!="mixtape.style-decisions.v1" || d["analysis"]!=report["analysis"] ||
            d["selected_ids"]!=report["selected_ids"] || d["decisions"]!=report["style_decisions"] || d["rb_write"]!=false {
            return Err("风格选择与原始审阅记录不一致".into());
        }
        validate_decisions(report,&d["decisions"])?;
    }
    super::style_sources::verify_saved(c,report)?;
    Ok(())
}
pub(super) fn validate_decisions(r:&Value,decisions:&Value)->Result<()> {
    let rows=r["items"].as_array().ok_or("分类结果缺失")?;
    let decisions=decisions.as_array().ok_or("尚未保存风格选择")?;
    let mut unique=BTreeSet::new();
    if decisions.is_empty() || decisions.len()>100000 {return Err("尚未保存风格选择".into());}
    for d in decisions {
        let id=d["id"].as_str().ok_or("风格选择缺少曲目身份")?;
        if !unique.insert(id) || d["human_confirmed"]!=true || d["source_confidence"]!="unknown" || d["release_verified"]!=false {
            return Err("风格选择重复或来源声明无效".into());
        }
        let row=rows.iter().find(|r|r["id"]==id).ok_or("风格选择超出本次范围")?;
        let candidate=row["candidates"].as_array().ok_or("风格候选缺失")?.iter().find(|x|x["class_name"]==d["class_name"]).ok_or("选择并非本次分析的候选")?;
        if row["state"]!="suggested" || row["uuid"]!=d["uuid"] || row["audio"]!=d["audio"] || candidate["cosine_similarity"]!=d["cosine_similarity"] {
            return Err("风格选择的曲目或候选依据已变化".into());
        }
    }Ok(())
}
pub(super) fn adopt(c:&Controller,sha:&str,accepted:&[StyleChoice],emit:&dyn Fn(Value))->Result<Value> {
    let r=c.last.as_ref().ok_or("请先分析所选音乐的风格")?;
    if r["schema"]=="mixtape.dj-organization.v1" {
        curation::check_saved(c,r)?;
        if !matches!(r["organization_stage"].as_str(),Some("adopted"|"apply_preview"|"write_refused")) {
            return Err("本次分类已进入写入或撤销步骤；新选择需要重新分析。".into());
        }
    } else {verify_saved(c,r)?;}
    if r["analysis"]["sha256"]!=sha || accepted.is_empty() || accepted.len()>100000 {return Err("分类结果已变化或尚未选择建议。".into());}
    let mut unique=BTreeSet::new();let mut decisions=vec![];
    for selected in accepted {
        if !unique.insert(&selected.id) {return Err("同一曲目不能保存两个风格选择。".into());}
        let row=r["items"].as_array().ok_or("分类曲目缺失")?.iter().find(|x|x["id"]==selected.id).ok_or("选择超出本次歌单")?;
        let candidate=row["candidates"].as_array().ok_or("这首音乐尚未生成风格建议")?.iter().find(|x|x["class_name"]==selected.class_name).ok_or("选择并非本次分析的建议")?;
        let p=Path::new(row["path"].as_str().ok_or("曲目位置未读取")?);let audio=ReadOnlyFile::open(p)?;
        if audio.fact()!=row["audio"] {return Err("音乐内容或位置已变化，请重新分类后选择。".into());}
        audio.check()?;
        decisions.push(json!({"id":selected.id,"uuid":row["uuid"],"audio":row["audio"],"class_name":selected.class_name,"cosine_similarity":candidate["cosine_similarity"],"human_confirmed":true,"source_confidence":"unknown","release_verified":false}));
    }
    let root=c.job(&c.state.join("处理记录"))?;
    let file=root.join(format!("style-decisions-{}.json",SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e|e.to_string())?.as_nanos()));
    save(&file,&json!({"schema":"mixtape.style-decisions.v1","analysis":r["analysis"],"selected_ids":r["selected_ids"],"decisions":decisions,"rb_write":false}))?;
    let pin=ReadOnlyFile::open(&file)?;let mut result=r.clone();result["session"]=json!(root);result["curation_files"].as_array_mut().unwrap().push(pin.fact());
    result["style_decisions"]=json!(decisions);result["decision_file"]=pin.fact();
    result["summary_text"]=json!(format!("已保存 {} 首风格选择，可继续核对；尚未应用到曲库。",accepted.len()));
    curation::prepare_styles(c,&result,emit)
}

#[cfg(test)]
pub(super) fn review_fixture()->Value {
    let audio=json!({"path":"F:\\generated.wav","sha256":"a".repeat(64),"bytes":16,"file_id":"controlled"});
    json!({"database":{"path":"F:\\controlled.db","sha256":"b".repeat(64)},"selected_ids":["1","2"],
        "analysis":{"sha256":"analysis"},"decision_file":{"sha256":"review"},
        "items":[{"id":"1","uuid":"u1","path":"F:\\generated.wav","state":"suggested","audio":audio,"candidates":[{"class_name":"House","cosine_similarity":0.4}]}],
        "style_decisions":[{"id":"1","uuid":"u1","audio":audio,"class_name":"House","cosine_similarity":0.4,"human_confirmed":true,"source_confidence":"unknown","release_verified":false}]})
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_choice_is_bound_to_audio_identity_and_exact_candidate() {
        let r=review_fixture();assert!(validate_decisions(&r,&r["style_decisions"]).is_ok());
        for key in ["uuid","class_name","cosine_similarity","audio"] {
            let mut decisions=r["style_decisions"].clone();decisions[0][key]=json!("changed");
            assert!(validate_decisions(&r,&decisions).is_err(),"{key}");
        }
    }
    #[test]
    fn human_choice_does_not_verify_a_release_or_probability() {
        let r=review_fixture();
        for (key,value) in [("release_verified",json!(true)),("source_confidence",json!("confirmed")),("human_confirmed",json!(false))] {
            let mut decisions=r["style_decisions"].clone();decisions[0][key]=value;
            assert!(validate_decisions(&r,&decisions).is_err(),"{key}");
        }
    }
    #[test]
    fn duplicate_empty_and_outside_choices_cannot_be_applied() {
        let r=review_fixture();let d=&r["style_decisions"][0];
        assert!(validate_decisions(&r,&json!([d,d])).is_err());
        assert!(validate_decisions(&r,&json!([])).is_err());
        let mut outside=d.clone();outside["id"]=json!("2");assert!(validate_decisions(&r,&json!([outside])).is_err());
    }
    #[test]
    fn held_music_cannot_become_an_explicit_style_choice() {
        let mut r=review_fixture();r["items"][0]["state"]=json!("held");
        assert!(validate_decisions(&r,&r["style_decisions"]).is_err());
    }
}
