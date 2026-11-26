//! User-facing orchestration. Business validation remains in shared Rust modules.
//! One command owns one subprocess/workdir. No GUI thread changes process cwd.
use huaidj_audio_prepare::ReadOnlyFile;
use huaidj_batch_workflow::{file_hash as sha, save};
use huaidj_library_inventory as inv;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, String>;
/// Shared read-only checkpoint observation for the native background worker.
pub fn quality_progress_metadata(dir:&Path)->Result<Value> {quality::progress_metadata(dir)}
#[path = "guided_history.rs"]
mod history;
#[path = "guided_public_source.rs"]
mod public_source;
#[path = "guided_online_cover.rs"]
mod online_cover;
#[path = "guided_online_cover_batch.rs"]
mod online_cover_batch;
#[path = "guided_cover_duration.rs"]
mod cover_duration;
/// Revalidate optional audio timeline evidence without reading files or tools.
pub fn cover_query_metadata(row:&Value, observation:&Value)->Result<Value> {cover_duration::query_metadata(row,observation)}
#[path = "guided_quality.rs"]
mod quality;
#[path = "guided_worklist.rs"]
mod worklist;
#[path = "guided_organization.rs"]
mod organization;
#[path = "guided_tags.rs"]
mod tags;
#[path = "guided_playlist.rs"]
mod playlist;
#[path = "guided_tag_set.rs"]
mod tag_set;
#[path = "guided_rekordbox.rs"]
mod rekordbox;
#[path = "guided_q30.rs"]
mod q30;
#[path = "guided_library_context.rs"]
mod library_context;
#[path = "guided_metadata.rs"]
mod metadata;
#[path = "guided_keys.rs"]
mod provided_keys;
#[path = "guided_file_cover.rs"]
mod file_cover;

