//! The native picker and shared request use the same committed scope.
use serde_json::Value;
use std::path::{Path, PathBuf};
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Range {
    Selected,
    All,
    Playlist(String),
}
pub fn quality_scan_options(fresh:bool,cache:Option<&Path>)->Vec<String>{
    if fresh{return vec!["--fresh".into(),"yes".into()];}
    let mut args=vec!["--cache-only".into(),"yes".into()];if let Some(path)=cache{args.extend(["--cache".into(),path.to_string_lossy().into_owned()]);}args
}
/// Pressing Scan is the explicit user operation. An initial empty view has no
/// cache to review; existing libraries retain the established cache-only default.
pub fn quality_scan_options_for_view(fresh:bool,cache:Option<&Path>,view:&Value)->Vec<String>{
    quality_scan_options(fresh || (view["initial_library"]==true && cache.is_none()),cache)
}
pub fn range(checked: bool, playlists: &[Value], index: isize) -> Result<Range, String> {
    if !checked {
        return Ok(Range::Selected);
    }
    let p = usize::try_from(index)
        .ok()
        .and_then(|n| playlists.get(n))
        .ok_or("请选择全库或明确歌单")?;
    match p["id"].as_str() {
        Some("__whole_library__") => Ok(Range::All),
        Some(id) if !id.is_empty() => Ok(Range::Playlist(id.into())),
        _ => Err("歌单身份缺失".into()),
    }
}
pub fn scope_args(range: &Range) -> Vec<String> {
    match range {
        Range::Playlist(id) => vec!["--playlist-id".into(), id.clone()],
        _ => vec!["--scope".into(), "all".into()],
    }
}
pub fn execution_args(
    view: &Value,
    range: &Range,
    objects: &[Value],
    selected: &[usize],
    filtering: bool,
    cover: bool,
) -> Result<Vec<String>, String> {
    let scope = &view["worklist_scope"];
    if !scope.is_object() {
        return Err("先打开保存的范围任务".into());
    }
    let expected = match range {
        Range::Playlist(id) => Some(id.as_str()),
        _ => None,
    };
    if scope["playlist_id"].as_str() != expected {
        return Err("范围尚未回读一致，请重新选择范围后等待完成".into());
    }
    if selected.is_empty() && (matches!(range, Range::Selected) || filtering) {
        return Err("请明确选曲，或清除搜索并勾选执行整个全库/歌单范围".into());
    }
    let mut args = vec![];
    if !cover {
        if let Range::Playlist(id) = range {
            args.extend(["--playlist-id".into(), id.clone()]);
        }
        if selected.is_empty() && matches!(range, Range::All) {
            args.extend(["--scope".into(), "all".into()]);
        }
    }
    let allowed = scope["objects"].as_array().ok_or("保存范围对象缺失")?;
    let mut seen = std::collections::BTreeSet::new();
    for n in selected {
        let row = objects.get(*n).ok_or("选择已过期")?;
        let id = row["track_id"].as_str().ok_or("精确曲目身份缺失")?;
        let matches = allowed
            .iter()
            .filter(|r| {
                r["object_ref"] == row["object_ref"]
                    && r["track_id"] == row["track_id"]
                    && r["uuid"] == row["uuid"]
            })
            .count();
        if matches != 1 || !seen.insert(id) {
            return Err("选曲不属于当前精确范围或身份重复".into());
        }
        if scope["holds"]
            .as_array()
            .is_some_and(|a| a.iter().any(|h| h["object_ref"] == row["object_ref"]))
            || row["history"]["excluded"] == true
            || row["state"] == "excluded"
        {
            return Err("排除或待核对曲目不能执行".into());
        }
        if cover
            && row["cover_state"].as_str() == Some("existing_reference_unverified_current_image")
        {
            return Err("已有图片引用不属于缺图补全目标".into());
        }
        args.extend(["--track-id".into(), id.into()]);
    }
    Ok(args)
}
pub fn rows(view: &Value) -> Option<Vec<Value>> {
    view["objects"].as_array().map(|r| {
        let mut out = r.clone();
        if view["history_session"].is_string() {
            if let Some(existing) = view["existing_objects"].as_array() {
                out.extend(existing.iter().cloned());
            }
        }
        if let Some(scope) = view["worklist_scope"]["objects"].as_array() {
            out.retain(|o| scope.iter().any(|r| r["object_ref"] == o["object_ref"]));
        }
        out
    })
}
pub fn whole_count(view: &Value) -> u64 {
    view["library_summary"]["records"]
        .as_u64()
        .unwrap_or_else(|| {
            view["library_summary"]["missing_rows"]
                .as_u64()
                .unwrap_or(0)
                + view["library_summary"]["existing_reference_rows"]
                    .as_u64()
                    .unwrap_or(0)
        })
}
pub fn merge_progress(objects: &mut [Value], report: &Value) {
    for o in objects {
        if let Some(item) = report["items"].as_array().and_then(|items| {
            items.iter().find(|i| {
                i["path"]
                    .as_str()
                    .zip(o["path"].as_str())
                    .is_some_and(|(a, b)| {
                        a.replace('/', "\\")
                            .eq_ignore_ascii_case(&b.replace('/', "\\"))
                    })
            })
        }) {
            for field in [
                "state",
                "action",
                "quality",
                "scan",
                "spectrum",
                "cache_reused",
                "source_authenticity",
                "quality_score",
            ] {
                o[field] = item[field].clone();
            }
            o["progress_verified"] = Value::Bool(false);
        }
    }
}
pub fn recovery_root(
    run: &Path,
    receipt: &Value,
    requested_new_root: &Path,
) -> Result<PathBuf, String> {
    if matches!(receipt["kind"].as_str(), Some("cover" | "cover_queue")) {
        Ok(run.parent().ok_or("封面工作根缺失")?.into())
    } else {
        Ok(requested_new_root.into())
    }
}
/// Native adapter forwards to the same guided service; none of these UI values grant write authority.
pub fn configured_cover_args(action:usize, preview:Option<(&Path,&str)>, task:Option<(&Path,&Path,&str)>, view:&Value, range:&Range, objects:&[Value], selected:&[usize], filtering:bool)->Result<Vec<String>,String> {
    let operation=match action {0=>"configured-cover-preview",1=>"configured-cover-status",2=>"configured-cover-dry-run",3=>"configured-cover-restore",4=>"configured-cover-publish",5=>"configured-publisher-status",6=>"configured-cover-publish-restore",_=>return Err("明确选择配置库操作".into())};
    let mut args=vec!["guided".into(),operation.into()];
    if action==0 {
        if selected.is_empty() || selected.len()>3 {return Err("配置库首批必须明确选择 1 至 3 首已复核缺图曲目".into());}
        let (p,sha)=preview.ok_or("先生成保存范围的已复核缺图预览")?;
        let root=p.parent().ok_or("历史预览工作根缺失")?;
        args.extend(["--workdir".into(),root.to_string_lossy().into_owned(),"--preview".into(),p.to_string_lossy().into_owned(),"--preview-sha".into(),sha.into()]);
        args.extend(execution_args(view,range,objects,selected,filtering,true)?);
    } else {
        let (root,run,sha)=task.ok_or("先生成或打开配置库保存任务")?;
        args.extend(["--workdir".into(),root.to_string_lossy().into_owned()]);
        if action!=5 {args.extend(["--run".into(),run.to_string_lossy().into_owned(),"--session-sha".into(),sha.into()]);}
    }
    args.push("--json".into());
    Ok(args)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn default_quality_execution_cannot_fall_back_to_decoding() {
        assert_eq!(quality_scan_options(false,None),vec!["--cache-only","yes"]);
        assert_eq!(quality_scan_options(true,Some(Path::new("C:/old.json"))),vec!["--fresh","yes"]);
        assert_eq!(quality_scan_options(false,Some(Path::new("C:/old.json"))),vec!["--cache-only","yes","--cache","C:/old.json"]);
    }
    #[test]
    fn initial_scan_is_explicit_and_existing_cache_defaults_stay_unchanged() {
        assert_eq!(quality_scan_options_for_view(false,None,&json!({"initial_library":true})),vec!["--fresh","yes"]);
        assert_eq!(quality_scan_options_for_view(false,None,&json!({})),vec!["--cache-only","yes"]);
        assert_eq!(quality_scan_options_for_view(false,Some(Path::new("C:/new.json")),&json!({"initial_library":true})),vec!["--cache-only","yes","--cache","C:/new.json"]);
    }
    fn view() -> Value {
        json!({"history_session":"saved","objects":[{"object_ref":"a","track_id":"1","uuid":"u","path":"C:/one.wav"}],"existing_objects":[{"object_ref":"b","track_id":"2","uuid":"v","cover_state":"existing_reference_unverified_current_image"}],"worklist_scope":{"playlist_id":null,"objects":[{"object_ref":"a","track_id":"1","uuid":"u"},{"object_ref":"b","track_id":"2","uuid":"v"}],"holds":[]}})
    }
    #[test]
    fn configured_cover_mapper_requires_explicit_small_current_scope_and_saved_task() {
        let v=view(); let o=rows(&v).unwrap();
        let preview=Some((Path::new("C:/owned/saved"),"previewSHA"));
        assert!(configured_cover_args(0,preview,None,&v,&Range::All,&o,&[],false).is_err());
        assert!(configured_cover_args(0,preview,None,&v,&Range::All,&o,&[1],false).is_err());
        let args=configured_cover_args(0,preview,None,&v,&Range::Selected,&o,&[0],false).unwrap();
        assert_eq!(&args[..2],["guided","configured-cover-preview"]);
        assert!(args.windows(2).any(|a|a==["--track-id","1"]));
        assert!(configured_cover_args(2,None,None,&v,&Range::All,&o,&[],false).is_err());
        let task=Some((Path::new("C:/owned"),Path::new("C:/owned/task"),"taskSHA"));
        for action in 1..=5 {let a=configured_cover_args(action,None,task,&v,&Range::All,&o,&[],false).unwrap();assert_eq!(&a[2..4],["--workdir","C:/owned"].map(String::from));}
    }
    #[test]
    #[ignore="explicit author-owned CLI and saved configured preflight; status/policy only, no audio/asset scans or UI"]
    fn configured_native_mapper_actual_cli_status_and_disabled_policy() {
        let exe=PathBuf::from(std::env::var_os("MIXTAPE_PUBLISHER_MAPPER_CLI").expect("owned CLI"));
        let run=PathBuf::from(std::env::var_os("MIXTAPE_PUBLISHER_MAPPER_PREFLIGHT").expect("owned saved preflight"));
        let pin=huaidj_audio_prepare::ReadOnlyFile::open(&run.join("configured-preview.json")).unwrap();let doc=pin.json().unwrap();pin.check().unwrap();
        let root=PathBuf::from(doc["root"].as_str().unwrap());huaidj_audio_prepare::validate_owned_output(&root,&run).unwrap();
        let fact=pin.fact();let sha=fact["sha256"].as_str().unwrap();
        for action in [1,4,5] {
            let args=configured_cover_args(action,None,Some((&root,&run,sha)),&Value::Null,&Range::Selected,&[],&[],false).unwrap();
            let mut command=huaidj_conversion_core::subprocess::background(&exe);
            if exe.file_name().is_some_and(|n|n=="HuaiDJWorkbench.exe") {command.arg("--cli");}
            let output=command.args(&args).output().unwrap();let result:Value=serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(output.status.code(),Some(if action==4 {2}else{0}),"{result}");
            if action==1 {assert_eq!(result["result"]["audio_read_attempts"],0);assert_eq!(result["result"]["whole_assets_current_verified"],false);}
            if action==4 {assert_eq!(result["result"]["error"],"configured_original_publication_policy_off");}
            println!("actual_configured_mapper={action}; args={args:?}; result={result}");
        }
    }
    #[test]
    fn missing_selection_does_not_default_to_whole_or_first_playlist() {
        let p = json!([{"id":"__whole_library__"},{"id":"p"}]);
        assert!(range(true, p.as_array().unwrap(), -1).is_err());
        assert_eq!(
            range(false, p.as_array().unwrap(), -1).unwrap(),
            Range::Selected
        );
        let v = view();
        assert!(
            execution_args(&v, &Range::Selected, &rows(&v).unwrap(), &[], false, true).is_err()
        );
    }
    #[test]
    fn committed_scope_and_request_must_agree() {
        let mut v = view();
        v["worklist_scope"]["playlist_id"] = json!("p");
        assert!(execution_args(
            &v,
            &Range::Playlist("other".into()),
            &rows(&v).unwrap(),
            &[0],
            false,
            true
        )
        .is_err());
        assert!(execution_args(&v, &Range::All, &rows(&v).unwrap(), &[0], false, false).is_err());
        assert_eq!(
            execution_args(
                &v,
                &Range::Playlist("p".into()),
                &rows(&v).unwrap(),
                &[0],
                false,
                false
            )
            .unwrap(),
            ["--playlist-id", "p", "--track-id", "1"]
        );
    }
    #[test]
    fn scope_change_keeps_view_and_explicit_execution_separate() {
        let v = view();
        let objects = rows(&v).unwrap();
        assert_eq!(scope_args(&Range::Selected), ["--scope", "all"]);
        assert!(execution_args(&v, &Range::Selected, &objects, &[], false, false).is_err());
        assert_eq!(
            execution_args(&v, &Range::All, &objects, &[], false, false).unwrap(),
            ["--scope", "all"]
        );
        assert!(execution_args(&v, &Range::All, &objects, &[], true, true).is_err());
        assert!(execution_args(&v, &Range::All, &objects, &[1], false, true).is_err());
        assert_eq!(
            execution_args(&v, &Range::All, &objects, &[0], false, true).unwrap(),
            ["--track-id", "1"]
        );
    }
    #[test]
    fn outside_scope_and_excluded_alias_never_map_to_execution() {
        let mut v = view();
        let mut objects = rows(&v).unwrap();
        objects[0]["uuid"] = json!("foreign");
        assert!(execution_args(&v, &Range::All, &objects, &[0], false, true).is_err());
        objects = rows(&v).unwrap();
        v["worklist_scope"]["holds"] =
            json!([{"object_ref":"a","reason":"excluded_identity_or_path_alias"}]);
        assert!(execution_args(&v, &Range::All, &objects, &[0], false, false).is_err());
    }
    #[test]
    fn progress_updates_measurement_without_overwriting_identity_or_manual_fields() {
        let mut objects = vec![
            json!({"path":"C:/one.wav","track_id":"1","uuid":"u","notes":"manual","protected":{"manual_rating":5}}),
        ];
        let before = objects[0].clone();
        merge_progress(
            &mut objects,
            &json!({"items":[{"path":"c:\\ONE.wav","state":"unsupported","source_authenticity":"unknown","quality_score":null}]}),
        );
        for k in ["path", "track_id", "uuid", "notes", "protected"] {
            assert_eq!(objects[0][k], before[k]);
        }
        assert_eq!(objects[0]["state"], "unsupported");
        assert_eq!(objects[0]["progress_verified"], false);
    }
    #[test]
    fn signed_cover_recovery_stays_in_old_root_quality_can_move() {
        let run = Path::new("C:/old/queue");
        assert_eq!(
            recovery_root(run, &json!({"kind":"cover_queue"}), Path::new("C:/new")).unwrap(),
            Path::new("C:/old")
        );
        assert_eq!(
            recovery_root(
                run,
                &json!({"schema":"mixtape.quality-session.v1"}),
                Path::new("C:/new")
            )
            .unwrap(),
            Path::new("C:/new")
        );
    }
    #[test]
    fn quality_rows_follow_saved_scope_without_losing_library_totals() {
        let v = json!({"objects":[{"object_ref":"a"},{"object_ref":"b"}],"worklist_scope":{"objects":[{"object_ref":"b"}]},"library_summary":{"records":2}});
        assert_eq!(rows(&v).unwrap(), vec![json!({"object_ref":"b"})]);
        assert_eq!(whole_count(&v), 2);
    }
}
