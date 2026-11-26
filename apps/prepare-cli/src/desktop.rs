//! Pure desktop routing/presentation. Hints never authorize execution; shared core verifies artifacts.
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
#[path="desktop_workflows.rs"]
pub mod workflows;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PRESETS: [(&str, &str); 13] = [
    ("Original", "Original 保留原编码"),
    ("Wav16", "Wav16 WAV 16-bit"),
    ("Wav24", "Wav24 WAV 24-bit"),
    ("Flac", "Flac FLAC"),
    ("Mp3", "Mp3 MP3 有损副本"),
    ("M4a", "M4a AAC/M4A 有损副本"),
    ("Aac", "Aac AAC 有损副本"),
    ("Aiff16", "Aiff16 AIFF 16-bit"),
    ("Ogg", "Ogg Vorbis 有损副本"),
    ("Opus", "Opus 有损副本"),
    ("Wma", "Wma WMA 有损副本"),
    ("Wavpack", "Wavpack WavPack"),
    ("Caf", "Caf CAF 24-bit"),
];
pub fn saved_preset_index(v: &Value) -> Option<usize> {
    PRESETS.iter().position(|(p,_)|v["requested_preset"]==*p)
}
pub fn playlist_label(v: &Value) -> String {
    let name=v["display_name"].as_str().or(v["name"].as_str()).unwrap_or("未命名歌单");
    if v["membership_state"]=="dynamic_members_not_evaluated" {format!("{name} · 智能歌单成员待解析")} else {format!("{name} · {} 首",v["entries"].as_u64().map(|n|n.to_string()).unwrap_or_else(||"未知".into()))}
}
#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    Native,
    Version,
    Configured,
    Contract,
    Help,
    Cli(Vec<String>),
    Reject,
}
pub fn mode(args: &[String]) -> Mode {
    if args.is_empty() || args == ["--gui"] {
        Mode::Native
    } else if args == ["--version", "--json"] {
        Mode::Version
    } else if args == ["--configured-library", "--json"] {
        Mode::Configured
    } else if args == ["--describe-ui", "--json"] {
        Mode::Contract
    } else if args == ["--help"] || args == ["-h"] {
        Mode::Help
    } else if args.first().map(String::as_str) == Some("--cli") && args.len() > 1 {
        Mode::Cli(args[1..].to_vec())
    } else {
        Mode::Reject
    }
}
pub fn caption() -> String {
    format!("坏DJ工具箱 {VERSION} — 音频准备 / 曲库整理 / 曲库体检")
}
pub fn contract() -> Value {
    let mut value = json!({"schema":"mixtape.desktop-contract.v1","version":VERSION,"caption":caption(),"modes":{"native":"no args or --gui only","headless":"--cli COMMAND; exact same Rust dispatch as backend","info":["--version --json","--configured-library --json","--describe-ui --json"],"unsupported":"exit2 JSON before window/config/workdir/media access"},"workflows":["准备音乐：原件只读，多格式/标签/封面新副本，转换后扫描/状态/SET","整理资料库：保留手工星级备注版本，迁移歌单/缺曲/重复顺序，历史缺图仅隔离库","音频健康：历史结果零重扫，明确选择后内容绑定核验；光谱线索与喜好/母带真实性分开"],"presets":PRESETS.iter().map(|(key,label)|json!({"key":key,"label":label})).collect::<Vec<_>>(),"quality":"Output container/bitdepth cannot restore information. Source ancestry and verified_identifier stay unknown without independent evidence.","source":"actual provider/cache origin, exact recording/release selection, correct/wrong/unknown/held; failed image acquisition keeps metadata and held art; no implicit retries","session_controls":"source status/resume; batch/queue new-directory recovery; single cover status/isolated restore/new preview","business_authority":"common shared Rust CAS/provenance/review/isolated writer; UI hints do not authorize","native_window_created":false,"native_render_interaction_uat":"NOT_RUN","production_accepted":false});
    value["library_organization"]=json!({"saved":"SHA-bound inventory, preferences, decisions and rederived plan","review":"explicit key/action/reason and session SHA; new immutable revision","preferences":"accept/reject/held; overlay only, protected unchanged","playlist":"select explicit candidate/map missing with reason/exclude/held; original ordinals and repeats kept","export":"full JSON/CSV and reference M3U including unresolved/excluded markers; no audio included","recovery":"status/cancel/new-workdir resume; no original-media opens","native_uat":"NOT_RUN"});
    value["automatic_rekordbox"]=json!({"entry":"guided rekordbox; native startup when a single valid configured database exists","configuration":"existing shared masterDbDirectory parser; no default-folder guessing","playlist":"active metadata and hierarchy; deleted positions filtered, order/repeats/missing references retained","smart_playlist":"stored positions only; unresolved dynamic members are held, never shown as confirmed empty","saved":"guided status verifies saved session/inventory/catalog; no current database refresh or audio opens","scope":"guided rekordbox-scope requires exact saved session SHA; immutable new session","automatic_scan":false,"original_library_write":false,"production_accepted":false});
    value["automatic_rekordbox"]["workflow_dependencies"]=json!({"entry":["quality-auto","history-auto"],"storage":"append-only owned per-database-SHA context, not a hardcoded author path","validation":"saved input/session hashes, exact ID/UUID/path/protected fields, same database snapshot; context changes rejected","native_internal_file_pickers":false,"first_library_without_saved_context":"metadata-only unmeasured quality and local-source-pending cover worklists; no audio opens","updated_database":"prior denied UUIDs and paths inherited from verified contexts for the same database path; invalid prior evidence held","cover_review":"saved decisions and attempts retained; no new approval or provider request","automatic_audio_scan":false});
    value["audio_quality"]=json!({"entry":"库内质量覆盖 / guided quality","selection":"exact trackID/UUID; exclusions follow path aliases","states":["current_verified","historical","unmeasured","unsupported","excluded"],"cache":"audio/tool/report/analysis/cache-version content bound; silence and short remain explicit","cache_only":"guided quality-scan --cache-only yes; native fresh unchecked uses same mode; no decoder fallback; missing/changed/incomplete cache stays unmeasured with reason","fresh":"explicit --fresh yes or native checked selected scope; cannot combine cache-only","recovery":"saved task status/cancel/resume uses new directory; cache-only keeps original evidence reference","precision":"same-file stored precision; lossy decoded float format is not original precision","authenticity":"unknown; spectral cutoff is a clue, never mastering proof","preference_fields":"unchanged per original identity"});
    value["history_cover"] = json!({"worklist":"all missing rows from bound prior index, no audio/network opens", "review":["correct","wrong","unknown","held"], "gap_basis":"prior probe no art and source index uncovered kept distinct", "excluded":"denied/unchecked; no candidate/media/source attempt", "selection":"explicit candidate ID, no default first", "batch":"existing signed isolated queue, 3 per checkpoint, new-directory resume and whole logical restore", "saved_tasks":"ledger/review/source-log status reopens in original owned root"});
    value["native_scope_routing"]=json!({"scope_change":"history-scope or quality-scope; immutable saved task, old preview invalidated","view":"rows derive from committed worklist_scope; cover missing and existing references displayed separately","execution":"same committed scope required; unchecked/no track selection or search-only rejected, no implicit whole library","saved_review":"kept across scopes; outside-scope correct does not enter preview","progress":"shared Rust metadata observer in background thread every 4 seconds; zero audio opens, zero report writes, verified=false; status verifies content","recovery":"signed cover queue keeps owned root with fresh task directory; quality can use new owned root","request_mapping_test":"opt-in native_workflow_cli test executes shared service without window creation","native_display_UAT":"NOT_RUN"});
    value["tag_repair"]=json!({"entry":"准备音乐：标签体检、逐曲保存、输出格式与所选曲目一起预览","fields":["title","artist","album","version","genre","comment"],"review":["repair","keep","hold"],"saved":"immutable audit, per-track decisions and bound preset/selection; current task head invalidates stale previews","audio":"Original default or explicit shared conversion preset; source format, converted-input edit PCM and actual finalscan are separate","presets":PRESETS.iter().map(|(p,_)|*p).collect::<Vec<_>>(),"source_to_output_pcm_equality_required":false,"can_restore_information":false,"identity":"unknown or explicit snapshot identity, never verified identifier","recovery":"cancel/status/new directory; same-preset and same-decision completed copies verified and retained; only unfinished selected items retried","native_uat":"NOT_RUN"});
    value["saved_playlist_preparation"]=json!({"entry":"saved organization/migration selection or explicit inventory playlist + exact selected IDs","position_binding":"original order, repeats, missing/ambiguous/excluded/held and protected trackID/UUID remain","set":"guided tag-set; exact verified output path+SHA; union current and retained batches; one file per exact prepared output","status":"audio subset and entire playlist are separate; unresolved positions keep partial/held","recovery":"preparation retains verified completed files; SET recreates a new copy directory","stale_preview":"current saved decision/preset head required before preparation and SET apply","native_uat":"NOT_RUN"});
    value["configured_cover_preparation"]=json!({"commands":["guided configured-cover-preview","guided configured-cover-dry-run","guided configured-cover-restore","guided configured-cover-status","guided configured-cover-publish","guided configured-cover-publish-restore","guided configured-publisher-status"],"native_entry":"整理资料库：配置库封面操作；saved preflight/operation reopen; separate configured task keeps cover/quality scope","configuration":"same Rust masterDbDirectory parser as current library entry","scope":"explicit 1-3 exact targets from signed saved correct scoped history preview","preflight":"current ID/UUID/old ImagePath/source image CAS; complete DB parent manifest including assets/auxiliary/empty directories; no audio reads","dry_run":"actual original layout copied to owned output; shared pilot/transaction/backup/restoration/PCM core","cancel":"between clone entries and before transaction; exit5 and preserved partial task; repeat pinned dry-run in a new directory","publisher_implemented":true,"original_write":"release policy off; no trusted granted target; JSON/CLI/env cannot grant authority","publisher_validation":"owned synthetic full staging/commit/PCM/restore path; not actual original/UI acceptance","status":"signed saved metadata and owned database SHA only; complete assets and original CAS not rechecked","native_window_created":false,"native_GUI_UAT":"NOT_RUN"});
    value["history_cover"]["public_source_batch"]=json!({"entry":"history-source-batch; saved range or selected IDs","limit":"25 default, 1–100 explicit","source_open":"history-source-open, exact ID/UUID, reviewed recording/release preserved","review_without_image":["wrong","unknown","held"],"failure":"signed URL holds; no same-request retry or route bypass","recovery":"immutable checkpoints, cancel/new task directory; unknown inflight request held","decisions":"no implicit recording/release/image/correct approval","native_uat":"NOT_RUN"});
    value
}
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SessionActions {
    pub status: bool,
    pub resume: bool,
    pub restore: bool,
}
pub fn session_actions(doc: &Value, executed: bool, restore_exists: bool) -> SessionActions {
    match doc["schema"].as_str() {
        Some("mixtape.rekordbox-auto-session.v1") => SessionActions {status:true,resume:false,restore:false},
        Some("mixtape.tag-session.v1") => SessionActions {status:true,resume:true,restore:false},
        Some("mixtape.organization-session.v1") => SessionActions {status:true,resume:true,restore:false},
        Some("mixtape.quality-session.v1" | "mixtape.selected-scan-session.v1") => SessionActions { status:true,resume:executed,restore:false },
        Some("mixtape.public-cover-receipt.v1") => SessionActions {
            status: true,
            resume: true,
            restore: false,
        },
        Some("mixtape.guided-preview.v1") => SessionActions {
            status: executed,
            resume: executed
                && matches!(
                    doc["kind"].as_str(),
                    Some("batch" | "organize" | "cover_queue" | "tag_playlist_set")
                ),
            restore: restore_exists
                && matches!(doc["kind"].as_str(), Some("cover" | "cover_queue")),
        },
        _ => SessionActions::default(),
    }
}
pub fn read_session_actions(dir: &Path) -> SessionActions {
    if dir.join("rekordbox-session.json").is_file() {return SessionActions {status:true,resume:false,restore:false};}
    if ["history-ledger.json","history-review.json","history-source-log.json"].iter().any(|n|dir.join(n).is_file()){
        let resume=(||{let p=huaidj_audio_prepare::ReadOnlyFile::open(&dir.join(if dir.join("history-review.json").is_file(){"history-review.json"}else{"history-source-log.json"}))?;let v=p.json()?;p.check()?;Ok::<_,String>(v["source_batch"].is_object())})().unwrap_or(false);
        return SessionActions {status:true,resume,restore:false};
    }
    if dir.join("source-review.json").is_file() && !dir.join("preview-receipt.json").exists(){return SessionActions {status:true,resume:false,restore:false};}
    if dir.join("tag-session.json").is_file() {return SessionActions {status:true,resume:true,restore:false};}
    if dir.join("organization-session.json").is_file() {return SessionActions {status:true,resume:true,restore:false};}
    let quality=dir.join("quality-session.json");let scan=dir.join("scan-receipt.json");
    if quality.is_file() || scan.is_file() { return SessionActions {status:true,resume:scan.is_file(),restore:false}; }
    let src = dir.join("source-receipt.json");
    let preview = dir.join("preview-receipt.json");
    if src.exists() && preview.exists() {
        return SessionActions::default();
    }
    let p = if src.exists() { src } else { preview };
    let read = (|| {
        let pin = huaidj_audio_prepare::ReadOnlyFile::open(&p)?;
        let doc = pin.json()?;
        pin.check()?;
        Ok::<_, String>(doc)
    })();
    read.map(|v| {
        session_actions(
            &v,
            dir.join("execution-receipt.json").is_file(),
            v["output"]
                .as_str()
                .is_some_and(|p| Path::new(p).join("restore-before.db").is_file()),
        )
    })
    .unwrap_or_default()
}
pub fn selected_session(result: &Value, previous: Option<&Path>) -> Option<PathBuf> {
    result["session_original"]
        .as_str()
        .or(result["quality_session"].as_str())
        .or(result["history_session"].as_str())
        .or(result["scan_session"].as_str())
        .or(result["review"]["source_session"].as_str())
        .or(result["session"].as_str())
        .map(PathBuf::from)
        .or_else(|| previous.map(Path::to_path_buf))
}
/// Display every original position, including rows without an audio observation.
pub fn playlist_rows(result:&Value)->Option<Vec<Value>>{
    result["playlist_positions"].as_array().map(|positions|positions.iter().map(|p|{
        let mut r=p.clone();for k in ["title","artist","path","track_id","uuid","protected"] {
            r[k]=p["binding"][k].as_str().map(|s|serde_json::json!(s)).unwrap_or_else(||if !p["binding"][k].is_null(){p["binding"][k].clone()}else if !p["source_row"][k].is_null(){p["source_row"][k].clone()}else{p["requested"][k].clone()});
        }r
    }).collect())
}
/// Presentation only. Missing saved choices are never replaced by a different candidate.
pub fn source_presentation(report: &Value) -> &Value {
    if report["public_source_view"]["schema"] == "mixtape.public-cover-saved-view.v1"
        && report["public_source_view"]["display_only"] == true
        && report["public_source_view"]["eligible"] == false
        && report["public_source_view"]["verified_identifier"] == false
    {
        &report["public_source_view"]
    } else {
        &report["public_source"]
    }
}
pub fn source_selection_indices(source: &Value) -> (isize, isize) {
    let records = source["recordings"].as_array();
    let recording = source["selected_recording_id"]
        .as_str()
        .or(source["recording"]["id"].as_str());
    let r = match recording {
        Some(id) => records
            .and_then(|v| v.iter().position(|r| r["recording_id"] == id))
            .map_or(-1, |n| n as isize),
        None => -1,
    };
    (r, release_selection_index(source, r))
}
pub fn history_candidate_index(row: &Value, saved: Option<&str>) -> isize {
    saved
        .and_then(|id| {
            row["history"]["candidates"]
                .as_array()?
                .iter()
                .position(|c| c["source_id"] == id)
        })
        .map_or(-1, |n| n as isize)
}
pub fn release_selection_index(source: &Value, recording: isize) -> isize {
    let release = source["selected_release_id"]
        .as_str()
        .or(source["release"]["id"].as_str());
    match release {
        Some(id) => usize::try_from(recording)
            .ok()
            .and_then(|n| {
                source["recordings"].as_array()?.get(n)?["releases"]
                    .as_array()?
                    .iter()
                    .position(|v| v["id"] == id)
            })
            .map_or(-1, |n| n as isize),
        None => -1,
    }
}
pub fn recovery(error: &str) -> Value {
    if error.contains("rekordbox_agent_running_original_write_requires_full_exit") {
        json!({"state":"rekordbox_agent_busy","reason":"写回曲库需要完全退出 rekordbox：后台服务 rekordboxAgent.exe 仍在运行。","next_action":"只读查看不受影响；要写回曲库时，请在任务管理器结束 rekordboxAgent.exe（或重启电脑）后重试。","commands":["guided status --run SAVED_SESSION"],"fresh_read":false,"saved_records_may_be_opened":true,"automatic_retry":false,"automatic_close":false,"source_write":false,"rb_write":false})
    } else if error.contains("rekordbox_named_process_running_current_state_unknown") {
        json!({"state":"rekordbox_unknown_writer","reason":"检测到名称含 rekordbox 的其他进程；无法确认它是否在写曲库。","next_action":"可继续只读查看已保存记录；要读取当前曲库请先结束该进程，或重启后再试。","commands":["guided status --run SAVED_SESSION"],"fresh_read":false,"saved_records_may_be_opened":true,"automatic_retry":false,"automatic_close":false,"source_write":false,"rb_write":false})
    } else if error.contains("rekordbox_running_current_state_unknown") {
        json!({"state":"rekordbox_busy","reason":"rekordbox 正在使用资料库，尚未读取当前库。","next_action":"可继续查看已保存的处理记录；需要更新当前曲库时，请先退出 rekordbox，再点击更新曲库。","commands":["guided status --run SAVED_SESSION"],"fresh_read":false,"saved_records_may_be_opened":true,"automatic_retry":false,"automatic_close":false,"source_write":false,"rb_write":false})
    } else if error == "single_cover_resume_requires_new_preview_or_restore" {
        json!({"reason":"单次封面任务不支持增量续跑；不会读取不存在的 SET 清单","next_action":"回读状态；需要回退时恢复隔离库；需要重做时从同一精确 ID 重新生成并复核预览","commands":["guided status --run SAVED_SESSION","guided restore --run SAVED_SESSION","guided cover --inventory INVENTORY --track-id EXACT_ID"],"automatic_retry":false})
    } else if error.contains("origin_")
        || error.contains("integrity")
        || error.contains("cacheTamper")
    {
        json!({"next_action":"保留旧任务，检查完整记录及原工作目录；不要重算哈希或删除证明。需要新来源时重新建立经核验的任务","automatic_retry":false})
    } else {
        json!({"next_action":"保留旧任务，核对路径、输入身份与保存结果；只在明确选择范围内重建预览","automatic_retry":false})
    }
}
pub fn source_summary(source: &Value) -> String {
    let state = source["status"].as_str().unwrap_or("unknown");
    let n = source["images"].as_array().map_or(0, Vec::len);
    let fault = &source["fault"];
    let action = match state {
        "refusal" => {
            "来源跳转/权限策略拒绝；保留 metadata，图片 held；停止本次请求，不改路由/放宽规则"
        }
        "providerBusy" => "提供方繁忙；保留失败，不重复同一请求",
        "cacheMiss" => "离线缓存不足；保存的录音/发行线索保留，图片 held",
        "stale" => "缓存已过期；保留记录，不自动重取",
        "noCandidate" => "当前公开源无候选；保留未知，不套用同名图片",
        _ => "录音/发行/图片仅为候选；用途复核不会验证本地录音或 front",
    };
    format!(
        "公共来源 {state} · 图片 {n}\r\n{action}\r\n保存录音：{}\r\n保存发行：{}\r\n阶段：{}；未解析ID保持held；verified_identifier=false",
        source["selected_recording_id"].as_str().unwrap_or("未选择"),
        source["selected_release_id"].as_str().unwrap_or("未选择"),
        fault["stage"].as_str().unwrap_or("已保存候选")
    )
}
#[cfg(test)]
mod tests {
    #[test] fn set_position_display_keeps_missing_and_exact_identity(){
        let v=serde_json::json!({"playlist_positions":[{"ordinal":0,"state":"available","binding":{"track_id":"ID-0","uuid":"UUID-0","protected":{"notes":"原备注"}},"requested":{"title":"原名"}},{"ordinal":1,"state":"missing","binding":null,"requested":{"title":"缺曲 Live"}}]});
        let rows=super::playlist_rows(&v).unwrap();assert_eq!(rows.len(),2);assert_eq!(rows[0]["track_id"],"ID-0");assert_eq!(rows[0]["protected"]["notes"],"原备注");assert_eq!(rows[1]["title"],"缺曲 Live");assert_eq!(rows[1]["state"],"missing");
        assert!(super::session_actions(&serde_json::json!({"schema":"mixtape.guided-preview.v1","kind":"tag_playlist_set"}),true,false).resume);
    }
    #[test]
    fn saved_preparation_preset_reopens_without_default_conversion() {
        assert_eq!(super::saved_preset_index(&serde_json::json!({"requested_preset":"Mp3"})),Some(4));
        assert_eq!(super::saved_preset_index(&serde_json::json!({"requested_preset":"Original"})),Some(0));
        assert_eq!(super::saved_preset_index(&serde_json::json!({"requested_preset":"unknown"})),None);
        let v=super::contract();assert_eq!(v["tag_repair"]["presets"].as_array().unwrap().len(),13);assert_eq!(v["tag_repair"]["can_restore_information"],false);
    }
    #[test]
    fn tag_tasks_keep_three_entrances_and_recovery_without_formal_write(){let v=super::contract();assert_eq!(v["workflows"].as_array().unwrap().len(),3);assert_eq!(v["tag_repair"]["fields"].as_array().unwrap().len(),6);let hints=super::session_actions(&serde_json::json!({"schema":"mixtape.tag-session.v1"}),true,false);assert!(hints.status && hints.resume && !hints.restore);assert_eq!(v["production_accepted"],false);}
    #[test]
    fn automatic_library_snapshot_reopens_without_writer_or_resume() {
        assert_eq!(super::session_actions(&serde_json::json!({"schema":"mixtape.rekordbox-auto-session.v1"}),false,true),super::SessionActions{status:true,resume:false,restore:false});
        let v=super::contract();assert_eq!(v["automatic_rekordbox"]["automatic_scan"],false);assert_eq!(v["automatic_rekordbox"]["original_library_write"],false);
        assert_eq!(super::selected_session(&serde_json::json!({"session_original":"C:/owned/library","session":"C:/owned/status"}),None),Some(std::path::PathBuf::from("C:/owned/library")));
    }
    #[test]
    fn smart_playlist_label_keeps_unresolved_members_distinct_from_empty() {
        let label=super::playlist_label(&serde_json::json!({"display_name":"演出 / 动态","entries":null,"membership_state":"dynamic_members_not_evaluated"}));assert!(label.contains("成员待解析"));assert!(!label.contains("0 首") && !label.contains("null"));
        assert_eq!(super::playlist_label(&serde_json::json!({"name":"空歌单","entries":0})),"空歌单 · 0 首");
    }
    use super::*;
    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn unsupported_args_never_select_native() {
        for a in [
            args(&["guided", "source-review"]),
            args(&["--version"]),
            args(&["--gui", "--workdir", "x"]),
            args(&["--cli"]),
        ] {
            assert_eq!(mode(&a), Mode::Reject)
        }
        assert_eq!(mode(&[]), Mode::Native);
        assert_eq!(
            mode(&args(&["--cli", "guided", "status"])),
            Mode::Cli(args(&["guided", "status"]))
        )
    }
    #[test]
    fn version_caption_contract_have_one_cargo_source() {
        assert!(caption().contains(VERSION));
        assert_eq!(contract()["version"], VERSION);
        assert_eq!(contract()["caption"], caption());
        assert!(!caption().contains("0.5.9"));
    }
    #[test]
    fn capabilities_keep_single_cover_resume_disabled_and_source_recoverable() {
        let src = json!({"schema":"mixtape.public-cover-receipt.v1"});
        assert_eq!(
            session_actions(&src, false, false),
            SessionActions {
                status: true,
                resume: true,
                restore: false
            }
        );
        let cover = json!({"schema":"mixtape.guided-preview.v1","kind":"cover"});
        assert_eq!(
            session_actions(&cover, true, true),
            SessionActions {
                status: true,
                resume: false,
                restore: true
            }
        );
        let queue = json!({"schema":"mixtape.guided-preview.v1","kind":"cover_queue"});
        assert!(session_actions(&queue, true, true).resume);
        assert!(!session_actions(&queue, false, false).resume);
    }
    #[test]
    fn held_review_and_reopened_status_stay_linked_to_original_job() {
        let p = Path::new("C:/owned/original source é 😀");
        assert_eq!(
            selected_session(
                &json!({"session":"C:/owned/review","review":{"source_session":p}}),
                None
            ),
            Some(p.into())
        );
        assert_eq!(
            selected_session(
                &json!({"session":"C:/owned/status","session_original":p}),
                None
            ),
            Some(p.into())
        );
        assert_eq!(
            selected_session(&json!({"status":"rejected"}), Some(p)),
            Some(p.into())
        );
    }
    #[test]
    fn recovery_and_source_summary_never_claim_identity_or_automatic_retry() {
        let busy = recovery("rekordbox_running_current_state_unknown");
        assert_eq!(busy["state"], "rekordbox_busy");
        for field in ["fresh_read", "automatic_retry", "automatic_close", "source_write", "rb_write"] {
            assert_eq!(busy[field], false);
        }
        assert_eq!(busy["saved_records_may_be_opened"], true);
        assert_eq!(
            recovery("single_cover_resume_requires_new_preview_or_restore")["automatic_retry"],
            false
        );
        let s = source_summary(
            &json!({"status":"refusal","images":[],"recording":{"id":"returned"},"fault":{"stage":"redirect_allowlist"}}),
        );
        assert!(
            s.contains("held")
                && s.contains("verified_identifier=false")
                && s.contains("redirect_allowlist")
        );
    }
    #[test]
    fn saved_nonfirst_recording_and_release_choices_are_restored() {
        let source = json!({"selected_recording_id":"r2","selected_release_id":"b","recordings":[{"recording_id":"r1","releases":[{"id":"wrong"}]},{"recording_id":"r2","releases":[{"id":"a"},{"id":"b"}]}]});
        assert_eq!(source_selection_indices(&source), (1, 1));
        assert_eq!(release_selection_index(&source, 0), -1);
        let mut absent = source;
        absent["selected_recording_id"] = json!("missing");
        assert_eq!(source_selection_indices(&absent), (-1, -1));
    }
    #[test]
    fn missing_saved_selection_never_defaults_to_first_candidate() {
        let value = json!({"recordings":[{"recording_id":"r1","releases":[{"id":"a"}]}]});
        assert_eq!(source_selection_indices(&value), (-1, -1));
        assert_eq!(release_selection_index(&value, 0), -1);
    }
    #[test]
    fn history_choice_requires_explicit_saved_id_and_never_defaults() {
        let row = json!({"history":{"candidates":[{"source_id":"a"},{"source_id":"b"}]}});
        assert_eq!(history_candidate_index(&row, None), -1);
        assert_eq!(history_candidate_index(&row, Some("missing")), -1);
        assert_eq!(history_candidate_index(&row, Some("b")), 1);
    }
    #[test]
    fn legacy_status_uses_display_only_view_and_preserves_original_result() {
        let raw = json!({"status":"refusal","images":[]});
        let view = json!({"schema":"mixtape.public-cover-saved-view.v1","display_only":true,"eligible":false,"verified_identifier":false,"status":"refusal","selected_recording_id":"saved-r","selected_release_id":"saved-release","recordings":[{"recording_id":"saved-r","releases":[{"id":"saved-release","metadata_state":"unresolved"}]}]});
        let report = json!({"public_source":raw,"public_source_view":view});
        assert_eq!(
            source_selection_indices(source_presentation(&report)),
            (0, 0)
        );
        assert_eq!(report["public_source"], raw);
        assert!(source_summary(source_presentation(&report)).contains("saved-release"));
    }
}
