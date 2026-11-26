//! Owned metadata sessions; every reopened proposal is rederived by shared Rust.
use super::*;
use inv::organization_review::{self as core, Decision};
const NAME: &str = "organization-session.json";
const FILES: [&str; 4] = [
    "inventory.json",
    "payload.json",
    "decisions.json",
    "plan.json",
];
fn options(a: &Args, allowed: &[&str]) -> Result<()> {
    for k in a.0.keys() {
        require(
            k == "--workdir" || allowed.contains(&k.as_str()),
            "unexpected_organization_option",
        )?;
    }
    Ok(())
}
fn source_origin(s: &Loaded) -> Value {
    s.doc["origin"]
        .get("input_origin")
        .cloned()
        .unwrap_or_else(|| s.doc["origin"].clone())
}
fn put(dir: &Path, name: &str, v: &Value) -> Result<Value> {
    put_raw(
        dir,
        name,
        &serde_json::to_vec(v).map_err(|e| e.to_string())?,
    )
}
fn put_raw(dir: &Path, name: &str, raw: &[u8]) -> Result<Value> {
    let p = dir.join(name);
    require(raw.len() <= 32 * 1024 * 1024, "organization_document_limit")?;
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&p)
        .map_err(|e| e.to_string())?;
    f.write_all(&raw).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    Ok(json!({"sha256":sha(&p)?,"bytes":raw.len()}))
}
fn write_session(
    root: &Path,
    i: &inv::Inventory,
    kind: &str,
    payload: &Value,
    ds: &[Decision],
    origin: Value,
    catalog: Option<&[u8]>,
) -> Result<Value> {
    let plan = core::plan(i, kind, payload, ds)?;
    let dir = unique_dir(root, "organization")?;
    note(&dir, "保存只读曲库快照、偏好和核对方案；不打开原始音频")?;
    let mut pins = json!({});
    for (name, v) in [
        (
            FILES[0],
            serde_json::to_value(i).map_err(|e| e.to_string())?,
        ),
        (FILES[1], payload.clone()),
        (FILES[2], json!(ds)),
        (FILES[3], plan),
    ] {
        pins[name] = put(&dir, name, &v)?;
    }
    if let Some(raw) = catalog {
        require(
            json!(inv::hash(raw)) == i.source_assertions["catalog_sha256"],
            "organization_catalog_binding_changed",
        )?;
        pins["catalog.json"] = put_raw(&dir, "catalog.json", raw)?;
    }
    save(
        &dir.join(NAME),
        &json!({"schema":"mixtape.organization-session.v1","version":env!("CARGO_PKG_VERSION"),"session":dir,"owned_workdir":root,"kind":kind,"files":pins,"origin":origin,"source_write":false,"rb_write":false}),
    )?;
    view(&dir)
}
pub fn create(root: &Path, ip: &Path, kind: &str, payload: &Value, origin: Value) -> Result<Value> {
    create_scoped(root,ip,kind,payload,origin,None)
}
fn create_scoped(root: &Path, ip: &Path, kind: &str, payload: &Value, origin: Value, playlist:Option<&str>) -> Result<Value> {
    let pin = ReadOnlyFile::open(ip)?;
    let mut i = inventory(ip)?;
    let cat = ip.parent().ok_or("inventory_parent")?.join("catalog.json");
    let catalog = if i.source_assertions["catalog_sha256"].is_string() && cat.exists() {
        let cp = ReadOnlyFile::open(&cat)?;
        require(
            cp.fact()["sha256"] == i.source_assertions["catalog_sha256"],
            "organization_catalog_binding_changed",
        )?;
        let raw = cp.raw_limit(32 * 1024 * 1024)?;
        cp.check()?;
        Some(raw)
    } else {
        None
    };
    let mut o = origin;
    o["inventory_source"] = pin.fact();
    if let Some(id)=playlist {
        let choices=worklist::playlists(ip,&i)?;
        let raw=i.objects.iter().map(row).collect::<Vec<_>>();
        let selected=worklist::scope(&i,&choices,&raw,Some(id))?;
        if rows(&selected,"objects")?.is_empty() && kind=="preferences" {
            o["selected_worklist"]=selected;pin.check()?;
            let dir=unique_dir(root,"organization-empty")?;
            let inventory=put(&dir,"inventory.json",&empty_inventory(&o))?;
            save(&dir.join("organization-empty-session.json"),&json!({"schema":"mixtape.organization-empty-session.v1","session":dir,"owned_workdir":root,"inventory":inventory,"origin":o}))?;
            return empty_status(&dir);
        }
        i=inv::playlist_subset(&i,id)?;
        o["selected_worklist"]=selected;
    }
    pin.check()?;
    write_session(root, &i, kind, payload, &[], o, catalog.as_deref())
}