#[derive(Default)]
struct Args(BTreeMap<String, Vec<String>>);
impl Args {
    fn parse(v: &[String]) -> Result<Self> {
        let mut a = Self::default();
        let mut at = 1;
        let repeat = ["--source", "--root", "--track-id", "--skip-track-id", "--playlist-id"];
        let allowed = [
            "--workdir",
            "--source",
            "--key-file",
            "--key-database",
            "--inspect-embedding",
            "--inspect-duration",
            "--root",
            "--input",
            "--inventory",
            "--preset",
            "--device",
            "--sample-rate",
            "--preview",
            "--preview-sha",
            "--track-id",
            "--playlist-id",
            "--scope",
            "--learn-stars",
            "--context",
            "--title",
            "--artist",
            "--album",
            "--genre",
            "--comment",
            "--version",
            "--artwork",
            "--review",
            "--role",
            "--run",
            "--cache",
            "--territory",
            "--format",
            "--coverage-audit",
            "--artwork-root",
            "--route",
            "--recording",
            "--release",
            "--release-list",
            "--candidate",
            "--decision",
            "--source-session",
            "--fresh",
            "--cache-only",
            "--profile",
            "--entry",
            "--session-sha",
            "--limit",
            "--cancel-marker",
            "--state-root",
            "--history-session",
            "--skip-track-id",
            "--skip-manifest",
            "--skip-sha",
            // Q30：入库核对 / 分类证据采集的只读参数。
            "--manifest-root",
            "--playlist",
            "--playlist-name",
            "--request",
            "--request-sha",
            "--online",
            "--probe",
            "--discogs-token-env",
        ];
        while at < v.len() {
            let k = &v[at];
            if k == "--json" {
                at += 1;
                continue;
            }
            if !allowed.contains(&k.as_str()) || at + 1 >= v.len() {
                return Err(format!("invalid_option:{k}"));
            }
            let e = a.0.entry(k.clone()).or_default();
            if !e.is_empty() && !repeat.contains(&k.as_str()) {
                return Err("duplicate_option".into());
            }
            e.push(v[at + 1].clone());
            at += 2;
        }
        if a.many("--playlist-id").len()>1 && !matches!(v.first().map(String::as_str),Some("rekordbox"|"rekordbox-scope"|"quality-auto"|"history-auto"|"quality"|"quality-scope"|"quality-scan"|"history"|"history-scope"|"history-source-batch")) {
            return Err("multiple_playlists_not_supported_for_this_operation".into());
        }
        Ok(a)
    }
    fn opt(&self, k: &str) -> Option<&str> {
        self.0.get(k).and_then(|v| v.first()).map(String::as_str)
    }
    fn get(&self, k: &str) -> Result<&str> {
        self.opt(k).ok_or_else(|| format!("missing:{k}"))
    }
    fn path(&self, k: &str) -> Result<PathBuf> {
        Ok(PathBuf::from(self.get(k)?))
    }
    fn many(&self, k: &str) -> Vec<String> {
        self.0.get(k).cloned().unwrap_or_default()
    }
}
fn require(b: bool, s: &str) -> Result<()> {
    if b {
        Ok(())
    } else {
        Err(s.into())
    }
}
fn read(p: &Path) -> Result<Value> {
    let pin = ReadOnlyFile::open(p)?;
    let v = serde_json::from_slice(&pin.raw_limit(32 * 1024 * 1024)?).map_err(|e| e.to_string())?;
    pin.check()?;
    Ok(v)
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(|| format!("missing:{k}"))
}
fn rows<'a>(v: &'a Value, k: &str) -> Result<&'a Vec<Value>> {
    v[k].as_array().ok_or_else(|| format!("missing_array:{k}"))
}
fn key(p: &str) -> String {
    p.replace('/', "\\").to_lowercase()
}
fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}
fn checked((c, v): (i32, Value)) -> Result<Value> {
    if c == 0 {
        Ok(v)
    } else {
        Err(format!("core_exit_{c}:{}", v["error"]))
    }
}
static UNIQUE_DIRECTORY_ID:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
fn unique_dir_at(root:&Path,prefix:&str,t:u128)->Result<PathBuf> {
    for _ in 0..32 {
        let serial=UNIQUE_DIRECTORY_ID.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
        let p=root.join(format!("{prefix}-{t}-{}-{serial}",std::process::id()));
        match fs::create_dir(&p) {
            Ok(())=>return Ok(p),
            Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>continue,
            Err(e)=>return Err(e.to_string()),
        }
    }
    Err("unique_directory_collision_limit".into())
}
fn unique_dir(root: &Path, prefix: &str) -> Result<PathBuf> {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    unique_dir_at(root,prefix,t)
}
fn workspace(a: &Args) -> Result<PathBuf> {
    let p = a.path("--workdir")?;
    huaidj_conversion_outcome::validate_local_path(&p)?;
    huaidj_identity_cover::source_index::no_links(&p)?;
    fs::create_dir_all(&p).map_err(|e| e.to_string())?;
    std::env::set_current_dir(&p).map_err(|e| e.to_string())?;
    let _d = huaidj_audio_prepare::own_dirs(&p)?;
    Ok(p)
}
fn tools(root: &Path, dir: &Path) -> Result<PathBuf> {
    let p = dir.join("tools.json");
    huaidj_batch_workflow::tools_init(root, &p)?;
    Ok(p)
}
fn finish(dir: &Path, mut v: Value) -> Result<Value> {
    v["schema"] = json!("mixtape.guided-user-report.v1");
    v["session"] = json!(dir);
    v["source_write"] = json!(false);
    v["rb_write"] = json!(v["original_library_write"].as_bool().unwrap_or(false));
    save(&dir.join("user-report.json"), &v)?;
    Ok(v)
}
fn note(dir: &Path, s: &str) -> Result<()> {
    eprintln!("@session|{}|{}", dir.display(), s);
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("progress.txt"))
        .map_err(|e| e.to_string())?;
    writeln!(f, "{s}").map_err(|e| e.to_string())?;
    Ok(())
}
fn row(o: &inv::Object) -> Value {
    let i = &o.input;
    let p = &i.library_protected;
    json!({"object_ref":i.object_ref,"track_id":i.historical_track_id,"uuid":i.historical_uuid,"path":i.canonical_file_path,
    "title":p.title.value,"artist":p.artist.value,"album":p.album.value,"genre":p.genre.value,"manual_rating":p.manual_rating.value,"notes":p.notes.value,
    "version":p.version,"protected":p,"expected_before":i.expected_before,"cover_path":i.source_assertions["original_row"]["ImagePath"],"identity_state":o.identity_state})
}
fn inventory(p: &Path) -> Result<inv::Inventory> {
    let pin = ReadOnlyFile::open(p)?;
    let i = inv::read_inventory(&pin.raw_limit(32 * 1024 * 1024)?)?;
    pin.check()?;
    Ok(i)
}
fn selected<'a>(i: &'a inv::Inventory, a: &Args) -> Result<Vec<&'a inv::Object>> {
    let ids = a.many("--track-id");
    let mut objects = vec![];
    for id in &ids {
        let found: Vec<_> = i
            .objects
            .iter()
            .filter(|o| {
                o.input.historical_track_id.as_deref() == Some(id.as_str())
                    || o.input.object_ref == *id
            })
            .collect();
        require(found.len() == 1, "track_id_not_unique_in_this_snapshot")?;
        objects.push(found[0]);
    }
    if let Some(pl) = a.opt("--playlist-id") {
        require(ids.is_empty(), "choose_tracks_or_playlist")?;
        let mut placements: Vec<_> = i
            .placements
            .iter()
            .filter(|p| p.playlist_ref == pl)
            .collect();
        placements.sort_by_key(|p| p.ordinal);
        require(!placements.is_empty(), "playlist_id_missing_or_empty")?;
        for p in placements {
            require(
                matches!(p.state, inv::PlacementState::Present) && p.object_refs.len() == 1,
                "playlist_placement_ambiguous",
            )?;
            objects.push(
                i.objects
                    .iter()
                    .find(|o| o.input.object_ref == p.object_refs[0])
                    .ok_or("playlist_object_missing")?,
            );
        }
    }
    require(!objects.is_empty(), "select_exact_tracks_or_playlist")?;
    Ok(objects)
}
fn load_library(a: &Args, root: &Path, dir: &Path) -> Result<(PathBuf, inv::Inventory)> {
    let p = a.path("--input")?;
    if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("db")) {
        let q = json!({"schema":"mixtape.database-export-request.v1","database":p,"database_sha256":sha(&p)?,"owned_workdir":root,"output":dir.join("library"),"pin_media":false});
        let qp = dir.join("export-request.json");
        save(&qp, &q)?;
        checked(huaidj_rekordbox_scope::cli(&strings(&[
            "library",
            "database",
            "export",
            &qp.to_string_lossy(),
            &sha(&qp)?,
            "--json",
        ])))?;
        let out = dir.join("library/inventory.json");
        let i = inventory(&out)?;
        Ok((out, i))
    } else {
        let i = inventory(&p)?;
        Ok((p, i))
    }
}
fn library(a: &Args, root: &Path) -> Result<Value> {
    let dir = unique_dir(root, "library")?;
    note(&dir, "只读观察资料库；正式写入权限为 false")?;
    let (p, i) = load_library(a, root, &dir)?;
    let mut duplicates = BTreeMap::<String, Vec<String>>::new();
    for o in &i.objects {
        duplicates
            .entry(key(&o.input.canonical_file_path))
            .or_default()
            .push(o.input.object_ref.clone());
    }
    let mut playlists = BTreeMap::<String, usize>::new();
    for p in &i.placements {
        *playlists.entry(p.playlist_ref.clone()).or_default() += 1;
    }
    let catalog = p.parent().unwrap().join("catalog.json");
    let names = if catalog.exists() {
        read(&catalog)
            .ok()
            .map(|c| c["tables"]["djmdPlaylist"].clone())
            .unwrap_or(json!([]))
    } else {
        json!([])
    };
    finish(
        &dir,
        json!({"status":"observed_readonly","inventory":p,"inventory_sha256":sha(&p)?,"objects":i.objects.iter().map(row).collect::<Vec<_>>(),"placements":i.placements,
      "playlists":playlists.iter().map(|(id,n)|json!({"id":id,"entries":n,"name":names.as_array().and_then(|v|v.iter().find(|r|r["ID"].as_str()==Some(id))).map(|r|r["Name"].clone())})).collect::<Vec<_>>(),
      "duplicates":duplicates.values().filter(|v|v.len()>1).collect::<Vec<_>>(),"summary_text":format!("只读观察 {} 个对象；{} 组重复路径。星级、备注、版本、cue/grid 与顺序已保留。",i.objects.len(),duplicates.values().filter(|v|v.len()>1).count())}),
    )
}
fn prepare(a: &Args, root: &Path) -> Result<Value> {
    let sample_rate = a.opt("--sample-rate").map(|v|v.parse::<u32>().map_err(|_|"invalid_sample_rate".to_owned())).transpose()?;
    let conversion_options:huaidj_conversion_core::native::Options=serde_json::from_value(json!({"backend":"native_shared","preset":a.opt("--preset").unwrap_or("Original"),"sample_rate":sample_rate,"device":a.opt("--device"),"cover_policy":"preserve","analyze_quality":false})).map_err(|_|"invalid_conversion_options".to_owned())?;
    conversion_options.validate().map_err(|e|e.to_string())?;
    let keys=provided_keys::Keys::open(a)?;
    let dir = unique_dir(root, "prepare")?;
    note(&dir, "检查输入和工具，生成预览；尚未转换")?;
    let tp = tools(root, &dir)?;
    let mut sources = a.many("--source");
    let roots = a.many("--root");
    let mut playlists = vec![];
    let mut library_input = None;
    if a.opt("--inventory").is_some() {
        let ip = a.path("--inventory")?;
        let i = inventory(&ip)?;
        let objects = selected(&i, a)?;
        require(
            sources.is_empty() && roots.is_empty(),
            "library_and_file_scope_conflict",
        )?;
        sources = objects
            .iter()
            .map(|o| o.input.canonical_file_path.clone())
            .collect();
        let pq = json!({"schema":"mixtape.playlist-migration-request.v1","playlist":a.opt("--playlist-id").unwrap_or("工作台选择"),"entries":objects.iter().map(|o|json!({"path":o.input.canonical_file_path,"title":null,"artist":null,"version":null,"track_id":o.input.historical_track_id,"source_namespace":o.input.source_namespace,"database_uuid":o.input.historical_uuid})).collect::<Vec<_>>()});
        let pp = dir.join("playlist-request.json");
        save(&pp, &pq)?;
        let local = dir.join("ordered-paths.json");
        save(
            &local,
            &json!({"schema":"mixtape.playlist-migration-request.v1","playlist":a.opt("--playlist-id").unwrap_or("工作台选择"),"entries":objects.iter().map(|o|json!({"path":o.input.canonical_file_path,"title":null,"artist":null,"version":null,"track_id":null,"source_namespace":null,"database_uuid":null})).collect::<Vec<_>>()}),
        )?;
        playlists.push(json!({"path":local,"sha256":sha(&local)?,"format":"json","name":a.opt("--playlist-id").unwrap_or("工作台选择")}));
        save(
            &dir.join("protected-library-selection.json"),
            &json!({"inventory_sha256":sha(&ip)?,"objects":objects.iter().enumerate().map(|(n,o)|{let mut r=row(o);r["ordinal"]=json!(n);r}).collect::<Vec<_>>()}),
        )?;
        library_input = Some(json!({"path":ip,"sha256":sha(&ip)?}));
    }
    require(
        !sources.is_empty() || !roots.is_empty(),
        "select_files_or_folders",
    )?;
    let mut tags = serde_json::Map::new();
    for k in ["title", "artist", "album", "version", "genre", "comment"] {
        if let Some(s) = a.opt(&format!("--{k}")) {
            if !s.is_empty() {
                tags.insert(k.into(), json!(s));
            }
        }
    }
    let art = if let Some(p) = a.opt("--artwork") {
        let p = PathBuf::from(p);
        let review = huaidj_identity_cover::review::normalize_statement(a.get("--review")?)?;
        Some(json!({"path":p,"sha256":sha(&p)?,"reviewed_identity":review}))
    } else {
        None
    };
    require(
        (tags.is_empty() && art.is_none()) || (sources.len() == 1 && roots.is_empty()),
        "edits_require_one_exact_file",
    )?;
    let edits = if tags.is_empty() && art.is_none() {
        vec![]
    } else {
        vec![
            json!({"source":sources[0],"source_sha256":sha(Path::new(&sources[0]))?,"tags":tags,"artwork":art}),
        ]
    };
    let mut q = json!({"schema":"mixtape.batch-request.v1","sources":sources,"roots":roots,"max_files":10000,"owned_workdir":root,"output":dir.join("prepared"),"tools":{"path":tp,"sha256":sha(&tp)?},"preset":a.opt("--preset").unwrap_or("Original"),"playlists":playlists,"edits":edits,"health":true,"cancel_marker":dir.join("cancel.json"),"write_new_owned_outputs":true,"rb_write":false,"library_write":false});
    keys.bind_documents(&mut q);
    if let Some(rate)=sample_rate {q["sample_rate"]=json!(rate);}
    if let Some(device)=conversion_options.device {q["device"]=json!(device);}
    // Library migrations use the protected original inventory, then map exact ordinals to new outputs.
    let qp = dir.join("batch-request.json");
    save(&qp, &q)?;
    let preview = huaidj_batch_workflow::preview(&qp, &sha(&qp)?, &dir.join("preview"))?;
    keys.check()?;
    if let Some(ref ip) = library_input {
        let pp = dir.join("playlist-request.json");
        let i = inventory(Path::new(text(&ip, "path")?))?;
        let mig = inv::workflow::playlist(&i, &read(&pp)?)?;
        require(
            rows(&mig, "missing")?.is_empty() && rows(&mig, "ambiguous")?.is_empty(),
            "exact_library_placement_not_resolved",
        )?;
        save(&dir.join("library-migration.json"), &mig)?;
    }
    let plan = dir.join("preview/batch-plan.json");
    let receipt = json!({"schema":"mixtape.guided-preview.v1","kind":"batch","owned_workdir":root,"session":dir,"plan":plan,"plan_sha256":sha(&plan)?,"output":dir.join("prepared"),"cancel_marker":dir.join("cancel.json"),"library_input":library_input,"migration":if dir.join("library-migration.json").exists(){Some(json!({"path":dir.join("library-migration.json"),"sha256":sha(&dir.join("library-migration.json"))?}))}else{None}});
    save(&dir.join("preview-receipt.json"), &receipt)?;
    let plan_doc = read(&plan)?;
    let queue = if dir.join("protected-library-selection.json").exists() {
        read(&dir.join("protected-library-selection.json"))?["objects"].clone()
    } else {
        json!(rows(&plan_doc,"files")?.iter().map(|f|json!({"path":f["path"],"title":f["path"].as_str().and_then(|s|Path::new(s).file_name()).map(|s|s.to_string_lossy().into_owned()),"state":"preview_pinned_source","fact":f})).collect::<Vec<_>>())
    };
    finish(
        &dir,
        json!({"status":"preview","preview":dir,"preview_sha256":sha(&dir.join("preview-receipt.json"))?,"core_preview":preview,"objects":queue,"conversion_preset":q["preset"],"conversion_options":{"preset":q["preset"],"device":q["device"],"sample_rate":q["sample_rate"]},"summary_text":format!("预览 {} 个独立文件（文件夹已递归展开）；播放列表按保存顺序保留重复。执行会创建新的转换/编辑副本并扫描；原文件及正式资料库不写入。",preview["item_count"])}),
    )
}
fn bound_preview(a: &Args, root: &Path) -> Result<(PathBuf, Value, ReadOnlyFile)> {
    let dir = a.path("--preview")?;
    huaidj_audio_prepare::validate_owned_output(root, &dir)?;
    let p = dir.join("preview-receipt.json");
    let pin = ReadOnlyFile::open(&p)?;
    if let Some(expected) = a.opt("--preview-sha") {
        require(pin.fact()["sha256"] == expected, "preview_receipt_changed")?;
    }
    let v = pin.json()?;
    require(
        v["schema"] == "mixtape.guided-preview.v1"
            && v["owned_workdir"] == json!(root)
            && v["session"] == json!(&dir),
        "preview_scope_changed",
    )?;
    let plan = PathBuf::from(text(&v, "plan")?);
    huaidj_audio_prepare::validate_owned_output(root, &plan)?;
    require(sha(&plan)? == v["plan_sha256"], "preview_plan_changed")?;
    if huaidj_identity_cover::public_source::origin::requires_cover_envelope(&v, &read(&plan)?) {
        huaidj_identity_cover::public_source::origin::verify_cover_preview(root, &dir, &v, true)
            .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    }
    pin.check()?;
    Ok((dir, v, pin))
}
fn save_cover_preview(dir: &Path, root: &Path, mut receipt: Value) -> Result<()> {
    huaidj_identity_cover::public_source::origin::seal_cover_preview(root, dir, &mut receipt)
        .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    save(&dir.join("preview-receipt.json"), &receipt)
}
fn apply(a: &Args, root: &Path) -> Result<Value> {
    let (dir, r, preview_pin) = bound_preview(a, root)?;
    note(&dir, "执行已复核预览；开始处理新副本")?;
    if let Some(p) = r["library_input"]["path"].as_str() {
        require(
            sha(Path::new(p))? == r["library_input"]["sha256"],
            "library_observation_changed",
        )?;
    }
    let plan = text(&r, "plan")?;
    let ps = text(&r, "plan_sha256")?;
    let (c, v) = match text(&r, "kind")? {
        "tag_batch" => tags::apply(&dir, &r)?,
        "tag_playlist_set" => tag_set::apply(&dir,&r)?,
        "batch" => {
            huaidj_batch_workflow::cli(&strings(&["audio", "batch", "apply", plan, ps, "--json"]))
        }
        "organize" => huaidj_library_organize::owned_outputs::cli(&strings(&[
            "library", "owned", "apply", plan, ps, "--json",
        ])),
        "cover" => {
            let review = cover_review(a)?;
            if let Some(public_review) = r.get("public_source_review") {
                let rp = Path::new(text(public_review, "path")?);
                huaidj_audio_prepare::validate_owned_output(root, rp)?;
                require(sha(rp)? == public_review["sha256"], "source_review_changed")?;
                let saved = read(rp)?;
                require(
                    saved["schema"] == "mixtape.public-cover-review.v1"
                        && saved["decision"] == "correct"
                        && saved["identity_verification"] == "manual_review_only"
                        && saved["verified_identifier"] == false,
                    "source_review_not_correct",
                )?;
                let typed =
                    huaidj_identity_cover::review::ArtworkReview::from_saved(&saved["value"])?;
                require(
                    typed.identity() == review.identity(),
                    "source_review_statement_or_role_changed",
                )?;
            }
            let mut q = read(Path::new(plan))?;
            for t in q["tracks"].as_array_mut().ok_or("tracks")? {
                t["reviewed_identity"] = json!(review.identity());
            }
            if r.get("public_source_review").is_some() {
                huaidj_identity_cover::public_source::origin::seal_public_pilot(root, &mut q)
                    .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
            }
            let actual = dir.join("reviewed-pilot-request.json");
            save(&actual, &q)?;
            huaidj_rekordbox_scope::cli(&strings(&[
                "library",
                "database",
                "cover-pilot",
                &actual.to_string_lossy(),
                &sha(&actual)?,
                "--json",
            ]))
        }
        "cover_queue" => apply_cover_queue(&dir, &r, a, root)?,
        _ => return Err("unknown_preview_kind".into()),
    };
    let ep = dir.join("execution.json");
    preview_pin.check()?;
    save(&ep, &v)?;
    let rp = dir.join("execution-receipt.json");
    let mut execution_receipt = json!({"kind":r["kind"],"result":ep,"result_sha256":sha(&ep)?,"output":r["output"],"exit_code":c,"preview_sha256":preview_pin.fact()["sha256"]});
    if matches!(r["kind"].as_str(), Some("cover" | "cover_queue")) {
        huaidj_identity_cover::public_source::origin::seal_cover_execution(
            root,
            &dir,
            &mut execution_receipt,
        )
        .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    }
    save(&rp, &execution_receipt)?;
    if r["kind"]=="tag_batch" {
        let mut args=Args::default();args.0.insert("--run".into(),vec![dir.to_string_lossy().into_owned()]);
        let mut result=tags::control(&args,root,"status")?;result["status"]=if result["playlist_status"].is_null(){result["selected_status"].clone()}else{result["playlist_status"].clone()};result["exit_code"]=if result["playlist_exit_code"].is_null(){result["selected_exit_code"].clone()}else{result["playlist_exit_code"].clone()};return Ok(result);
    }
    if r["kind"]=="tag_playlist_set"{let mut args=Args::default();args.0.insert("--run".into(),vec![dir.to_string_lossy().into_owned()]);let mut v=tag_set::control(&args,root,"status")?;v["status"]=v["playlist_status"].clone();v["exit_code"]=v["playlist_exit_code"].clone();return Ok(v);}
    note(
        &dir,
        &format!("后台已结束：exit {c}；失败或取消可保留此目录恢复"),
    )?;
    Ok(
        json!({"status":v["status"],"exit_code":c,"session":dir,"run":r["output"],"result":v,"summary_text":format!("任务结束 exit {c}。可回读状态；失败不自动视为成功。原文件及正式库保持只读。"),"source_write":false,"rb_write":false}),
    )
}
fn migrate(a: &Args, root: &Path) -> Result<Value> {
    let ip = a.path("--inventory")?;
    let inventory_pin = ReadOnlyFile::open(&ip)?;
    let _i = inventory(&ip)?;
    let input = a.path("--input")?;
    let input_pin = ReadOnlyFile::open(&input)?;
    let inventory_sha = text(&inventory_pin.fact(), "sha256")?.to_owned();
    let input_sha = text(&input_pin.fact(), "sha256")?.to_owned();
    let kind = match input
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("m3u" | "m3u8") => "m3u",
        Some("csv") => "csv",
        Some("xml") => "xml",
        Some("json") => "playlist",
        _ => return Err("select_M3U_CSV_XML_or_playlist_JSON".into()),
    };
    let mut result = checked(inv::workflow::cli(&strings(&[
        "library",
        kind,
        &ip.to_string_lossy(),
        &inventory_sha,
        &input.to_string_lossy(),
        &input_sha,
        "--json",
    ])))?;
    result["source_input"]=json!({"raw_text":String::from_utf8(input_pin.raw_limit(8*1024*1024)?).map_err(|e|e.to_string())?,"fact":input_pin.fact(),"kind":kind});
    inventory_pin.check()?;
    input_pin.check()?;
    organization::create(root,&ip,"playlist",&result,json!({"input":input_pin.fact(),"kind":kind,"inventory_sha256":inventory_sha,"input_sha256":input_sha}))
}
fn suggestions(a: &Args, root: &Path) -> Result<Value> {
    organization::preferences(a,root)
}

fn purchase(a: &Args, root: &Path) -> Result<Value> {
    let dir = unique_dir(root, "purchase-review")?;
    let p = a.path("--inventory")?;
    let i = inventory(&p)?;
    let selected = selected(&i, a)?;
    let refs: BTreeSet<_> = selected
        .iter()
        .map(|o| o.input.object_ref.as_str())
        .collect();
    let offers = inv::workflow::offers(
        &i,
        &json!({"schema":"mixtape.purchase-discovery-request.v1","territory":a.opt("--territory").unwrap_or("CN"),"target_format":a.opt("--format").unwrap_or("FLAC"),"budget":null}),
    )?;
    let objects = rows(&offers, "objects")?
        .iter()
        .filter(|o| o["object_ref"].as_str().is_some_and(|r| refs.contains(r)))
        .map(|v| {
            let o = i
                .objects
                .iter()
                .find(|o| o.input.object_ref == v["object_ref"])
                .unwrap();
            let mut r = row(o);
            r["state"] = json!("exact_recording_and_final_price_held");
            r["purchase"] = v.clone();
            r
        })
        .collect::<Vec<_>>();
    finish(
        &dir,
        json!({"status":"review","objects":objects,"complete_total_cny_cents":null,"tax":null,"fx":null,"verified_identifier":null,"unknown_price_is_zero":false,"payment":false,"download":false,"summary_text":"这些链接仅供检索。需确认同一发行/录音版本、格式、地区、价格时效、税费和汇率后才能给出完整预算；未知价格保持空值，不按零元计算。"}),
    )
}
fn organize(a: &Args, root: &Path) -> Result<Value> {
    let dir = unique_dir(root, "set")?;
    let batch = a.path("--run")?;
    let q = json!({"schema":"mixtape.owned-output-organize-request.v1","batch_run":batch,"batch_result_sha256":sha(&batch.join("batch-result.json"))?,"output":dir.join("SET"),"folder_mode":"flat","cancel_marker":dir.join("cancel.json")});
    let qp = dir.join("organize-request.json");
    save(&qp, &q)?;
    let v = checked(huaidj_library_organize::owned_outputs::cli(&strings(&[
        "library",
        "owned",
        "plan",
        &qp.to_string_lossy(),
        &sha(&qp)?,
        &dir.join("preview").to_string_lossy(),
        "--json",
    ])))?;
    let pp = dir.join("preview/organize-plan.json");
    save(
        &dir.join("preview-receipt.json"),
        &json!({"schema":"mixtape.guided-preview.v1","kind":"organize","owned_workdir":root,"session":dir,"plan":pp,"plan_sha256":sha(&pp)?,"output":dir.join("SET"),"cancel_marker":dir.join("cancel.json")}),
    )?;
    finish(
        &dir,
        json!({"status":"preview","preview":dir,"preview_sha256":sha(&dir.join("preview-receipt.json"))?,"core_preview":v,"summary_text":"SET 复制预览已生成；只复制已回读的派生音频。选择执行后生成相对路径播放列表。"}),
    )
}