fn empty_inventory(origin:&Value)->Value {
    json!({"schema":"mixtape.empty-library-scope.v1","source_inventory":origin["inventory_source"],"playlist_id":origin["selected_worklist"]["playlist_id"],"objects":[],"placements":[],"can_write":false})
}
fn empty_status(dir:&Path)->Result<Value> {
    let v=read(&dir.join("organization-empty-session.json"))?;
    require(v["schema"]=="mixtape.organization-empty-session.v1" && v["session"]==json!(dir),"organization_empty_contract_changed")?;
    let (raw,physical)=metadata::pinned(&v["origin"]["inventory_source"])?;
    let source=inv::read_inventory(&serde_json::to_vec(&raw).map_err(|e|e.to_string())?)?;
    let id=text(&v["origin"]["selected_worklist"],"playlist_id")?;
    let choices=worklist::playlists(&physical,&source)?;
    let scope=worklist::scope(&source,&choices,&source.objects.iter().map(row).collect::<Vec<_>>(),Some(id))?;
    require(scope==v["origin"]["selected_worklist"] && rows(&scope,"objects")?.is_empty(),"organization_empty_scope_changed")?;
    let path=dir.join("inventory.json");let pin=ReadOnlyFile::open(&path)?;
    require(pin.fact()["sha256"]==v["inventory"]["sha256"],"organization_empty_inventory_changed")?;
    let selected:Value=serde_json::from_slice(&pin.raw_limit(32*1024*1024)?).map_err(|e|e.to_string())?;
    require(selected==empty_inventory(&v["origin"]),"organization_empty_source_changed")?;
    pin.check()?;
    Ok(json!({"schema":"mixtape.guided-user-report.v1","status":"empty_scope_completed","session":dir,"inventory":path,"objects":[],"pending":0,"origin":v["origin"],"worklist_scope":scope,"source_write":false,"rb_write":false,"audio_read_attempts":0,"summary_text":"当前歌单为空，没有需要整理的音乐。原曲库保持不变。"}))
}
pub(super) fn empty_control(a:&Args,root:&Path,op:&str)->Result<Value> {
    require(op=="status","organization_empty_read_only")?;
    let dir=a.path("--run")?;huaidj_audio_prepare::validate_owned_output(root,&dir)?;
    let v=empty_status(&dir)?;
    require(read(&dir.join("organization-empty-session.json"))?["owned_workdir"]==json!(root),"organization_empty_owner_changed")?;
    Ok(v)
}
pub fn preferences(a: &Args, root: &Path) -> Result<Value> {
    options(
        a,
        &["--inventory", "--profile", "--learn-stars", "--context", "--playlist-id"],
    )?;
    let profile = if let Some(p) = a.opt("--profile") {
        require(
            a.opt("--learn-stars").is_none() && a.opt("--context").is_none(),
            "choose_profile_or_inline_preferences",
        )?;
        read(Path::new(p))?
    } else {
        json!({"schema":"mixtape.library-assistant-request.v1","profile_source":"explicit_local_user_profile","preferred_genres":{},"use_context":a.opt("--context"),"derive_from_manual_stars":a.opt("--learn-stars")==Some("yes"),"min_manual_examples":3})
    };
    if let Some(s) = a.opt("--learn-stars") {
        require(matches!(s, "yes" | "no"), "learn_stars_yes_or_no")?;
    }
    create_scoped(
        root,
        &a.path("--inventory")?,
        "preferences",
        &profile,
        json!({"kind":"readonly_inventory_preferences"}),
        a.opt("--playlist-id"),
    )
}
struct Loaded {
    dir: PathBuf,
    doc: Value,
    i: inv::Inventory,
    payload: Value,
    ds: Vec<Decision>,
    plan: Value,
    cancelled: bool,
    catalog: Option<Vec<u8>>,
}
fn load(dir: &Path) -> Result<Loaded> {
    load_at(dir, false)
}
fn load_at(dir: &Path, relocated: bool) -> Result<Loaded> {
    let doc = read(&dir.join(NAME))?;
    require(
        doc["schema"] == "mixtape.organization-session.v1"
            && (relocated || doc["session"] == json!(dir))
            && doc["source_write"] == false
            && doc["rb_write"] == false,
        "organization_session_scope_or_schema",
    )?;
    let root = if relocated {
        dir.parent().ok_or("import_session_parent")?.to_path_buf()
    } else {
        PathBuf::from(text(&doc, "owned_workdir")?)
    };
    huaidj_audio_prepare::validate_owned_output(&root, dir)?;
    let has_catalog = doc["files"].get("catalog.json").is_some();
    require(
        doc["files"]
            .as_object()
            .is_some_and(|m| m.len() == FILES.len() + usize::from(has_catalog)),
        "organization_pins_required",
    )?;
    let mut names = FILES.to_vec();
    if has_catalog {
        names.push("catalog.json");
    }
    for name in names {
        let p = dir.join(name);
        huaidj_audio_prepare::validate_owned_output(&root, &p)?;
        let pin = ReadOnlyFile::open(&p)?;
        let fact = pin.fact();
        require(
            fact["sha256"] == doc["files"][name]["sha256"]
                && fact["bytes"].as_u64().or(fact["size"].as_u64())
                    == doc["files"][name]["bytes"].as_u64(),
            "organization_artifact_changed",
        )?;
        pin.check()?;
    }
    let i = inventory(&dir.join(FILES[0]))?;
    let payload = read(&dir.join(FILES[1]))?;
    let catalog = if has_catalog {
        let raw = ReadOnlyFile::open(&dir.join("catalog.json"))?.raw_limit(32 * 1024 * 1024)?;
        require(
            json!(inv::hash(&raw)) == i.source_assertions["catalog_sha256"],
            "organization_catalog_binding_changed",
        )?;
        Some(raw)
    } else {
        None
    };
    let ds: Vec<Decision> =
        serde_json::from_value(read(&dir.join(FILES[2]))?).map_err(|e| e.to_string())?;
    let plan = core::plan(&i, text(&doc, "kind")?, &payload, &ds)?;
    require(
        plan == read(&dir.join(FILES[3]))?,
        "organization_plan_derivation_changed",
    )?;
    let marker = dir.join("cancel.json");
    let cancelled = if marker.exists() {
        huaidj_audio_prepare::validate_owned_output(&root, &marker)?;
        require(
            read(&marker)? == json!({"cancel_requested":true}),
            "invalid_organization_cancel_marker",
        )?;
        true
    } else {
        false
    };
    Ok(Loaded {
        dir: dir.to_path_buf(),
        doc,
        i,
        payload,
        ds,
        plan,
        cancelled,
        catalog,
    })
}
fn report(s: &Loaded) -> Result<Value> {
    let mut v = s.plan.clone();
    v["schema"] = json!("mixtape.guided-user-report.v1");
    v["status"] = json!(if s.cancelled {
        "cancelled"
    } else if s.doc["kind"] == "playlist" {
        "migration_review"
    } else {
        "review"
    });
    v["session"] = json!(s.dir);
    v["session_sha256"] = json!(sha(&s.dir.join(NAME))?);
    v["inventory"] = json!(s.dir.join(FILES[0]));
    v["saved_profile"] = if s.doc["kind"] == "preferences" {
        json!(s.dir.join(FILES[1]))
    } else {
        Value::Null
    };
    v["matched"] = json!(rows(&s.plan, "objects")?
        .iter()
        .filter(|o| o["migration_state"] == "matched")
        .count());
    v["missing"] = json!(rows(&s.plan, "objects")?
        .iter()
        .filter(|o| o["migration_state"] == "missing")
        .count());
    v["ambiguous"] = json!(rows(&s.plan, "objects")?
        .iter()
        .filter(|o| o["migration_state"] == "ambiguous")
        .count());
    v["migration"] = if s.doc["kind"] == "playlist" {
        s.payload.clone()
    } else {
        Value::Null
    };
    v["origin"] = s.doc["origin"].clone();
    v["history_catalog_preserved"] = json!(s.catalog.is_some());
    v["summary_text"]=json!(format!("已保存{}条目，待核对{}。手工字段保留；建议接受后仅生成独立方案。歌单候选须明确选择，人工缺曲映射不冒称精确匹配。状态：{}。",rows(&s.plan,"objects")?.len(),s.plan["pending"],v["status"]));
    Ok(v)
}
fn view(dir: &Path) -> Result<Value> {
    report(&load(dir)?)
}
pub(super) fn preparation_snapshot(dir:&Path,expected:&str)->Result<Value>{
    let s=load(dir)?;
    require(sha(&dir.join(NAME))?==expected,"organization_session_revision_changed")?;
    require(!s.cancelled,"organization_cancelled_use_resume")?;
    let mut v=report(&s)?;v["kind"]=s.doc["kind"].clone();Ok(v)
}
fn expect_revision(a: &Args, s: &Loaded) -> Result<()> {
    require(
        sha(&s.dir.join(NAME))? == a.get("--session-sha")?,
        "organization_session_revision_changed",
    )
}
pub fn review(a: &Args, root: &Path) -> Result<Value> {
    options(
        a,
        &[
            "--run",
            "--session-sha",
            "--entry",
            "--decision",
            "--candidate",
            "--review",
        ],
    )?;
    let s = load(&a.path("--run")?)?;
    expect_revision(a, &s)?;
    require(!s.cancelled, "organization_cancelled_use_resume")?;
    let d = Decision {
        key: a.get("--entry")?.into(),
        action: a.get("--decision")?.into(),
        candidate: a.opt("--candidate").map(str::to_owned),
        reason: a.get("--review")?.into(),
    };
    let mut ds = s.ds.clone();
    ds.retain(|x| x.key != d.key);
    ds.push(d);
    // Validate before creating a new revision. Old decisions are retained in old session.
    core::plan(&s.i, text(&s.doc, "kind")?, &s.payload, &ds)?;
    write_session(
        root,
        &s.i,
        text(&s.doc, "kind")?,
        &s.payload,
        &ds,
        json!({"previous_session":s.dir,"previous_sha256":sha(&s.dir.join(NAME))?,"input_origin":source_origin(&s)}),
        s.catalog.as_deref(),
    )
}
pub fn export(a: &Args, root: &Path) -> Result<Value> {
    options(a, &["--run", "--session-sha"])?;
    let s = load(&a.path("--run")?)?;
    expect_revision(a, &s)?;
    require(!s.cancelled, "organization_cancelled_use_resume")?;
    let (csv, m3u) = core::export(&s.plan)?;
    let dir = unique_dir(root, "organization-export")?;
    use std::io::Write;
    for (name, bytes) in [
        ("review.csv", csv.as_bytes()),
        ("playlist.m3u8", m3u.as_bytes()),
    ] {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(name))
            .map_err(|e| e.to_string())?;
        f.write_all(bytes).map_err(|e| e.to_string())?;
    }
    put(&dir, "plan.json", &s.plan)?;
    // An ordinary-file bundle is independently reopenable under its own workdir.
    let mut recovered = write_session(
        &dir,
        &s.i,
        text(&s.doc, "kind")?,
        &s.payload,
        &s.ds,
        json!({"exported_from":s.dir,"session_sha256":sha(&s.dir.join(NAME))?,"input_origin":source_origin(&s)}),
        s.catalog.as_deref(),
    )?;
    let mut files = vec![];
    for name in ["plan.json", "review.csv", "playlist.m3u8"] {
        files.push(json!({"path":dir.join(name),"sha256":sha(&dir.join(name))?}));
    }
    recovered["export"] = json!({"directory":dir,"files":files,"unresolved_entries":s.plan["actionable"].as_array().map(Vec::len),"partial_reference_playlist":s.plan["actionable"].as_array().is_some_and(|v|!v.is_empty()),"audio_included":false,"full_order_in_manifest":true});
    recovered["summary_text"]=json!("已导出完整原始字段、逐项核对 JSON/CSV 和引用 M3U；未解决或排除位置在注释和清单中保留。音频不包含在引用列表中；可通过原有准备/SET 复制流程生成音频包。");
    save(&dir.join("export-receipt.json"), &recovered)?;
    Ok(recovered)
}
pub fn prepare_selected(a: &Args, root: &Path) -> Result<Value> {
    options(a, &["--run", "--session-sha", "--track-id", "--preset"])?;
    let s = load(&a.path("--run")?)?;
    expect_revision(a, &s)?;
    require(!s.cancelled, "organization_cancelled_use_resume")?;
    let requested = a.many("--track-id");
    let wanted: BTreeSet<_> = requested.iter().collect();
    require(
        !wanted.is_empty() && wanted.len() == requested.len(),
        "select_unique_saved_review_keys",
    )?;
    let selected: Vec<_> = rows(&s.plan, "objects")?
        .iter()
        .filter(|o| {
            o["review_key"]
                .as_str()
                .is_some_and(|k| wanted.iter().any(|x| x.as_str() == k))
        })
        .collect();
    require(selected.len() == wanted.len(), "saved_review_key_missing")?;
    let mut q = Args::default();
    q.0.insert(
        "--inventory".into(),
        vec![s.dir.join("inventory.json").to_string_lossy().into_owned()],
    );
    q.0.insert(
        "--preset".into(),
        vec![a.opt("--preset").unwrap_or("Original").into()],
    );
    let mut refs = vec![];
    for r in &selected {
        if s.doc["kind"] == "playlist" {
            require(
                r["resolved_object_ref"].is_string(),
                "saved_playlist_entry_unresolved_or_excluded",
            )?;
        }
        refs.push(text(r, "object_ref")?.to_owned());
    }
    q.0.insert("--track-id".into(), refs);
    let mut v = super::prepare(&q, root)?;
    let binding = json!({"source_session":s.dir,"source_session_sha256":sha(&s.dir.join(NAME))?,"kind":s.doc["kind"],"ordered_reviewed_rows":selected,"suggestion_overlay_applied_to_audio":false,"formal_write":false});
    let dir = Path::new(text(&v, "preview")?);
    put(dir, "organization-selection.json", &binding)?;
    v["organization_selection"] = binding;
    v["summary_text"]=json!("已按保存的输入顺序选择明确身份生成准备预览，重复位置保留；尚未转换。人工映射及原请求可核对，偏好 overlay 不自动写音频或人工字段。");
    Ok(v)
}
pub fn import(a: &Args, root: &Path) -> Result<Value> {
    options(a, &["--input", "--session-sha"])?;
    let s = load_at(&a.path("--input")?, true)?;
    expect_revision(a, &s)?;
    write_session(
        root,
        &s.i,
        text(&s.doc, "kind")?,
        &s.payload,
        &s.ds,
        json!({"imported_from":s.dir,"original_declared_session":s.doc["session"],"previous_sha256":sha(&s.dir.join(NAME))?,"cancelled_before_import":s.cancelled,"input_origin":source_origin(&s)}),
        s.catalog.as_deref(),
    )
}
pub fn control(a: &Args, root: &Path, op: &str) -> Result<Value> {
    options(a, &["--run"])?;
    let s = load(&a.path("--run")?)?;
    match op {
        "status" => report(&s),
        "cancel" => {
            require(
                s.doc["owned_workdir"] == json!(root),
                "cancel_requires_original_owned_workdir",
            )?;
            if !s.cancelled {
                save(
                    &s.dir.join("cancel.json"),
                    &json!({"cancel_requested":true}),
                )?;
            }
            view(&s.dir)
        }
        "resume" => write_session(
            root,
            &s.i,
            text(&s.doc, "kind")?,
            &s.payload,
            &s.ds,
            json!({"recovered_from":s.dir,"previous_sha256":sha(&s.dir.join(NAME))?,"cancelled_before_recovery":s.cancelled,"input_origin":source_origin(&s)}),
            s.catalog.as_deref(),
        ),
        _ => Err("organization_status_cancel_resume_only".into()),
    }
}