pub fn classify(scan: &Value) -> (&'static str, &'static str) {
    let detail = scan["error"]["detail"].as_str().unwrap_or("");
    if scan["status"] == "success" {
        return ("passed", "本次扫描通过；母带真实性与听感仍未知");
    }
    if scan["status"] == "encrypted_unavailable" {
        return ("unmeasured","加密音频尚未解码，未完成检测；查看具体原因，保留原件");
    }
    if detail.contains("full decode failed") {
        (
            "decoder_error",
            "解码器报错：核对完整解码日志并试听，保留原件",
        )
    } else if detail.contains("MP3 audit") {
        (
            "mp3_structure_review",
            "MP3 帧边界待核查：可能可解码，不能据此笼统判定损坏",
        )
    } else if detail.contains("RIFF chunk") {
        (
            "riff_structure_review",
            "WAV RIFF 长度边界待核查：与解码结果分开，禁止原件修复",
        )
    } else if detail.contains("probe rejected") {
        ("probe_error", "探测失败：实际音频事实未知")
    } else if detail.contains("unsupported AAC") {
        (
            "unsupported_format",
            "扫描器不支持此 AAC 形态，未证明文件损坏",
        )
    } else {
        ("unknown", "信息不足；保留原始错误并按选中范围检查")
    }
}
fn health_review(a: &Args, root: &Path) -> Result<Value> {
    let dir = unique_dir(root, "health-review")?;
    let p = a.path("--input")?;
    let pin = ReadOnlyFile::open(&p)?;
    let v: Value =
        serde_json::from_slice(&pin.raw_limit(32 * 1024 * 1024)?).map_err(|e| e.to_string())?;
    require(
        v["schema"] == "mixtape.health-scan-result.v1",
        "select_existing_health_result",
    )?;
    let mut counts = BTreeMap::<String, usize>::new();
    let mut seen = BTreeSet::new();
    let mut objects = vec![];
    for x in rows(&v, "items")? {
        let path = text(&x["fact"], "path")?;
        require(seen.insert(key(path)), "duplicate_health_path")?;
        let (state, action) = classify(&x["scan"]);
        *counts.entry(state.into()).or_default() += 1;
        objects.push(json!({"path":path,"title":Path::new(path).file_name().map(|s|s.to_string_lossy().into_owned()),"state":state,"action":action,"fact":x["fact"],"scan":x["scan"],"spectrum":x["spectrum"],"quality":huaidj_audio_prepare::quality::explain(&x["scan"],&x["spectrum"],&Value::Null),"source_authenticity":"unknown","current_file_cas":"not_run_historical_result","taste_rating":null}));
    }
    pin.check()?;
    finish(
        &dir,
        json!({"status":"historical_review","input":p,"input_sha256":sha(&p)?,"counts":counts,"objects":objects,"fresh_scanner_batches":0,"summary_text":format!("历史结果 {} 个独立路径：通过 {}；解码报错 {}；MP3 结构待核查 {}；RIFF 待核查 {}。未重新扫描；文件当前是否变化尚未检查。价格、版本与母带真实性保持未知。",seen.len(),counts.get("passed").unwrap_or(&0),counts.get("decoder_error").unwrap_or(&0),counts.get("mp3_structure_review").unwrap_or(&0),counts.get("riff_structure_review").unwrap_or(&0))}),
    )
}
fn scan(a: &Args, root: &Path) -> Result<Value> {
    let dir = unique_dir(root, "scan")?;
    let report=scan_into(a, root, &dir)?;
    let mut report=report;report["scan_session"]=json!(&dir);
    finish(&dir,report)
}
fn initial_unmeasured_cache(v:&Value)->bool {
    v["schema"]=="mixtape.health-scan-result.v1" && v["status"]=="not_started" && v["initial_metadata_only"]==true
        && v["items"].as_array().is_some_and(Vec::is_empty) && v["audio_read_attempts"]==0 && v["fresh_scanner_batches"]==0 && v["tools_sha256"].is_null()
}
fn scan_into(a: &Args, root: &Path, dir: &Path) -> Result<Value> {
    require(a.opt("--cache-only").map_or(true,|v|matches!(v,"yes"|"no")),"cache_only_yes_or_no")?;
    let mut tp = tools(root, &dir)?;
    let sources = a.many("--source");
    let roots = a.many("--root");
    require(
        !sources.is_empty() || !roots.is_empty(),
        "select_scan_scope",
    )?;
    let mut cache_provenance = "current_tool_document";
    let cache = if let Some(p) = a.opt("--cache") {
        let path = Path::new(p);
        let c = read(path)?;
        if initial_unmeasured_cache(&c) {
            require(a.opt("--cache-only")!=Some("yes"),"initial_unmeasured_cache_has_no_measurements")?;
            cache_provenance="initial_unmeasured_metadata_no_cache_reused";
            None
        } else {
        if c["tools_sha256"] != json!(sha(&tp)?) {
            // Preserve the original binding; never relabel an old cache with a new tools hash.
            // Only declared neighboring tool documents are considered, no broad search.
            let parent = path.parent().ok_or("cache_parent")?;
            let candidates = [
                parent.join("tools.json"),
                parent.parent().ok_or("cache_parent")?.join("tools.json"),
                parent
                    .parent()
                    .ok_or("cache_parent")?
                    .join("cache-bound-tools.json"),
            ];
            let mut found = None;
            let current = read(&tp)?;
            for candidate in candidates {
                if candidate.is_file() && sha(&candidate)? == c["tools_sha256"] {
                    let old_pin = ReadOnlyFile::open(&candidate)?;
                    let old = old_pin.json()?;
                    require(
                        old["schema"] == current["schema"],
                        "cache_tool_schema_changed",
                    )?;
                    for name in [
                        "conversion_ffmpeg",
                        "scanner",
                        "scanner_manifest",
                        "scan_ffmpeg",
                        "scan_ffprobe",
                    ] {
                        require(
                            old[name]["sha256"] == current[name]["sha256"],
                            "cache_tool_binary_identity_changed",
                        )?;
                        require(
                            sha(Path::new(text(&old[name], "path")?))? == old[name]["sha256"],
                            "cache_original_tools_unavailable_or_changed",
                        )?;
                    }
                    let copy = dir.join("cache-bound-tools.json");
                    old_pin.intake_copy(&copy)?;
                    old_pin.check()?;
                    found = Some(copy);
                    break;
                }
            }
            tp=found.ok_or("cache_tool_binding_unavailable_keep_historical_review_or_choose_fresh_selected_scan")?;
            cache_provenance = "exact_original_tool_document_verified_same_binary_hashes";
        }
        Some(json!({"path":path,"sha256":sha(path)?}))
        }
    } else {
        None
    };
    let q = json!({"schema":"mixtape.health-scan-request.v1","owned_workdir":root,"sources":sources,"roots":roots,"cache":cache,"cache_only":a.opt("--cache-only")==Some("yes"),"cancel_marker":dir.join("cancel.json"),"key_file":a.opt("--key-file"),"key_database":a.opt("--key-database")});
    let qp = dir.join("scan-request.json");
    save(&qp, &q)?;
    save(&dir.join("scan-receipt.json"), &json!({"schema":"mixtape.selected-scan-session.v1","owned_workdir":root,"session":dir,"request":qp,"request_sha256":sha(&qp)?,"tools":tp,"tools_sha256":sha(&tp)?}))?;
    note(&dir, "完整扫描所选范围；逐个核对内容与缓存")?;
    let (c, v) = huaidj_audio_prepare::cli(&strings(&[
        "health",
        "scan",
        "--request",
        &qp.to_string_lossy(),
        "--request-sha256",
        &sha(&qp)?,
        "--tools",
        &tp.to_string_lossy(),
        "--tools-sha256",
        &sha(&tp)?,
        "--out",
        &dir.join("scanned").to_string_lossy(),
        "--json",
    ]));
    save(&dir.join("execution.json"), &v)?;
    save(&dir.join("scan-finish.json"), &json!({"execution_sha256":sha(&dir.join("execution.json"))?,"health_sha256":if dir.join("scanned/health-result.json").is_file(){Some(sha(&dir.join("scanned/health-result.json"))?)}else{None}}))?;
    let summary = if c == 2 || c == 3 {
        format!("选择范围扫描失败：{}。旧缓存和原文件保留；可继续查看历史结果，或勾选‘只对选择范围重新扫描’后检查这些文件。未自动重扫整库。",v["error"].as_str().unwrap_or("查看任务错误报告"))
    } else {
        format!("所选范围扫描结束 exit {c}；缓存保持原工具清单绑定，文件及工具内容经核验后才能复用。可打开结果解释。")
    };
    let mut report = json!({"status":v["status"],"exit_code":c,"result":v,"health_result":dir.join("scanned/health-result.json"),"cache_provenance":cache_provenance,"summary_text":summary});
    if let Some(items) = v["items"].as_array() {
        report["objects"]=json!(items.iter().map(|item|{
            let (state,action)=classify(&item["scan"]);
            json!({"path":item["fact"]["path"],"state":state,"action":action,"fact":item["fact"],"scan":item["scan"],"spectrum":item["spectrum"],"quality":item["quality"],"source_authenticity":"unknown","current_file_cas":"verified_during_selected_scan","taste_rating":null})
        }).collect::<Vec<_>>());
    }
    Ok(report)
}
fn scan_status(dir:&Path)->Result<Value> {
    let r=read(&dir.join("scan-receipt.json"))?;let f=read(&dir.join("scan-finish.json"))?;
    require(r["schema"]=="mixtape.selected-scan-session.v1" && r["session"]==json!(dir),"scan_session_contract_changed")?;
    require(sha(Path::new(text(&r,"request")?))?==r["request_sha256"],"scan_request_changed")?;
    let q=read(Path::new(text(&r,"request")?))?;
    require(q["owned_workdir"]==r["owned_workdir"] && q["cancel_marker"]==json!(dir.join("cancel.json")),"scan_request_scope_changed")?;
    require(sha(&dir.join("execution.json"))?==f["execution_sha256"],"scan_execution_changed")?;
    let hp=dir.join("scanned/health-result.json");
    require(hp.is_file(),"scan_task_incomplete_evidence_retained_use_resume")?;
    let v=huaidj_audio_prepare::health_scan::verify_selected(&hp,text(&f,"health_sha256")?,Path::new(text(&r,"tools")?),text(&r,"tools_sha256")?)?;
    require((v["cache_only"]==true)==(q["cache_only"]==true),"scan_result_cache_mode_changed")?;
    if q["cache_only"]==true {require(v["cache_origin"]["path"]==q["cache"]["path"] && v["cache_origin"]["sha256"]==q["cache"]["sha256"],"scan_result_original_cache_changed")?;}
    require(v["request_sha256"]==r["request_sha256"],"scan_result_request_changed")?;
    require(v==read(&dir.join("execution.json"))?,"scan_execution_result_changed")?;
    if q["roots"].as_array().is_some_and(|a|a.is_empty()) {
        let requested=rows(&q,"sources")?.iter().map(|v|v.as_str().ok_or("scan_requested_path".into())).collect::<Result<BTreeSet<_>>>()?;
        let actual=rows(&v,"requested_paths")?.iter().map(|v|v.as_str().ok_or("scan_requested_path".into())).collect::<Result<BTreeSet<_>>>()?;
        require(requested==actual,"scan_saved_requested_scope_changed")?;
    }
    Ok(v)
}
fn scan_recovery_cache(dir:&Path)->Result<Option<PathBuf>> {
    let scanned=dir.join("scanned");let final_result=scanned.join("health-result.json");
    if final_result.is_file(){return Ok(Some(final_result));}
    if !scanned.is_dir(){return Ok(None);}
    let mut latest=None;
    for e in fs::read_dir(&scanned).map_err(|e|e.to_string())? {
        let p=e.map_err(|e|e.to_string())?.path();
        if let Some(n)=p.file_name().and_then(|n|n.to_str()).and_then(|s|s.strip_prefix("checkpoint-")).and_then(|s|s.strip_suffix(".json")).and_then(|s|s.parse::<u32>().ok()) {
            require(n<625,"scan_checkpoint_range_changed")?;
            if latest.as_ref().is_none_or(|(old,_)|n>*old){latest=Some((n,p));}
        }
    }
    Ok(latest.map(|(_,p)|p))
}
fn scan_control(a:&Args,root:&Path,op:&str)->Result<Value> {
    let dir=a.path("--run")?;huaidj_audio_prepare::validate_owned_output(root,&dir)?;
    let r=read(&dir.join("scan-receipt.json"))?;require(r["owned_workdir"]==json!(root),"scan_workdir_changed")?;
    if op=="cancel" {save(&dir.join("cancel.json"),&json!({"cancel_requested":true}))?;return Ok(json!({"status":"cancel_requested","summary_text":"取消已请求，等待保存终态。"}));}
    if op=="status" {let v=scan_status(&dir)?;let out=unique_dir(root,"scan-status")?;let summary=format!("证据已核验；所选测量状态：{}。未完成项保留，可恢复任务；本次未重新扫描。",v["status"].as_str().unwrap_or("未知"));return finish(&out,json!({"status":"verified","verified":true,"scan_session":dir,"result":v,"health_result":dir.join("scanned/health-result.json"),"summary_text":summary}));}
    require(op=="resume","scan_control_status_cancel_resume_only")?;
    require(sha(Path::new(text(&r,"request")?))?==r["request_sha256"],"scan_request_changed")?;
    let q=read(Path::new(text(&r,"request")?))?;require(q["roots"].as_array().is_some_and(|a|a.is_empty()),"folder_scan_recovery_choose_explicit_saved_paths")?;
    let fresh=a.opt("--fresh")==Some("yes");let previous=scan_recovery_cache(&dir)?;
    let next=scan_resume_options(&q,previous.as_deref(),fresh)?;
    scan(&next,root)
}
fn scan_resume_options(q:&Value,previous:Option<&Path>,fresh:bool)->Result<Args> {
    let mut next=Args::default();next.0.insert("--source".into(),rows(q,"sources")?.iter().map(|v|v.as_str().map(str::to_owned).ok_or("scan_source".into())).collect::<Result<Vec<_>>>()?);
    for (field,flag) in [("key_file","--key-file"),("key_database","--key-database")] {if let Some(path)=q[field].as_str(){next.0.insert(flag.into(),vec![path.into()]);}}
    if q["cache_only"]==true {
        require(!fresh,"cache_only_and_fresh_conflict")?;
        let reference=&q["cache"];let cache=Path::new(text(reference,"path")?);
        require(sha(cache)?==reference["sha256"],"scan_resume_original_cache_changed")?;
        next.0.insert("--cache-only".into(),vec!["yes".into()]);next.0.insert("--cache".into(),vec![cache.to_string_lossy().into_owned()]);
    } else if !fresh {if let Some(hp)=previous{next.0.insert("--cache".into(),vec![hp.to_string_lossy().into_owned()]);}}
    Ok(next)
}
fn cover(a: &Args, root: &Path) -> Result<Value> {
    let dir = unique_dir(root, "cover")?;
    let ip = a.path("--inventory")?;
    let i = inventory(&ip)?;
    let selected = selected(&i, a)?;
    require(
        (1..=3).contains(&selected.len()),
        "cover_review_select_1_to_3",
    )?;
    let cat = ip.parent().ok_or("inventory_parent")?.join("catalog.json");
    let catalog = read(&cat)?;
    require(
        catalog["schema"] == "mixtape.database-catalog.v1",
        "database_catalog_required",
    )?;
    require(
        i.source_assertions["catalog_sha256"] == json!(sha(&cat)?),
        "inventory_catalog_binding_changed",
    )?;
    let source_snapshot = PathBuf::from(text(&catalog, "snapshot")?);
    let snapshot_pin = ReadOnlyFile::open(&source_snapshot)?;
    require(
        snapshot_pin.fact()["sha256"] == catalog["database_sha256"],
        "catalog_snapshot_changed",
    )?;
    let snapshot = dir.join("input-master.db");
    fs::copy(&source_snapshot, &snapshot).map_err(|e| e.to_string())?;
    require(
        sha(&snapshot)? == snapshot_pin.fact()["sha256"],
        "owned_snapshot_copy_changed",
    )?;
    snapshot_pin.check()?;
    let tp = tools(root, &dir)?;
    let t = read(&tp)?;
    let ff = PathBuf::from(text(&t["conversion_ffmpeg"], "path")?);
    let fp = PathBuf::from(text(&t["scan_ffprobe"], "path")?);
    require(
        sha(&ff)? == t["conversion_ffmpeg"]["sha256"] && sha(&fp)? == t["scan_ffprobe"]["sha256"],
        "tools_changed",
    )?;
    let mut candidates = vec![];
    let mut tracks = vec![];
    let cache = if let Some(p) = a.opt("--cache") {
        let c = read(Path::new(p))?;
        require(
            c["schema"] == "mixtape.guided-user-report.v1",
            "cover_cache_requires_generated_bound_report",
        )?;
        Some(c)
    } else {
        None
    };
    for (at, o) in selected.iter().enumerate() {
        let path = PathBuf::from(&o.input.canonical_file_path);
        let mut r = row(o);
        let cp = &o.input.source_assertions["original_row"]["ImagePath"];
        require(
            cp.is_null() || cp.as_str() == Some(""),
            "selected_record_already_has_cover_link",
        )?;
        require(
            i.objects
                .iter()
                .filter(|x| key(&x.input.canonical_file_path) == key(&o.input.canonical_file_path))
                .count()
                == 1,
            "shared_audio_identity_held",
        )?;
        let pin = ReadOnlyFile::open(&path)?;
        let fact = pin.fact();
        if let Some(c) = &cache {
            let matches: Vec<_> = rows(c, "objects")?
                .iter()
                .filter(|v| {
                    v["track_id"] == json!(&o.input.historical_track_id)
                        && v["uuid"] == json!(&o.input.historical_uuid)
                })
                .collect();
            require(matches.len() <= 1, "cover_cache_identity_ambiguous")?;
            if let Some(cached) = matches.first() {
                require(
                    cached["path"]
                        .as_str()
                        .is_some_and(|p| key(p) == key(&o.input.canonical_file_path))
                        && cached["audio_sha256"] == fact["sha256"]
                        && cached["binding"] == "exact_record_and_audio_embedded_image",
                    "cover_cache_audio_binding_changed",
                )?;
                let cp = PathBuf::from(text(cached, "image")?);
                let cp_pin = ReadOnlyFile::open(&cp)?;
                require(
                    cp_pin.fact()["sha256"] == cached["image_sha256"],
                    "cover_cache_image_changed",
                )?;
                let image = dir.join(format!(
                    "candidate-{at}.{}",
                    cp.extension()
                        .and_then(|s| s.to_str())
                        .ok_or("cache_image_extension")?
                ));
                cp_pin.intake_copy(&image)?;
                r["state"] = json!("source_bound_cached_image_role_review_required");
                r["binding"] = json!("exact_record_and_audio_embedded_image");
                r["image_acquisition"] = json!("bound_cache_copy");
                r["image"] = json!(&image);
                r["image_sha256"] = json!(sha(&image)?);
                r["audio_sha256"] = fact["sha256"].clone();
                r["apic_label"] = cached["apic_label"].clone();
                r["front_role_verified"] = json!(false);
                r["cache_report_sha256"] = json!(sha(Path::new(a.get("--cache")?))?);
                r["reason"] = json!(
                    "已产出的缓存按精确 ID/UUID/音频 SHA/图片 SHA 核对；用途和发行版本仍待复核"
                );
                tracks.push(json!({"id":o.input.historical_track_id,"uuid":o.input.historical_uuid,"audio":path,"audio_sha256":fact["sha256"],"artwork":image,"artwork_sha256":sha(&image)?,"reviewed_identity":"preview_only_not_authorized"}));
                pin.check()?;
                cp_pin.check()?;
                candidates.push(r);
                continue;
            }
        }
        let output = huaidj_conversion_core::subprocess::background(&fp)
            .args(["-v", "error", "-show_streams", "-of", "json"])
            .arg(&path)
            .output()
            .map_err(|e| e.to_string())?;
        require(output.status.success(), "cover_probe_failed")?;
        let probe: Value = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
        save(&dir.join(format!("probe-{at}.json")), &probe)?;
        let pics: Vec<_> = rows(&probe, "streams")?
            .iter()
            .filter(|s| s["disposition"]["attached_pic"] == 1)
            .collect();
        r["audio_sha256"] = fact["sha256"].clone();
        r["binding"] = json!("exact_record_and_audio_embedded_image");
        if pics.len() != 1 {
            r["state"] = json!("held");
            r["reason"] = json!("没有唯一内嵌图，不能按标题猜外部封面");
            candidates.push(r);
            continue;
        }
        let s = pics[0];
        let codec = s["codec_name"].as_str().unwrap_or("");
        require(
            matches!(codec, "mjpeg" | "png"),
            "embedded_picture_codec_requires_separate_review",
        )?;
        let image = dir.join(format!(
            "candidate-{at}.{}",
            if codec == "mjpeg" { "jpg" } else { "png" }
        ));
        let out = huaidj_conversion_core::subprocess::background(&ff)
            .args(["-hide_banner", "-nostdin", "-v", "error", "-n", "-i"])
            .arg(&path)
            .args([
                "-map",
                &format!("0:{}", s["index"]),
                "-c:v",
                "copy",
                "-frames:v",
                "1",
            ])
            .arg(&image)
            .output()
            .map_err(|e| e.to_string())?;
        require(
            out.status.success() && image.is_file(),
            "embedded_image_extract_failed",
        )?;
        pin.check()?;
        r["state"] = json!("source_bound_role_review_required");
        r["image"] = json!(&image);
        r["image_sha256"] = json!(sha(&image)?);
        r["extraction_method"] = json!("attached_picture_stream_copy_bytes");
        r["apic_label"] = s["tags"]["comment"].clone();
        r["front_role_verified"] = json!(false);
        r["reason"]=json!("内嵌图与此音频和库记录绑定；Media/其他 APIC 标签不自动等于正面封面。未知版本不外推为外部录音匹配。");
        tracks.push(json!({"id":o.input.historical_track_id,"uuid":o.input.historical_uuid,"audio":path,"audio_sha256":fact["sha256"],"artwork":image,"artwork_sha256":sha(&image)?,"reviewed_identity":"preview_only_not_authorized"}));
        candidates.push(r);
    }
    let qp = dir.join("pilot-request.json");
    let q = json!({"schema":"mixtape.isolated-cover-pilot-request.v1","owned_workdir":root,"output":dir.join("isolated-library"),"snapshot":snapshot,"snapshot_sha256":sha(&snapshot)?,"catalog":cat,"catalog_sha256":sha(&cat)?,"ffmpeg":ff,"ffmpeg_sha256":sha(&ff)?,"tracks":tracks});
    save(&qp, &q)?;
    if !tracks.is_empty() {
        save_cover_preview(
            &dir,
            root,
            json!({"schema":"mixtape.guided-preview.v1","kind":"cover","owned_workdir":root,"session":dir,"plan":qp,"plan_sha256":sha(&qp)?,"output":dir.join("isolated-library"),"cancel_marker":dir.join("cancel.json")}),
        )?;
    }
    finish(
        &dir,
        json!({"status":if tracks.is_empty(){"held"}else{"preview"},"preview":dir,"preview_sha256":if tracks.is_empty(){None}else{Some(sha(&dir.join("preview-receipt.json"))?)},"objects":candidates,"eligible":tracks.len(),"summary_text":"显示本地内嵌图、精确库 ID/UUID 与 APIC 标签。复核用途后仅写新隔离库；开始前复制/回读恢复副本。正式库和 front-role 验收保持 held。"}),
    )
}
fn coverage(a: &Args, root: &Path) -> Result<Value> {
    let dir = unique_dir(root, "coverage")?;
    note(
        &dir,
        "核对已声明覆盖审计；排除拒绝和未检查分支，不扫描整库音频",
    )?;
    let ip = a.path("--inventory")?;
    let i = inventory(&ip)?;
    let chosen = selected(&i, a)?;
    require(chosen.len() <= 10000, "coverage_queue_limit_10000")?;
    let audit_path = a.path("--coverage-audit")?;
    let audit = read(&audit_path)?;
    require(
        audit["summary"]["schema"] == "MixtapeOfflineCoverCoverageAudit.v1.1",
        "coverage_audit_schema",
    )?;
    let cat = ip.parent().ok_or("inventory_parent")?.join("catalog.json");
    let catalog = read(&cat)?;
    require(
        audit["summary"]["source_DB_sha256"] == catalog["database_sha256"]
            && i.source_assertions["catalog_sha256"] == json!(sha(&cat)?),
        "coverage_database_snapshot_changed",
    )?;
    let src = PathBuf::from(text(&catalog, "snapshot")?);
    let pin = ReadOnlyFile::open(&src)?;
    let snapshot = dir.join("input-master.db");
    pin.intake_copy(&snapshot)?;
    require(
        sha(&snapshot)? == catalog["database_sha256"],
        "coverage_snapshot_changed",
    )?;
    let artroot = a.path("--artwork-root")?;
    huaidj_identity_cover::source_index::no_links(&artroot)?;
    let tp = tools(root, &dir)?;
    let t = read(&tp)?;
    let ff = PathBuf::from(text(&t["conversion_ffmpeg"], "path")?);
    let mut seen = BTreeSet::new();
    let mut objects = vec![];
    let mut tracks = vec![];
    let mut category_counts = BTreeMap::<String, usize>::new();
    for o in chosen {
        require(
            seen.insert(o.input.object_ref.clone()),
            "coverage_duplicate_target",
        )?;
        let mut r = row(o);
        let ar = rows(&audit, "missing_references")?
            .iter()
            .find(|v| {
                v["id"] == json!(&o.input.historical_track_id)
                    && v["uuid"] == json!(&o.input.historical_uuid)
            })
            .ok_or("coverage_exact_target_missing")?;
        let category = text(ar, "category")?;
        *category_counts.entry(category.into()).or_default() += 1;
        r["audit_category"] = json!(category);
        if matches!(
            category,
            "path_permission_denied" | "path_not_checked_permission_branch_stopped"
        ) {
            r["state"] = json!("excluded_no_audio_attempt");
            r["reason"] = json!("拒绝或未查分支排除，不重试、不调整权限");
            objects.push(r);
            continue;
        }
        require(
            ar["audio_readability"] == "readable_size_matches_snapshot",
            "coverage_readability_unproven",
        )?;
        let path = PathBuf::from(&o.input.canonical_file_path);
        let audio = ReadOnlyFile::open(&path)?;
        let fact = audio.fact();
        r["audio_sha256"] = fact["sha256"].clone();
        require(
            fact["sha256"] == ar["audio_snapshot_sha256"],
            "coverage_audio_snapshot_changed",
        )?;
        let before = &o.input.source_assertions["original_row"]["ImagePath"];
        require(
            before.is_null() || before == "",
            "coverage_target_not_missing",
        )?;
        if category != "exact_traceable_snapshot_ID_or_audio_hash_candidate" {
            r["state"] = json!("held");
            r["reason"] = json!("仅标签/时长或已有索引无候选，不能推导录音/封面身份");
            audio.check()?;
            objects.push(r);
            continue;
        }
        let cs: Vec<_> = rows(ar, "candidates")?
            .iter()
            .filter(|c| {
                c["kind"] == "existing_snapshot_record_artwork"
                    && c["source_audio_sha256"] == fact["sha256"]
            })
            .collect();
        if cs.len() != 1 {
            r["state"] = json!("held");
            r["reason"] = json!("源记录图片候选不是唯一，需要人工消除歧义");
            audio.check()?;
            objects.push(r);
            continue;
        }
        let c = cs[0];
        let source = rows(&catalog["tables"], "djmdContent")?
            .iter()
            .find(|v| v["ID"] == c["source_id"] && v["UUID"] == c["source_uuid"])
            .ok_or("coverage_source_record_missing")?;
        require(
            source["FolderPath"]
                .as_str()
                .is_some_and(|p| key(p) == key(&o.input.canonical_file_path))
                && source["rb_local_deleted"].as_i64().unwrap_or(0) == 0,
            "coverage_source_same_audio_path_required",
        )?;
        let image_path = text(source, "ImagePath")?;
        let rel = PathBuf::from(
            image_path
                .trim_start_matches(['/', '\\'])
                .replace('/', "\\"),
        );
        require(
            rel.components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
            "coverage_image_path_relative",
        )?;
        let image_pin = ReadOnlyFile::open(&artroot.join(rel))?;
        require(
            image_pin.fact()["sha256"] == c["image_sha256"],
            "coverage_source_image_changed",
        )?;
        let image = dir.join(format!("candidate-{}.jpg", seen.len() - 1));
        image_pin.intake_copy(&image)?;
        let source_record = json!({"id":source["ID"],"uuid":source["UUID"],"audio_sha256":fact["sha256"],"image_path_before":image_path,"artwork_root":artroot,"artwork_sha256":image_pin.fact()["sha256"]});
        tracks.push(json!({"id":o.input.historical_track_id,"uuid":o.input.historical_uuid,"audio":path,"audio_sha256":fact["sha256"],"artwork":image,"artwork_sha256":image_pin.fact()["sha256"],"reviewed_identity":"preview_only_not_authorized","source_record":source_record}));
        r["image"] = json!(image);
        r["image_sha256"] = image_pin.fact()["sha256"].clone();
        r["source_record"] = source_record;
        r["state"] = json!("fresh_same_audio_record_image_role_review_required");
        r["binding"] = json!("same_audio_bytes_existing_snapshot_record_artwork");
        r["front_role_verified"] = json!(false);
        r["verified_identifier"] = Value::Null;
        r["reason"] = json!(
            "当前音频字节和已有源记录图像绑定经核验；不是发行/正面身份的证明。仅可新隔离库恢复关联"
        );
        audio.check()?;
        image_pin.check()?;
        objects.push(r);
    }
    let held = objects.len() - tracks.len();
    let qp = dir.join("queue-request.json");
    let q = json!({"schema":"mixtape.cover-queue-request.v1","owned_workdir":root,"output":dir.join("isolated-library"),"snapshot":snapshot,"snapshot_sha256":sha(&snapshot)?,"catalog":cat,"catalog_sha256":sha(&cat)?,"ffmpeg":ff,"ffmpeg_sha256":sha(&ff)?,"tracks":tracks,"held_count":held,"objects":objects,"audit":{"path":audit_path,"sha256":sha(&audit_path)?},"restore_snapshot":snapshot,"restore_snapshot_sha256":sha(&snapshot)?,"restore_catalog":cat});
    save(&qp, &q)?;
    let rp = dir.join("preview-receipt.json");
    save_cover_preview(
        &dir,
        root,
        json!({"schema":"mixtape.guided-preview.v1","kind":"cover_queue","owned_workdir":root,"session":dir,"plan":qp,"plan_sha256":sha(&qp)?,"output":dir.join("isolated-library"),"cancel_marker":dir.join("cancel.json")}),
    )?;
    finish(
        &dir,
        json!({"status":"preview","preview":dir,"preview_sha256":sha(&rp)?,"objects":objects,"eligible":tracks.len(),"held":held,"category_counts":category_counts,"audio_read_attempts":objects.iter().filter(|o|o["audio_sha256"].is_string()).count(),"source_write":false,"summary_text":format!("队列 {} 条：{} 条新音频/图片绑定可进入用途复核，{} 条 held/排除。执行内部每批最多3条，逐批重开和检查点；只写新隔离库。",objects.len(),tracks.len(),held)}),
    )
}
fn carry_cover_assets(updates: &mut [Value], database: &Path, root: &Path) -> Result<()> {
    let share = database
        .parent()
        .ok_or("cover_database_parent")?
        .join("share");
    huaidj_audio_prepare::validate_owned_output(root, &share)?;
    for update in updates {
        let relative = PathBuf::from(
            text(update, "new_ImagePath")?
                .trim_start_matches(['/', '\\'])
                .replace('/', "\\"),
        );
        require(
            relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
            "carried_cover_relative_path",
        )?;
        let directory = share.join(relative.parent().ok_or("cover_relative_parent")?);
        fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
        let _dirs = huaidj_audio_prepare::own_dirs(&directory)?;
        for asset in update["assets"].as_array_mut().ok_or("cover_assets")? {
            let from = PathBuf::from(text(asset, "path")?);
            let to = directory.join(from.file_name().ok_or("cover_asset_filename")?);
            let pin = ReadOnlyFile::open(&from)?;
            require(
                pin.fact()["sha256"] == asset["sha256"],
                "carried_cover_asset_changed",
            )?;
            pin.intake_copy(&to)?;
            require(sha(&to)? == asset["sha256"], "carried_cover_copy_changed")?;
            pin.check()?;
            asset["path"] = json!(to);
        }
    }
    Ok(())
}
fn cover_review(a: &Args) -> Result<huaidj_identity_cover::review::ArtworkReview> {
    huaidj_identity_cover::review::ArtworkReview::new(a.get("--review")?, a.get("--role")?)
}
fn saved_queue_review(q: &Value) -> Result<huaidj_identity_cover::review::ArtworkReview> {
    require(
        q["review"]["schema"] == "mixtape.artwork-review.v1" && q["review"]["state"] == "reviewed",
        "saved_queue_review_required",
    )?;
    let review = huaidj_identity_cover::review::ArtworkReview::from_saved(&q["review"]["value"])?;
    let expected = review.identity();
    for track in rows(q, "tracks")?
        .iter()
        .chain(q["previous_updates"].as_array().into_iter().flatten())
    {
        let identity = if let Some(context) = track.get("source_context") {
            huaidj_identity_cover::public_source::origin::public_track_review_identity(
                Path::new(text(q, "owned_workdir")?),
                context,
            )
            .map_err(|e| format!("{}:{}", e.reason, e.stage))?
        } else {
            expected.clone()
        };
        require(
            track["reviewed_identity"].as_str() == Some(identity.as_str())
                && huaidj_identity_cover::review::identity_valid(text(
                    track,
                    "reviewed_identity",
                )?),
            "saved_queue_review_disagreement",
        )?;
    }
    Ok(review)
}
fn apply_cover_queue(dir: &Path, receipt: &Value, a: &Args, root: &Path) -> Result<(i32, Value)> {
    let review = cover_review(a)?;
    let plan = Path::new(text(receipt, "plan")?);
    let mut q = read(plan)?;
    require(
        q["schema"] == "mixtape.cover-queue-request.v1",
        "queue_schema",
    )?;
    let out = PathBuf::from(text(&q, "output")?);
    huaidj_audio_prepare::validate_owned_output(root, &out)?;
    require(!out.exists(), "queue_output_exists")?;
    for t in q["tracks"].as_array_mut().ok_or("queue_tracks")? {
        t["reviewed_identity"] = if let Some(context) = t.get("source_context") {
            json!(
                huaidj_identity_cover::public_source::origin::public_track_review_identity(
                    root, context
                )
                .map_err(|e| format!("{}:{}", e.reason, e.stage))?
            )
        } else {
            json!(review.identity())
        };
    }
    q["review"] = json!({"schema":"mixtape.artwork-review.v1","state":"reviewed","value":review});
    saved_queue_review(&q)?;
    fs::create_dir(&out).map_err(|e| e.to_string())?;
    let original = PathBuf::from(
        q["restore_snapshot"]
            .as_str()
            .unwrap_or(text(&q, "snapshot")?),
    );
    let restore = out.join("restore-before.db");
    ReadOnlyFile::open(&original)?.intake_copy(&restore)?;
    require(
        sha(&restore)? == q["restore_snapshot_sha256"],
        "queue_restore_before_changed",
    )?;
    save(&dir.join("reviewed-queue-request.json"), &q)?;
    let initial=out.join("initial-library");fs::create_dir(&initial).map_err(|e|e.to_string())?;
    let mut snapshot=initial.join("master.db");
    ReadOnlyFile::open(Path::new(text(&q,"snapshot")?))?.intake_copy(&snapshot)?;
    require(sha(&snapshot)?==q["snapshot_sha256"],"queue_initial_snapshot_changed")?;
    let mut catalog = PathBuf::from(text(&q, "catalog")?);
    let mut updates = q["previous_updates"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    carry_cover_assets(&mut updates, &snapshot, root)?;
    let mut state = "completed_isolated_with_held";
    let mut code = if q["held_count"].as_u64().unwrap_or(0) > 0 {
        4
    } else {
        0
    };
    let mut error = Value::Null;
    for (at, group) in rows(&q, "tracks")?.chunks(3).enumerate() {
        if dir.join("cancel.json").exists() {
            state = "cancelled";
            code = 5;
            break;
        }
        note(
            dir,
            &format!(
                "隔离队列第 {} 批；每批最多3条，已完成 {} 条",
                at + 1,
                updates.len()
            ),
        )?;
        let request = out.join(format!("batch-{at:03}-request.json"));
        let target = out.join(format!("batch-{at:03}"));
        let public = group.iter().any(|t| t.get("source_context").is_some());
        let mut pilot = json!({"schema":if public{"mixtape.isolated-cover-pilot-request.v3"}else{"mixtape.isolated-cover-pilot-request.v1"},"owned_workdir":root,"output":target,"snapshot":snapshot,"snapshot_sha256":sha(&snapshot)?,"catalog":catalog,"catalog_sha256":sha(&catalog)?,"ffmpeg":q["ffmpeg"],"ffmpeg_sha256":q["ffmpeg_sha256"],"tracks":group});
        if public {
            pilot["source_catalog"] = q["source_catalog"].clone();
            huaidj_identity_cover::public_source::origin::seal_public_pilot(root, &mut pilot)
                .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
        }
        save(&request, &pilot)?;
        let (c, v) = huaidj_rekordbox_scope::cli(&strings(&[
            "library",
            "database",
            "cover-pilot",
            &request.to_string_lossy(),
            &sha(&request)?,
            "--json",
        ]));
        save(&out.join(format!("batch-{at:03}-result.json")), &v)?;
        if c != 0 {
            state = "failed";
            code = c;
            error = v["error"].clone();
            break;
        }
        let next_snapshot = PathBuf::from(text(&v, "output_database")?);
        let mut next_updates = updates.clone();
        // Each successor DB must resolve ALL previously assigned ImagePaths
        // from its own share folder, including after cancellation/resume.
        if let Err(e) = carry_cover_assets(&mut next_updates, &next_snapshot, root) {
            state = "failed";
            code = 3;
            error = json!(e);
            break;
        }
        let export = out.join(format!("reopen-{at:03}-request.json"));
        let reopened = out.join(format!("reopen-{at:03}"));
        save(
            &export,
            &json!({"schema":"mixtape.database-export-request.v1","database":next_snapshot,"database_sha256":sha(&next_snapshot)?,"owned_workdir":root,"output":reopened,"pin_media":false}),
        )?;
        if let Err(e) = checked(huaidj_rekordbox_scope::cli(&strings(&[
            "library",
            "database",
            "export",
            &export.to_string_lossy(),
            &sha(&export)?,
            "--json",
        ]))) {
            state = "failed";
            code = 3;
            error = json!(e);
            break;
        }
        snapshot = next_snapshot;
        catalog = reopened.join("catalog.json");
        for mut update in rows(&v, "updates")?.clone() {
            if let Some(t) = group.iter().find(|t| t["id"] == update["id"]) {
                if let Some(context) = t.get("source_context") {
                    update["source_context"] = context.clone();
                }
            }
            next_updates.push(update);
        }
        updates = next_updates;
        save(
            &out.join(format!("queue-checkpoint-{at:03}.json")),
            &json!({"updates":updates,"snapshot":snapshot,"snapshot_sha256":sha(&snapshot)?,"catalog":catalog,"catalog_sha256":sha(&catalog)?}),
        )?;
    }
    let result = json!({"schema":"mixtape.cover-queue-result.v1","status":state,"exit_code":code,"updates":updates,"completed":updates.len(),"held_count":q["held_count"],"error":error,"output_database":snapshot,"output_database_sha256":sha(&snapshot)?,"catalog":catalog,"catalog_sha256":sha(&catalog)?,"restore":restore,"restore_sha256":sha(&restore)?,"source_snapshot_sha256":q["restore_snapshot_sha256"],"reviewed_queue_sha256":sha(&dir.join("reviewed-queue-request.json"))?,"source_database_write":false,"original_audio_write":false,"production_write":false,"rb_UI_accepted":false});
    save(&out.join("queue-result.json"), &result)?;
    Ok((code, result))
}
fn resume_cover_queue(dir: &Path, receipt: &Value, root: &Path) -> Result<Value> {
    let er = read(&dir.join("execution-receipt.json"))?;
    huaidj_identity_cover::public_source::origin::verify_cover_execution(root, dir, &er)
        .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    let ep = dir.join("execution.json");
    require(sha(&ep)? == er["result_sha256"], "queue_execution_changed")?;
    let old = read(&ep)?;
    require(
        matches!(old["status"].as_str(), Some("cancelled" | "failed")),
        "queue_not_interrupted",
    )?;
    let reviewed = dir.join("reviewed-queue-request.json");
    require(
        sha(&reviewed)? == old["reviewed_queue_sha256"],
        "queue_review_changed",
    )?;
    let mut q = read(&reviewed)?;
    // Reject unreviewed/tampered saved values before creating or copying a resume DB.
    let review = saved_queue_review(&q)?;
    let completed: BTreeSet<_> = rows(&old, "updates")?
        .iter()
        .filter_map(|u| u["id"].as_str())
        .collect();
    let remaining: Vec<_> = rows(&q, "tracks")?
        .iter()
        .filter(|t| !t["id"].as_str().is_some_and(|id| completed.contains(id)))
        .cloned()
        .collect();
    require(!remaining.is_empty(), "queue_no_remaining_targets")?;
    let db = PathBuf::from(text(&old, "output_database")?);
    require(
        sha(&db)? == old["output_database_sha256"],
        "queue_checkpoint_database_changed",
    )?;
    let cat = PathBuf::from(text(&old, "catalog")?);
    require(
        sha(&cat)? == old["catalog_sha256"],
        "queue_checkpoint_catalog_changed",
    )?;
    let next = unique_dir(root, "queue-resume")?;
    let snap = next.join("input-master.db");
    ReadOnlyFile::open(&db)?.intake_copy(&snap)?;
    let mut previous_updates = rows(&old, "updates")?.clone();
    carry_cover_assets(&mut previous_updates, &snap, root)?;
    q["snapshot"] = json!(snap);
    q["snapshot_sha256"] = json!(sha(&snap)?);
    q["catalog"] = json!(cat);
    q["catalog_sha256"] = old["catalog_sha256"].clone();
    q["output"] = json!(next.join("isolated-library"));
    q["tracks"] = json!(remaining);
    q["previous_updates"] = json!(previous_updates);
    let qp = next.join("queue-request.json");
    save(&qp, &q)?;
    let mut r = json!({"schema":"mixtape.guided-preview.v1","kind":"cover_queue","owned_workdir":root,"session":next,"plan":qp,"plan_sha256":sha(&qp)?,"output":next.join("isolated-library"),"cancel_marker":next.join("cancel.json")});
    huaidj_identity_cover::public_source::origin::seal_cover_preview(root, &next, &mut r)
        .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    save(&next.join("preview-receipt.json"), &r)?;
    let mut args = Args::default();
    args.0
        .insert("--review".into(), vec![review.statement().to_string()]);
    args.0
        .insert("--role".into(), vec![review.role().to_string()]);
    let (c, v) = apply_cover_queue(&next, &r, &args, root)?;
    save(&next.join("execution.json"), &v)?;
    let mut execution_receipt = json!({"kind":"cover_queue","result":next.join("execution.json"),"result_sha256":sha(&next.join("execution.json"))?,"output":r["output"],"exit_code":c,"preview_sha256":sha(&next.join("preview-receipt.json"))?,"resumed_from":receipt["session"]});
    huaidj_identity_cover::public_source::origin::seal_cover_execution(
        root,
        &next,
        &mut execution_receipt,
    )
    .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    save(&next.join("execution-receipt.json"), &execution_receipt)?;
    finish(
        &next,
        json!({"status":v["status"],"exit_code":c,"run":r["output"],"result":v,"summary_text":"隔离队列在新目录继续；已有结果经数据库 CAS 核对，旧目录和完整原始恢复副本保留。"}),
    )
}
fn control(a: &Args, root: &Path, op: &str) -> Result<Value> {
    if a.path("--run")?.join("online-cover-queue.json").is_file() || a.path("--run")?.join("online-cover-run.json").is_file() {
        return online_cover_batch::control(a, root, op);
    }
    let dir = a.path("--run")?;
    if dir.join("rekordbox-session.json").is_file() {
        require(op=="status","rekordbox_snapshot_read_only_use_scope_or_refresh")?;
        return rekordbox::status(a,root);
    }
    if dir.join("reopen-request.json").is_file() && dir.join("user-report.json").is_file() && read(&dir.join("user-report.json"))?["status"]=="recovered_new_copy" {
        require(op=="status","recovery_copy_read_only_status")?;
        return recovered_cover_status(root,&dir);
    }
    if dir.join("tag-session.json").is_file() { return tags::control(a, root, op); }
    if dir.join("preview-receipt.json").is_file() && read(&dir.join("preview-receipt.json"))?["kind"]=="tag_playlist_set"{return tag_set::control(a,root,op);}
    if dir.join("organization-session.json").is_file() { return organization::control(a, root, op); }
    if dir.join("organization-empty-session.json").is_file() { return organization::empty_control(a,root,op); }
    if dir.join("quality-session.json").is_file() { return quality::control(a, root, op); }
    if dir.join("scan-receipt.json").is_file() { return scan_control(a, root, op); }
    if dir.join("history-ledger.json").is_file()
        || dir.join("history-review.json").is_file()
        || dir.join("history-source-log.json").is_file()
    {
        let saved = history::status(a, root)?;
        if saved["source_batch"].is_object() { return history::batch_control(a, root, op); }
        require(
            op == "status",
            "history_worklist_use_review_preview_or_source_not_writer_resume",
        )?;
        return history::status(a, root);
    }
    if dir.join("source-receipt.json").is_file() {
        require(
            !dir.join("preview-receipt.json").exists(),
            "ambiguous_source_and_preview_session",
        )?;
        return public_source::control(a, root, op);
    }
    if dir.join("source-review.json").is_file() && !dir.join("preview-receipt.json").exists() {
        require(op == "status","source_review_read_only_open_original_source")?;
        return public_source::review_status(a,root);
    }
    huaidj_audio_prepare::validate_owned_output(root, &dir)?;
    if op == "cancel" {
        let marker = dir.join("cancel.json");
        save(&marker, &json!({"cancel_requested":true}))?;
        return Ok(
            json!({"status":"cancel_requested","marker":marker,"summary_text":"已请求取消。等待后台保存终态；已完成结果保留，之后可恢复。"}),
        );
    }
    let r = read(&dir.join("preview-receipt.json"))?;
    require(
        r["owned_workdir"] == json!(root) && r["session"] == json!(&dir),
        "session_scope_changed",
    )?;
    let out = PathBuf::from(text(&r, "output")?);
    huaidj_audio_prepare::validate_owned_output(root, &out)?;
    let kind = text(&r, "kind")?;
    if huaidj_identity_cover::public_source::origin::requires_cover_envelope(
        &r,
        &read(Path::new(text(&r, "plan")?))?,
    ) {
        huaidj_identity_cover::public_source::origin::verify_cover_preview(
            root,
            &dir,
            &r,
            op == "resume",
        )
        .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
    }
    if op == "resume" && kind == "cover_queue" {
        return resume_cover_queue(&dir, &r, root);
    }
    if op == "restore" {
        require(
            matches!(kind, "cover" | "cover_queue"),
            "restore_only_isolated_cover",
        )?;
        let plan = PathBuf::from(text(&r, "plan")?);
        require(sha(&plan)? == r["plan_sha256"], "restore_plan_changed")?;
        let request = read(&plan)?;
        let restored = out.join("restore-before.db");
        let expected = request["restore_snapshot_sha256"]
            .as_str()
            .or(request["snapshot_sha256"].as_str())
            .ok_or("restore_sha")?;
        require(sha(&restored)? == expected, "restore_receipt_changed")?;
        let dest = unique_dir(root, "recovery")?;
        fs::create_dir(dest.join("input")).map_err(|e| e.to_string())?;
        let target = dest.join("input/master.db");
        fs::copy(&restored, &target).map_err(|e| e.to_string())?;
        require(sha(&target)? == sha(&restored)?, "recovery_copy_mismatch")?;
        let qp = dest.join("reopen-request.json");
        save(
            &qp,
            &json!({"schema":"mixtape.database-export-request.v1","database":target,"database_sha256":sha(&target)?,"owned_workdir":root,"output":dest.join("reopened"),"pin_media":false}),
        )?;
        checked(huaidj_rekordbox_scope::cli(&strings(&[
            "library",
            "database",
            "export",
            &qp.to_string_lossy(),
            &sha(&qp)?,
            "--json",
        ])))?;
        let cat = read(&dest.join("reopened/catalog.json"))?;
        let original = read(Path::new(
            request["restore_catalog"]
                .as_str()
                .unwrap_or(text(&request, "catalog")?),
        ))?;
        require(
            cat["fingerprint"] == original["fingerprint"],
            "recovered_database_logical_mismatch",
        )?;
        return finish(
            &dest,
            json!({"status":"recovered_new_copy","database":target,"sha256":sha(&target)?,"session_original":dir,"whole_database_logical_restored":true,"summary_text":"恢复前副本已核验并复制到新目录，重新开库后全部表指纹相同；失败目录和证据保留。正式资料库不写入。"}),
        );
    }
    if op == "status" && matches!(kind, "cover" | "cover_queue") {
        let er = read(&dir.join("execution-receipt.json"))?;
        huaidj_identity_cover::public_source::origin::verify_cover_execution(root, &dir, &er)
            .map_err(|e| format!("{}:{}", e.reason, e.stage))?;
        let ep = PathBuf::from(text(&er, "result")?);
        require(
            sha(&ep)? == er["result_sha256"],
            "execution_receipt_changed",
        )?;
        let result = read(&ep)?;
        let db = PathBuf::from(text(&result, "output_database")?);
        require(
            sha(&db)? == result["output_database_sha256"],
            "isolated_database_changed",
        )?;
        let status = unique_dir(root, "cover-status")?;
        let qp = status.join("export-request.json");
        save(
            &qp,
            &json!({"schema":"mixtape.database-export-request.v1","database":db,"database_sha256":sha(&db)?,"owned_workdir":root,"output":status.join("reopened"),"pin_media":false}),
        )?;
        let v = checked(huaidj_rekordbox_scope::cli(&strings(&[
            "library",
            "database",
            "export",
            &qp.to_string_lossy(),
            &sha(&qp)?,
            "--json",
        ])))?;
        for u in rows(&result, "updates")? {
            require(
                sha(Path::new(text(u, "audio")?))? == u["source_sha256"],
                "cover_audio_changed",
            )?;
            for asset in rows(u, "assets")? {
                let image = PathBuf::from(
                    text(u, "new_ImagePath")?
                        .trim_start_matches(['/', '\\'])
                        .replace('/', "\\"),
                );
                require(
                    image
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_))),
                    "cover_relative_path_changed",
                )?;
                let asset_path = Path::new(text(asset, "path")?);
                let resolved = db
                    .parent()
                    .ok_or("cover_database_parent")?
                    .join("share")
                    .join(image.parent().ok_or("cover_relative_parent")?)
                    .join(asset_path.file_name().ok_or("cover_asset_filename")?);
                require(
                    asset_path == resolved,
                    "cover_asset_not_resolved_from_output_database",
                )?;
                require(
                    sha(Path::new(text(asset, "path")?))? == asset["sha256"],
                    "cover_asset_changed",
                )?;
            }
        }
        return finish(
            &status,
            json!({"status":"verified_isolated_only","result":v,"session_original":dir,"run":out,"summary_text":"新隔离数据库已重新打开，音频与图片仍与保存结果一致；正式库、原生 RB 显示与用途验收未运行。"}),
        );
    }
    if op == "resume" && kind == "cover" {
        return Err("single_cover_resume_requires_new_preview_or_restore".into());
    }
    let filename = if kind == "batch" {
        "batch-result.json"
    } else {
        "manifest.json"
    };
    let rs = sha(&out.join(filename))?;
    if op == "status" {
        let v = checked(if kind == "batch" {
            huaidj_batch_workflow::cli(&strings(&[
                "audio",
                "batch",
                "status",
                &out.to_string_lossy(),
                &rs,
                "--json",
            ]))
        } else if kind == "organize" {
            huaidj_library_organize::owned_outputs::cli(&strings(&[
                "library",
                "owned",
                "status",
                &out.to_string_lossy(),
                &rs,
                "--json",
            ]))
        } else {
            return Err("cover_use_isolated_result_and_restore".into());
        })?;
        return Ok(
            json!({"status":"verified","result":v,"session":dir,"run":out,"summary_text":"结果和输出已重新校验；源文件和保护字段未赋予写入权限。"}),
        );
    }
    require(op == "resume", "unknown_control")?;
    let next = unique_dir(root, "resume")?;
    let target = next.join("prepared");
    let (c, v) = if kind == "batch" {
        huaidj_batch_workflow::cli(&strings(&[
            "audio",
            "batch",
            "resume",
            &out.to_string_lossy(),
            &rs,
            &target.to_string_lossy(),
            &next.join("cancel.json").to_string_lossy(),
            "--json",
        ]))
    } else if kind == "organize" {
        huaidj_library_organize::owned_outputs::cli(&strings(&[
            "library",
            "owned",
            "resume",
            &out.to_string_lossy(),
            &rs,
            &target.to_string_lossy(),
            "--json",
        ]))
    } else {
        return Err("cover_failure_recreate_preview_or_restore".into());
    };
    let plan = target.join(if kind == "batch" {
        "batch-plan.json"
    } else {
        "organize-plan.json"
    });
    if plan.exists() {
        save(
            &next.join("preview-receipt.json"),
            &json!({"schema":"mixtape.guided-preview.v1","kind":kind,"owned_workdir":root,"session":next,"plan":plan,"plan_sha256":sha(&plan)?,"output":target,"cancel_marker":next.join("cancel.json")}),
        )?;
    }
    finish(
        &next,
        json!({"status":v["status"],"exit_code":c,"run":target,"result":v,"summary_text":"恢复任务使用新目录；旧任务和已完成证据保留。"}),
    )
}
fn recovery_catalog_reference(request:&Value)->Result<(PathBuf,String)> {
    let current=PathBuf::from(text(request,"catalog")?);
    let path=request["restore_catalog"].as_str().map(PathBuf::from).unwrap_or_else(||current.clone());
    if path==current {return Ok((path,text(request,"catalog_sha256")?.to_owned()));}
    let source=&request["source_catalog"];require(source["path"].as_str().is_some_and(|p|Path::new(p)==path),"recovery_original_catalog_reference_missing_or_changed")?;
    Ok((path,text(source,"sha256")?.to_owned()))
}
fn recovered_cover_status(root:&Path,dir:&Path)->Result<Value> {
    huaidj_audio_prepare::validate_owned_output(root,dir)?;
    let report=read(&dir.join("user-report.json"))?;
    require(report["schema"]=="mixtape.guided-user-report.v1" && report["session"]==json!(dir) && report["status"]=="recovered_new_copy","recovery_saved_report_binding")?;
    let original=PathBuf::from(text(&report,"session_original")?);
    huaidj_audio_prepare::validate_owned_output(root,&original)?;
    let receipt=read(&original.join("preview-receipt.json"))?;
    require(matches!(receipt["kind"].as_str(),Some("cover"|"cover_queue")) && receipt["owned_workdir"]==json!(root) && receipt["session"]==json!(original),"recovery_original_scope")?;
    let plan=PathBuf::from(text(&receipt,"plan")?);require(sha(&plan)?==receipt["plan_sha256"],"recovery_original_plan_changed")?;
    let request=read(&plan)?;
    if huaidj_identity_cover::public_source::origin::requires_cover_envelope(&receipt,&request) {
        huaidj_identity_cover::public_source::origin::verify_cover_preview(root,&original,&receipt,false).map_err(|e|format!("{}:{}",e.reason,e.stage))?;
    }
    let target=dir.join("input/master.db");let actual=sha(&target)?;
    let expected=request["restore_snapshot_sha256"].as_str().or(request["snapshot_sha256"].as_str()).ok_or("recovery_original_snapshot_sha")?;
    require(actual==expected && report["database"]==json!(target) && report["sha256"]==actual,"recovery_database_changed")?;
    let cat=read(&dir.join("reopened/catalog.json"))?;
    let (before,before_sha)=recovery_catalog_reference(&request)?;
    require(sha(&before)?==before_sha,"recovery_original_catalog_changed")?;
    require(cat["database_sha256"]==actual && cat["fingerprint"]==read(&before)?["fingerprint"],"recovery_saved_catalog_changed")?;
    let dest=unique_dir(root,"recovery-status")?;
    finish(&dest,json!({"status":"verified_recovered_copy","database":target,"sha256":actual,"session_original":dir,"whole_database_logical_restored":true,"database_bytes_reverified":true,"source_write":false,"rb_write":false,"production_accepted":false,"summary_text":"恢复副本当前数据库字节与原签名预览快照一致；保存表指纹与原目录一致。原库、UI及生产未验收。"}))
}
fn configured_cover(a: &Args, root: &Path, action: &str) -> Result<Value> {
    if matches!(action,"configured-cover-publish"|"configured-cover-publish-restore") && huaidj_rekordbox_scope::publisher::status()["original_publication_enabled"]==false {
        let (code,result)=huaidj_rekordbox_scope::cli(&strings(&["library","database",if action=="configured-cover-publish"{"cover-configured-publish"}else{"cover-configured-publish-restore"},"unread-policy-off-request","unused","--json"]));
        return Ok(json!({"status":result["status"],"exit_code":code,"result":result,"configured_operation_response":true,"original_library_write":false,"summary_text":"正式配置库发布实现已接入共享事务，但当前发布门关闭；未读取请求或操作原库。需要独立核验目标写权、生命周期与重开显示条件。"}));
    }
    if action=="configured-publisher-status" { return Ok(json!({"status":"implemented_policy_off","configured_operation_response":true,"result":huaidj_rekordbox_scope::publisher::status(),"summary_text":"配置库发布适配已实现；当前原库发布关闭，请求参数不能授予写权。"})); }
    let dir=unique_dir(root,action)?;
    note(&dir,"配置库操作：原库只读；取消只在复制/事务前检查，保存目录不会覆盖。")?;
    let (command,q)=match action {
        "configured-cover-preview" => {
            let preview=a.path("--preview")?;
            let expected=a.opt("--preview-sha").map(str::to_owned).unwrap_or(sha(&preview.join("preview-receipt.json"))?);
            ("cover-configured-preview",json!({"schema":"mixtape.configured-cover-preview-request.v1","owned_workdir":root,"output":dir.join("preflight"),"signed_preview":preview,"signed_preview_sha256":expected,"track_ids":a.many("--track-id")}))
        },
        "configured-cover-dry-run" => {
            let preview=a.path("--run")?;
            let expected=a.opt("--session-sha").ok_or("configured_preview_SHA_required")?;
            ("cover-configured-dry-run",json!({"schema":"mixtape.configured-cover-dry-run-request.v1","owned_workdir":root,"preview":preview,"preview_sha256":expected,"output":dir.join("dry-run"),"cancel_marker":dir.join("cancel.json")}))
        },
        "configured-cover-restore" => ("cover-configured-restore",json!({"schema":"mixtape.owned-cover-rehearsal-restore-request.v1","owned_workdir":root,"operation":a.path("--run")?,"output":dir.join("restore")})),
        "configured-cover-status" => ("cover-configured-status",json!({"schema":"mixtape.configured-cover-status-request.v1","owned_workdir":root,"run":a.path("--run")?,"run_sha256":a.get("--session-sha")?})),
        "configured-cover-publish" => ("cover-configured-publish",json!({"schema":"mixtape.configured-cover-publish-request.v1","owned_workdir":root,"preview":a.path("--run")?,"preview_sha256":a.get("--session-sha")?,"output":dir.join("publish")})),
        "configured-cover-publish-restore" => ("cover-configured-publish-restore",json!({"schema":"mixtape.configured-cover-publish-restore-request.v1","owned_workdir":root,"operation":a.path("--run")?,"output":dir.join("restore")})),
        _=>return Err("configured_action".into()),
    };
    let request=dir.join("request.json");save(&request,&q)?;
    let (code,result)=huaidj_rekordbox_scope::cli(&strings(&["library","database",command,&request.to_string_lossy(),&sha(&request)?,"--json"]));
    let next=result["operation"].as_str().map(PathBuf::from);
    let next_sha=next.as_ref().map(|p|if p.join("configured-preview.json").is_file(){sha(&p.join("configured-preview.json"))}else{sha(&p.join("rehearsal-result.json"))}).transpose()?;
    let summary=if code!=0 {format!("配置库操作未通过：{}。保留本次目录并回读错误。",result["error"])} else if action=="configured-cover-preview" {"已生成实际配置库只读首1–3预览。报告列出旧写锁与正式写入缺口；完整副本干跑使用返回的 run/session_sha256。".into()} else if action=="configured-cover-dry-run" {"完整库布局隔离副本已提交并校验封面；正式原库未写。使用返回的 run 执行配置库隔离恢复。".into()} else {"配置库隔离副本已恢复；正式原库未写。".into()};
    let summary=if code==5 {"配置库副本任务已在事务前取消，部分副本与预检保留；使用原预检和 SHA 重新干跑会创建新目录并重新核对，不扩大选曲。".into()}else if action=="configured-cover-status" && code==0 {"已验证保存任务签名；隔离事务回读数据库字节，正式事务只读历史记录。本次未重新验证全部资产、原库 CAS、UI 或音频。".into()}else if matches!(action,"configured-cover-publish"|"configured-cover-publish-restore") && code==0 {"可信宿主授权范围内的共享事务已结束；原库重开 UI 仍需单独验收，成功事务不表示生产完成。".into()}else{summary};
    finish(&dir,json!({"status":result["status"],"exit_code":code,"run":next,"session_sha256":next_sha,"original_library_write":result["original_library_write"].as_bool().unwrap_or(false),"configured_operation_response":true,"configured_task":next,"configured_task_sha256":next_sha,"configured_owned_root":root,"result":result,"summary_text":summary}))
}
/// Direct cover-library write (artwork + djmdContent.ImagePath) for reviewed,
/// existing rows. The desktop host supplies an owned request document; this
/// layer owns the session directory, the tool pin and the result envelope, and
/// delegates every database decision to the shared scope core.
fn cover_library_write(a: &Args, root: &Path) -> Result<Value> {
    let request = a.path("--request")?;
    huaidj_audio_prepare::validate_owned_output(root, &request)?;
    if let Some(expected) = a.opt("--request-sha") {
        require(sha(&request)? == *expected, "cover_library_request_sha")?;
    }
    let dir = unique_dir(root, "cover-library-write")?;
    note(&dir, "封面直写：只改所选曲目的封面引用与封面库文件；写前备份、单写者、回读。")?;
    let mut q = read(&request)?;
    q["owned_workdir"] = json!(root);
    q["output"] = json!(dir.join("write"));
    // The desktop host writes this marker when the user stops the task; the
    // writer only honours it between items and before the database transaction.
    q["cancel_marker"] = json!(dir.join("cancel.json"));
    if q["ffmpeg"].is_null() || q["ffmpeg_sha256"].is_null() {
        let t = read(&tools(root, &dir)?)?;
        q["ffmpeg"] = t["conversion_ffmpeg"]["path"].clone();
        q["ffmpeg_sha256"] = t["conversion_ffmpeg"]["sha256"].clone();
    }
    let copy = dir.join("request.json");
    save(&copy, &q)?;
    let (code, result) = huaidj_rekordbox_scope::cli(&strings(&[
        "library",
        "database",
        "cover-library-write",
        &copy.to_string_lossy(),
        &sha(&copy)?,
        "--json",
    ]));
    let written = result["updates"].as_array().map_or(0, Vec::len);
    let summary = if code == 0 {
        format!("已把 {written} 首封面写入 rekordbox 封面库并设置曲库封面引用；原音乐文件未改动。写前已备份并可回读核对。")
    } else if result["error"] == "cover_library_publication_policy_off" {
        "封面写库总开关未打开：本次没有改动任何曲库。".to_owned()
    } else {
        format!("封面写库未完成：{}。已有备份和记录保留。", result["error"])
    };
    finish(&dir, json!({
        "status": result["status"], "exit_code": code, "run": dir,
        "cover_library_write": result["original_library_write"].as_bool().unwrap_or(false),
        "original_library_write": result["original_library_write"].as_bool().unwrap_or(false),
        "written": written,
        "result": result,
        "summary_text": summary
    }))
}
pub fn cli(args: &[String]) -> (i32, Value) {
    let r = (|| -> Result<Value> {
        require(!args.is_empty(), "guided_command_required")?;
        let a = Args::parse(args)?;
        let root = workspace(&a)?;
        match args[0].as_str() {
            "library" => library(&a, &root),
            "rekordbox" => rekordbox::open(&a, &root),
            "rekordbox-scope" => rekordbox::scope(&a, &root),
            "rekordbox-context" => library_context::register(&a,&root),
            "rekordbox-initialize" => library_context::initialize_saved(&a,&root),
            "quality-auto" => library_context::open(&a,&root,false),
            "history-auto" => library_context::open(&a,&root,true),
            "prepare" => prepare(&a, &root),
            "tag-audit" => tags::audit(&a, &root),
            "tag-review" => tags::review(&a, &root),
            "tag-preview" => tags::preview(&a, &root),
            "tag-set" => tag_set::preview(&a,&root),
            "apply" => apply(&a, &root),
            "suggest" => suggestions(&a, &root),
            "migrate" => migrate(&a, &root),
            "organization-review" => organization::review(&a,&root),
            "organization-export" => organization::export(&a,&root),
            "organization-prepare" => organization::prepare_selected(&a,&root),
            "organization-import" => organization::import(&a,&root),
            "purchase" => purchase(&a, &root),
            "set" => organize(&a, &root),
            "health" => health_review(&a, &root),
            "quality" => quality::open(&a, &root),
            "quality-scope" => quality::scope_preview(&a,&root),
            "quality-scan" => quality::scan_selected(&a, &root),
            "quality-progress" => quality::control(&a,&root,"progress"),
            "scan" => scan(&a, &root),
            "file-covers" => file_cover::run(&a, &root),
            "cover" => cover(&a, &root),
            "coverage" => coverage(&a, &root),
            "history" => history::ledger(&a, &root),
            "history-scope" => history::scope(&a,&root),
            "history-source" => history::source(&a, &root),
            "history-source-batch" => history::source_batch(&a, &root),
            "history-source-open" => history::open_source(&a, &root),
            "history-candidate" => history::candidate(&a, &root),
            "history-local-index" => history::local_index(&a, &root),
            "history-review" => history::review(&a, &root),
            "history-preview" => history::preview(&a, &root),
            "configured-cover-preview" | "configured-cover-dry-run" | "configured-cover-restore" | "configured-cover-status" | "configured-cover-publish" | "configured-cover-publish-restore" | "configured-publisher-status" => configured_cover(&a,&root,&args[0]),
            "cover-library-write" => cover_library_write(&a, &root),
            "source" => public_source::source(&a, &root),
            "cover-search" => online_cover::search(&a, &root),
            "cover-search-batch" => online_cover_batch::batch(&a, &root),
            "source-review" => public_source::review(&a, &root),
            "source-finalize" => public_source::finalize(&a,&root),
            "status" | "cancel" | "resume" | "restore" => control(&a, &root, &args[0]),
            // Q30：统一入口「入库 rekordbox」「音乐分类」两个页面的只读后端。
            "rbimport-plan" => q30::rbimport_plan(&args[1..], &root),
            "rbimport-db-plan" => q30::rbimport_db_plan(&args[1..], &root),
            "rbimport-gate" => q30::rbimport_gate(&args[1..], &root),
            "classify-evidence" => q30::classify_evidence(&args[1..], &root),
            _ => Err("unknown_guided_command".into()),
        }
    })();
    match r {
        Ok(v) => (v["exit_code"].as_i64().unwrap_or(0) as i32, v),
        Err(e) => (
            2,
            json!({"status":"rejected","error":e,"summary_text":format!("未执行成功：{e}。{}",crate::desktop::recovery(&e)["next_action"].as_str().unwrap_or("核对保存状态")),"recovery":crate::desktop::recovery(&e),"source_write":false,"rb_write":false}),
        ),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn only_an_empty_initial_metadata_record_is_treated_as_no_measurements(){
        let mut v=json!({"schema":"mixtape.health-scan-result.v1","status":"not_started","initial_metadata_only":true,"items":[],"audio_read_attempts":0,"fresh_scanner_batches":0});
        assert!(initial_unmeasured_cache(&v));v["items"]=json!([{"measurement":"must not be discarded"}]);assert!(!initial_unmeasured_cache(&v));v["items"]=json!([]);
        v["tools_sha256"]=json!("bound_evidence");assert!(!initial_unmeasured_cache(&v));v["tools_sha256"]=Value::Null;v["initial_metadata_only"]=json!(false);assert!(!initial_unmeasured_cache(&v));
    }
    #[test]
    fn cache_only_resume_keeps_original_cache_and_never_falls_back_to_decoder() {
        let root=std::env::temp_dir().join(format!("cache-resume-mode-{}",std::process::id()));fs::create_dir_all(&root).unwrap();
        let cache=root.join("original.json");save(&cache,&json!({"saved":"complete-cache"})).unwrap();
        let q=json!({"sources":["C:/owned/new-copy.mp3"],"cache_only":true,"cache":{"path":cache,"sha256":sha(&cache).unwrap()}});
        let next=scan_resume_options(&q,Some(Path::new("C:/owned/partial-result.json")),false).unwrap();
        assert_eq!(next.opt("--cache-only"),Some("yes"));
        assert_eq!(next.opt("--cache"),Some(cache.to_str().unwrap()));
        assert!(scan_resume_options(&q,None,true).is_err());
        fs::write(&cache,b"{\"saved\":\"changed\"}").unwrap();assert!(scan_resume_options(&q,None,false).is_err());
        fs::remove_file(cache).unwrap();fs::remove_dir(root).unwrap();
    }
    #[test]
    fn resumed_recovery_uses_original_bound_catalog_not_interim_catalog() {
        let mut request=json!({"catalog":"C:/owned/interim.json","catalog_sha256":"interimSHA","restore_catalog":"C:/owned/original.json","source_catalog":{"path":"C:/owned/original.json","sha256":"originalSHA"}});
        assert_eq!(recovery_catalog_reference(&request).unwrap(),(PathBuf::from("C:/owned/original.json"),"originalSHA".into()));
        request["source_catalog"]["path"]=json!("C:/other.json");assert!(recovery_catalog_reference(&request).is_err());
        request["source_catalog"]=Value::Null;assert!(recovery_catalog_reference(&request).is_err());
    }
    #[test]
    fn recovered_copy_cannot_resume_restore_or_cancel_as_an_execution() {
        let root=std::env::temp_dir().join(format!("recovery-guard-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();let dir=root.join("saved");fs::create_dir(&dir).unwrap();
        save(&dir.join("reopen-request.json"),&json!({})).unwrap();save(&dir.join("user-report.json"),&json!({"status":"recovered_new_copy"})).unwrap();
        let mut a=Args::default();a.0.insert("--run".into(),vec![dir.to_string_lossy().into_owned()]);
        for op in ["resume","restore","cancel"] {assert_eq!(control(&a,&root,op).unwrap_err(),"recovery_copy_read_only_status");}
        assert!(!dir.join("cancel.json").exists());assert_eq!(control(&a,&root,"status").unwrap_err(),"recovery_saved_report_binding");
    }
    #[test]
    fn public_review_rejects_reserved_text_before_role_serialization() {
        for review in [
            "",
            " PREVIEW_ONLY_NOT_AUTHORIZED ",
            "preview_only_not_authorized; role=source_image",
            "; ROLE=source_image",
        ] {
            let mut a = Args::default();
            a.0.insert("--review".into(), vec![review.into()]);
            a.0.insert("--role".into(), vec!["source_image".into()]);
            assert!(cover_review(&a).is_err());
        }
    }
    #[test]
    fn saved_queue_checks_every_remaining_and_completed_review() {
        let review = huaidj_identity_cover::review::ArtworkReview::new(
            "精确来源图，仅隔离关联",
            "front_reviewed",
        )
        .unwrap();
        let mut q = json!({"review":{"schema":"mixtape.artwork-review.v1","state":"reviewed","value":review},"tracks":[{"reviewed_identity":review.identity()},{"reviewed_identity":review.identity()}],"previous_updates":[{"reviewed_identity":review.identity()}]});
        assert_eq!(saved_queue_review(&q).unwrap().role(), "front_reviewed");
        q["tracks"][1]["reviewed_identity"] =
            json!("preview_only_not_authorized; role=source_image");
        assert!(saved_queue_review(&q).is_err());
        q["tracks"][1]["reviewed_identity"] = json!(review.identity());
        q["previous_updates"][0]["reviewed_identity"] = json!("; role=source_image");
        assert!(saved_queue_review(&q).is_err());
        q["previous_updates"][0]["reviewed_identity"] = json!(review.identity());
        q["review"]["state"] = json!("preview");
        assert!(saved_queue_review(&q).is_err());
    }
    #[test]
    fn structure_and_decoder_are_separate() {
        assert_eq!(classify(&json!({"status":"failed","error":{"detail":"shared MP3 audit found truncated frames, gaps or unparsed tail; decoder completion alone does not prove frame boundaries"}})).0,"mp3_structure_review");
        assert_eq!(classify(&json!({"status":"failed","error":{"detail":"full decode failed or reported decoder errors"}})).0,"decoder_error");
        assert_eq!(classify(&json!({})).0, "unknown");
    }
    #[test]
    fn repeat_sources_only() {
        assert!(Args::parse(&strings(&[
            "prepare",
            "--workdir",
            "C:\\a",
            "--workdir",
            "C:\\b"
        ]))
        .is_err());
        assert_eq!(
            Args::parse(&strings(&["prepare", "--source", "a", "--source", "b"]))
                .unwrap()
                .many("--source")
                .len(),
            2
        );
    }
}
/// Metadata-only configured path lookup for verified saved-library recovery.
/// This never opens the database or weakens the fresh-snapshot closed gate.
pub fn configured_library_location() -> Result<PathBuf> {
    huaidj_rekordbox_scope::configured::configured_database().map_err(|e|e.to_string())
}
