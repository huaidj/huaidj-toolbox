// SPDX-License-Identifier: GPL-3.0-or-later
//! Q30 只读后端：统一入口「入库 rekordbox」与「音乐分类」两个页面的真实动作。
//!
//! 用户 2026-10-14 指令：两个入口做成真功能，**决策权在用户、写库仍受门控**。
//! 本模块因此只做三类事：
//!   * `rbimport-plan`：对选定的导入集跑 `library import-set plan`（只读），
//!     连带产出 M7 只读复用预判（`basis=read_only_precheck`）与逐歌单计数；
//!   * `rbimport-db-plan`：用同一份 `import-manifest.json` 组装 rekordbox 直写请求，
//!     跑 `library database import-plan`（只读：`immutable=1&mode=ro`），给出
//!     将插入的曲目行/歌单行/成员行/封面三尺寸与抽样；
//!   * `rbimport-gate` / `classify-evidence`：写库前的只读红绿灯（D24 单写者锁语义）
//!    与联网证据采集（如实记录每个来源的状态，被防护挡住就是挡住）。
//!
//! 边界：不打开写库开关（`IMPORT_PUBLICATION_ENABLED` 保持 false，本模块不引用它）；
//! 不写曲库、不改音频；只写 (a) 本次任务目录（`--workdir` 内）与
//! (b) 导入集根目录内的一个核对子目录（`library import-set plan` 的既定行为，
//! 里面只有 `plan.json` 与 `reuse-precheck.json` 两个可复核文档）。
use huaidj_audio_prepare::ReadOnlyFile;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

const MANIFEST_SCHEMA: &str = "huaidj.rekordbox-import-manifest.v1";
const IMPORT_SET_REQUEST_SCHEMA: &str = "mixtape.import-set-request.v1";
const IMPORT_REQUEST_SCHEMA: &str = "mixtape.rekordbox-import-request.v1";
const MAX_DOCUMENT: u64 = 32 * 1024 * 1024;
/// 与 `crates/style-classifier` 的固定 pin 一致：ffmpeg 用于封面三尺寸渲染，
/// ffprobe 用于非 WAV 的实测（WAV 走原生 RIFF 解析）。
const FFMPEG_SHA: &str = "05f4251bce9293c2ab492cb17ca7724a0ffd0d06c881ba2ee83b82a89c2fc740";
const FFPROBE_SHA: &str = "51e0780cd881f83749b029ed716cbb841c2eac6289f418050f2f2961b158896b";
/// 封面三尺寸渲染需要的源图就是 prepare 流程留存的原图（`cover-sources/<sha>.<ext>`）。
const COVER_SOURCES_DIR: &str = "cover-sources";

// ---------------------------------------------------------------------------
// 参数
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Flags(BTreeMap<String, Vec<String>>);
#[allow(dead_code)] // `many`/`yes` 供后续只读参数与测试使用。
impl Flags {
    /// 只接受 `--key value` 与裸 `--json`；未知形状直接拒绝（上层已做白名单）。
    fn parse(args: &[String]) -> Result<Self> {
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut at = 0usize;
        while at < args.len() {
            let key = &args[at];
            if key == "--json" {
                at += 1;
                continue;
            }
            if !key.starts_with("--") {
                return Err(format!("invalid_option:{key}"));
            }
            let value = args
                .get(at + 1)
                .ok_or_else(|| format!("missing_value_for:{key}"))?;
            out.entry(key.clone()).or_default().push(value.clone());
            at += 2;
        }
        Ok(Self(out))
    }
    fn opt(&self, k: &str) -> Option<&str> {
        self.0.get(k).and_then(|v| v.first()).map(String::as_str)
    }
    fn get(&self, k: &str) -> Result<&str> {
        self.opt(k).ok_or_else(|| format!("missing:{k}"))
    }
    fn many(&self, k: &str) -> Vec<String> {
        self.0.get(k).cloned().unwrap_or_default()
    }
    fn yes(&self, k: &str) -> bool {
        matches!(self.opt(k), Some("yes" | "true" | "1"))
    }
}

fn require(ok: bool, code: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(code.into())
    }
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(|| format!("missing:{k}"))
}
fn read_json(path: &Path) -> Result<Value> {
    let pin = ReadOnlyFile::open(path).map_err(|e| e.to_string())?;
    let value = serde_json::from_slice(&pin.raw_limit(MAX_DOCUMENT)?).map_err(|e| e.to_string())?;
    pin.check().map_err(|e| e.to_string())?;
    Ok(value)
}
fn sha(path: &Path) -> Result<String> {
    huaidj_batch_workflow::file_hash(path)
}
fn note(root: &Path, message: &str) {
    eprintln!("@session|{}|{}", root.display(), message);
}
/// 导入集根目录里的核对子目录：第一个不存在的 `plan-N`（后端要求全新目录）。
fn free_plan_dir(root: &Path) -> Result<PathBuf> {
    for n in 1..=99u32 {
        let candidate = root.join(format!("plan-{n}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err("import_set_plan_dir_collision_limit".into())
}
/// 任务目录里的全新目录名：只挑名字，不创建（`import-plan` 要求 output 不存在）。
fn free_dir(root: &Path, prefix: &str) -> Result<PathBuf> {
    for n in 0..=99u32 {
        let candidate = root.join(format!("{prefix}-{n}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err("import_task_dir_collision_limit".into())
}
/// rekordbox 歌单显示名：清单里 `Downtempo-97` / `中文-47` 的写法把分隔符写成
/// 短横线；受控试写的既定目标名是 `Downtempo 97` / `中文 47`（运行手册 §S5/S6）。
/// 规则有限、可复核：只有「`-<数字>` 结尾」才把那个短横线换成空格，其余原样。
fn playlist_display_name(manifest_name: &str) -> String {
    if let Some((base, tail)) = manifest_name.rsplit_once('-') {
        if !base.is_empty() && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
            return format!("{base} {tail}");
        }
    }
    manifest_name.to_string()
}
fn plain_reason(code: &str) -> String {
    match code {
        "rekordbox_running_current_state_unknown" | "rekordbox_main_app_running" => {
            "rekordbox 正在运行，这次没有读取曲库。请先完全退出 rekordbox（含后台图标）再试。"
                .into()
        }
        "import_publication_policy_off" => "本版本写库开关是关的：可以核对，但不会写入。".into(),
        _ => format!("没有完成：{code}。已有结果保留。"),
    }
}

// ---------------------------------------------------------------------------
// manifest 读取（只读；导入集的唯一事实来源）
// ---------------------------------------------------------------------------

struct ManifestPlaylist {
    name: String,
    source_run: PathBuf,
    items: Vec<Value>,
}

fn load_manifest(manifest_root: &Path) -> Result<(PathBuf, String, Value, Vec<ManifestPlaylist>)> {
    require(
        manifest_root.is_absolute(),
        "import_set_manifest_root_absolute",
    )?;
    require(manifest_root.is_dir(), "import_set_manifest_root_missing")?;
    huaidj_identity_cover::source_index::no_links(manifest_root).map_err(|e| e.to_string())?;
    let path = manifest_root.join("import-manifest.json");
    let pin = ReadOnlyFile::open(&path).map_err(|_| {
        "这个文件夹里没有 import-manifest.json：请选择『已准备好的导入集』那一层文件夹（里面能看到 import-manifest.json 和歌单文件夹）。".to_string()
    })?;
    let sha256 = pin.fact()["sha256"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let document: Value = serde_json::from_slice(&pin.raw_limit(MAX_DOCUMENT)?)
        .map_err(|_| "import-manifest.json 读不出内容，请重新生成导入集。".to_string())?;
    require(
        text(&document, "schema")? == MANIFEST_SCHEMA,
        "import_manifest_schema",
    )?;
    let mut playlists = vec![];
    for entry in document["playlists"]
        .as_array()
        .ok_or("import_manifest_playlists")?
    {
        let name = text(entry, "name")?.to_string();
        let source_run = PathBuf::from(text(entry, "source_run")?);
        let items = entry["items"].as_array().cloned().unwrap_or_default();
        require(!items.is_empty(), "import_manifest_playlist_empty")?;
        playlists.push(ManifestPlaylist {
            name,
            source_run,
            items,
        });
    }
    require(!playlists.is_empty(), "import_manifest_no_playlists")?;
    pin.check().map_err(|e| e.to_string())?;
    Ok((path, sha256, document, playlists))
}

/// 每条 import-set 请求都要绑定来源批次的 `batch-result.json`。
/// 清单里的 `source_run` 可能指向批次根目录（其中包含 `prepare-*/prepared/`），
/// 也可能直接指向 `prepared`；这里按可复核的三条规则定位，全部只读：
///   1. `<source_run>/batch-result.json`；
///   2. 用清单条目自己记录的来源文件路径里的 `prepare-*/prepared` 段重建；
///   3. 只扫 `<source_run>` 下面的一层 `prepare-*`，唯一命中才采用（多个则请人工确认）。
fn batch_result(source_run: &Path, items: &[Value]) -> Result<(PathBuf, String)> {
    let direct = source_run.join("batch-result.json");
    if direct.is_file() {
        return Ok((direct.clone(), sha(&direct)?));
    }
    if let Some(source) = items.first().and_then(|item| item["source"].as_str()) {
        let parts = source
            .split(['\\', '/'])
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>();
        if let Some(index) = parts.iter().position(|part| part.starts_with("prepare-")) {
            if parts.len() > index + 1 && parts[index + 1] == "prepared" {
                let mut candidate = PathBuf::from(parts[0]);
                for part in &parts[1..=index + 1] {
                    candidate.push(part);
                }
                candidate.push("batch-result.json");
                if candidate.is_file() {
                    return Ok((candidate.clone(), sha(&candidate)?));
                }
            }
        }
    }
    let mut found = vec![];
    if let Ok(entries) = fs::read_dir(source_run) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("prepare-") {
                continue;
            }
            let candidate = entry.path().join("prepared").join("batch-result.json");
            if candidate.is_file() {
                found.push(candidate);
            }
        }
    }
    match found.len() {
        0 => Err("import_set_batch_result_missing".into()),
        1 => Ok((found[0].clone(), sha(&found[0])?)),
        _ => Err("import_set_source_run_ambiguous".into()),
    }
}

// ---------------------------------------------------------------------------
// rbimport-plan：只读核对（import-set plan + M7 预判）+ 逐条抽样
// ---------------------------------------------------------------------------

pub fn rbimport_plan(args: &[String], root: &Path) -> Result<Value> {
    let flags = Flags::parse(args)?;
    let manifest_root = PathBuf::from(flags.get("--manifest-root")?);
    note(
        root,
        "正在核对导入集：只读检查文件与封面，不改音乐、不改曲库。",
    );
    let (manifest_path, manifest_sha, _document, playlists) = load_manifest(&manifest_root)?;
    let mut requested = vec![];
    for playlist in &playlists {
        let (result_path, result_sha) = batch_result(&playlist.source_run, &playlist.items)?;
        // 请求里的 source_run 必须正好是含 `batch-result.json` 的那一层。
        let run_dir = result_path
            .parent()
            .ok_or("import_set_batch_result_missing")?
            .to_path_buf();
        requested.push(json!({
            "name": playlist.name,
            "source_run": run_dir,
            "result_sha256": result_sha,
        }));
    }
    let request = json!({
        "schema": IMPORT_SET_REQUEST_SCHEMA,
        "manifest_root": manifest_root,
        "playlists": requested,
    });
    let request_path = root.join("import-set-request.json");
    huaidj_batch_workflow::save(&request_path, &request)?;
    let request_sha = sha(&request_path)?;
    let plan_dir = free_plan_dir(&manifest_root)?;
    note(
        root,
        &format!(
            "核对记录会写进导入集文件夹：{}（只有两个 JSON，不动音乐文件）。",
            plan_dir.display()
        ),
    );
    let (code, outcome) = huaidj_library_organize::cli(&[
        "library".into(),
        "import-set".into(),
        "plan".into(),
        request_path.to_string_lossy().into_owned(),
        request_sha.clone(),
        plan_dir.to_string_lossy().into_owned(),
        "--json".into(),
    ]);
    if code != 0 {
        return Err(format!(
            "import_set_plan_rejected:{}",
            outcome["error"].as_str().unwrap_or("未完成")
        ));
    }
    let precheck_path = plan_dir.join("reuse-precheck.json");
    let precheck = read_json(&precheck_path)?;
    let plan_document = read_json(&plan_dir.join("plan.json"))?;
    // 逐条抽样：用预判的逐条 state（new/reuse/…）对上计划里该条的目标文件与封面状态。
    let mut per_item_state: BTreeMap<(String, u64), String> = BTreeMap::new();
    for entry in precheck["playlists"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let name = entry["name"].as_str().unwrap_or_default().to_string();
        for row in entry["items"].as_array().cloned().unwrap_or_default() {
            if let Some(ordinal) = row["ordinal"].as_u64() {
                per_item_state.insert(
                    (name.clone(), ordinal),
                    row["state"].as_str().unwrap_or_default().to_string(),
                );
            }
        }
    }
    let mut samples = vec![];
    let mut cover_states: BTreeMap<String, u64> = BTreeMap::new();
    for entry in plan_document["playlists"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let name = entry["name"].as_str().unwrap_or_default().to_string();
        for (index, item) in entry["items"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            let cover = item["cover"]["state"].as_str().unwrap_or("unknown");
            *cover_states.entry(cover.to_string()).or_insert(0) += 1;
            if index >= 3 {
                continue;
            }
            let ordinal = item["ordinal"].as_u64().unwrap_or(index as u64);
            let target = item["target"].as_str().unwrap_or_default();
            samples.push(json!({
                "playlist": name,
                "ordinal": ordinal,
                "name": Path::new(target).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                "state": per_item_state.get(&(name.clone(), ordinal)).cloned().unwrap_or_else(|| "unknown".into()),
                "cover": cover,
            }));
        }
    }
    let per_playlist = precheck["playlists"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|entry| {
            json!({
                "name": entry["name"],
                "counts": entry["counts"],
                "target_dir": entry["target_dir"],
            })
        })
        .collect::<Vec<_>>();
    let playlists_view = plan_document["playlists"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|entry| {
            json!({
                "name": entry["name"],
                "count": entry["count"],
                "target_dir": entry["target_dir"],
                "rekordbox_name": playlist_display_name(entry["name"].as_str().unwrap_or_default()),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "schema": "mixtape.rbimport-plan.v1",
        "status": "planned",
        "exit_code": 0,
        "manifest_root": manifest_root,
        "manifest": {"path": manifest_path, "sha256": manifest_sha},
        "playlists": playlists_view,
        "reuse_precheck": {
            "basis": precheck["basis"],
            "note": precheck["note"],
            "document": precheck_path,
            "document_sha256": sha(&precheck_path)?,
            "new": precheck["new"],
            "reuse": precheck["reuse"],
            "reuse_exact": precheck["reuse_exact"],
            "reuse_embed_pending": precheck["reuse_embed_pending"],
            "conflict": precheck["conflict"],
            "playlists": per_playlist,
        },
        "plan": {
            "dir": plan_dir,
            "document": plan_dir.join("plan.json"),
            "document_sha256": sha(&plan_dir.join("plan.json"))?,
            "item_count": plan_document["item_count"],
            "cover_embeds_planned": plan_document["cover_embeds_planned"],
            "cover_states": cover_states,
        },
        "samples": samples,
        "request": {"path": request_path, "sha256": request_sha},
        "media_read": true,
        "media_decode": false,
        "copy_started": false,
        "source_write": false,
        "rb_write": false,
        "library_write": false,
        "summary_text": format!(
            "只读核对完成：{} 个歌单、{} 条；新建 {}、复用 {}（其中待补封面 {}）、冲突 {}。",
            playlists_view.len(),
            plan_document["item_count"].as_u64().unwrap_or(0),
            precheck["new"].as_u64().unwrap_or(0),
            precheck["reuse"].as_u64().unwrap_or(0),
            precheck["reuse_embed_pending"].as_u64().unwrap_or(0),
            precheck["conflict"].as_u64().unwrap_or(0),
        ),
    }))
}

// ---------------------------------------------------------------------------
// rbimport-db-plan：写入前逐行的只读预览（rekordbox 直写计划）
// ---------------------------------------------------------------------------

fn runtime_tool(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let candidate = exe.parent()?.join("tools").join("scan").join(name);
    candidate.is_file().then_some(candidate)
}
/// 留存原图的定位规则（可复核）：`<音频目录>/cover-sources/<sha>.<ext>`，
/// 与 `cover-check.json` 的 `local_artwork.retained.sha256` 逐字节对上才采用。
fn retained_artwork(item: &Value) -> Option<(PathBuf, String)> {
    let document = item["cover_document"].as_str()?;
    let check = read_json(Path::new(document)).ok()?;
    let retained = &check["local_artwork"]["retained"];
    let expected = retained["sha256"].as_str()?;
    let mime = retained["mime"].as_str().unwrap_or("");
    let extension = if mime.contains("png") {
        "png"
    } else if mime.contains("jpeg") || mime.contains("jpg") {
        "jpg"
    } else if mime.contains("webp") {
        "webp"
    } else {
        return None;
    };
    let audio = PathBuf::from(item["source"].as_str()?);
    let directory = audio.parent()?.join(COVER_SOURCES_DIR);
    let candidate = directory.join(format!("{expected}.{extension}"));
    if !candidate.is_file() {
        return None;
    }
    let observed = sha(&candidate).ok()?;
    (observed == expected.to_lowercase()).then(|| (candidate, observed))
}

pub fn rbimport_db_plan(args: &[String], root: &Path) -> Result<Value> {
    let flags = Flags::parse(args)?;
    let manifest_root = PathBuf::from(flags.get("--manifest-root")?);
    let playlist_name = flags.get("--playlist")?.to_string();
    let display_name = flags
        .opt("--playlist-name")
        .map(str::to_owned)
        .unwrap_or_else(|| playlist_display_name(&playlist_name));
    let (_, manifest_sha, _, playlists) = load_manifest(&manifest_root)?;
    let playlist = playlists
        .iter()
        .find(|p| p.name == playlist_name)
        .ok_or("import_manifest_playlist_missing")?;
    let database = huaidj_rekordbox_scope::configured::configured_database().map_err(|_| {
        "还没找到你的曲库位置，请先在 rekordbox 里打开一次，再回来检测。".to_string()
    })?;
    let database_sha = sha(&database)?;
    let ffprobe = runtime_tool("ffprobe.exe");
    let ffmpeg = runtime_tool("ffmpeg.exe");
    let mut tracks = vec![];
    let mut artwork_tracks = 0u32;
    let mut missing_tools: Vec<&'static str> = vec![];
    for item in &playlist.items {
        let facts = &item["facts"];
        let target = PathBuf::from(text(item, "target")?);
        let audio_sha = text(item, "sha256")?;
        let format = facts["format_name"].as_str().unwrap_or_default();
        let file_type = match format {
            "wav" => 11,
            "mp3" => 1,
            "flac" => 5,
            "m4a" | "mp4" => 3,
            _ => return Err(format!("import_unsupported_audio_format:{format}")),
        };
        if file_type != 11 && ffprobe.is_none() && !missing_tools.contains(&"ffprobe") {
            missing_tools.push("ffprobe");
        }
        let mut track = json!({
            "ordinal": item["ordinal"],
            "audio": target,
            "audio_sha256": audio_sha,
            "sample_rate": facts["sample_rate"],
            "duration_ms": (facts["duration_s"].as_f64().unwrap_or(0.0) * 1000.0).round() as u64,
            "file_type": file_type,
        });
        for key in ["title", "artist", "album", "genre"] {
            if facts[key].is_string() {
                track[key] = facts[key].clone();
            }
        }
        if let Some(bits) = facts["bits"].as_u64().filter(|b| *b > 0) {
            track["bit_depth"] = json!(bits);
        }
        if item["cover_state"] == json!("retained_only_missing_embedded") {
            match retained_artwork(item) {
                Some((path, artwork_sha)) => {
                    if ffmpeg.is_none() {
                        missing_tools.push("ffmpeg");
                    } else {
                        artwork_tracks += 1;
                        track["artwork"] = json!(path);
                        track["artwork_sha256"] = json!(artwork_sha);
                    }
                }
                None => {
                    return Err(format!(
                        "import_artwork_source_missing:{}",
                        target.to_string_lossy()
                    ))
                }
            }
        }
        tracks.push(track);
    }
    require(!tracks.is_empty(), "import_manifest_playlist_empty")?;
    if !missing_tools.is_empty() {
        return Ok(json!({
            "schema": "mixtape.rbimport-db-plan.v1",
            "status": "audio_tools_missing",
            "exit_code": 0,
            "playlist": playlist_name,
            "rekordbox_name": display_name,
            "missing_tools": missing_tools,
            "summary_text": "工具包里缺少音频检测组件，这次只做了文件级核对；把整套 坏DJ工具箱 解压完整后再试写库预览。",
            "rb_write": false,
            "library_write": false,
        }));
    }
    let mut tools = serde_json::Map::new();
    if let Some(probe) = &ffprobe {
        tools.insert("ffprobe".into(), json!(probe));
        tools.insert("ffprobe_sha256".into(), json!(FFPROBE_SHA));
    }
    if let Some(renderer) = &ffmpeg {
        tools.insert("ffmpeg".into(), json!(renderer));
        tools.insert("ffmpeg_sha256".into(), json!(FFMPEG_SHA));
    }
    let output = free_dir(root, "rekordbox-rows")?;
    let request = json!({
        "schema": IMPORT_REQUEST_SCHEMA,
        "owned_workdir": root,
        "output": output,
        "database": database,
        "database_sha256": database_sha,
        "playlist_name": display_name,
        "existing_entry_policy": "reuse_in_playlist",
        "tracks": tracks,
        "tools": if tools.is_empty() { Value::Null } else { Value::Object(tools) },
    });
    // tools 为空时上面写的是 null；契约里 tools 是可选字段，null 会被拒绝，
    // 因此这里直接移除该键。
    let mut request = request;
    if request["tools"].is_null() {
        request.as_object_mut().map(|map| map.remove("tools"));
    }
    let request_path = root.join("rekordbox-rows-request.json");
    huaidj_batch_workflow::save(&request_path, &request)?;
    let request_sha = sha(&request_path)?;
    note(
        root,
        &format!("正在只读核对将写入 rekordbox 的行：{playlist_name}（读取曲库文件，但不改动）。"),
    );
    let (code, value) = huaidj_rekordbox_scope::cli(&[
        "library".into(),
        "database".into(),
        "import-plan".into(),
        request_path.to_string_lossy().into_owned(),
        request_sha.clone(),
        "--json".into(),
    ]);
    if code != 0 {
        let error = value["error"].as_str().unwrap_or("未完成").to_string();
        return Ok(json!({
            "schema": "mixtape.rbimport-db-plan.v1",
            "status": "refused",
            "exit_code": 0,
            "playlist": playlist_name,
            "rekordbox_name": display_name,
            "error": error,
            "reason_text": plain_reason(&error),
            "manifest_sha256": manifest_sha,
            "artwork_tracks": artwork_tracks,
            "rb_write": false,
            "library_write": false,
        }));
    }
    let counts = value["counts"].clone();
    let mut samples = vec![];
    for track in value["tracks"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .take(5)
    {
        let entry = &track["entry"];
        samples.push(json!({
            "ordinal": track["ordinal"],
            "title": track["title"],
            "artist": track["artist"]["row"]["Name"],
            "artist_reused": !track["artist"]["created"].as_bool().unwrap_or(false),
            "album": track["album"]["row"]["Name"],
            "mode": entry["mode"],
            "content_id": entry["content_id"].as_str().or_else(|| track["content_row"]["ID"].as_str()),
            "basis": entry["basis"],
            "image_path": track["content_row"]["ImagePath"],
            "artwork": track["artwork"].is_object(),
        }));
    }
    let reuse_rows = value["tracks"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|t| t["entry"]["mode"] == json!("reuse"))
        .count();
    Ok(json!({
        "schema": "mixtape.rbimport-db-plan.v1",
        "status": "planned",
        "exit_code": 0,
        "playlist": playlist_name,
        "rekordbox_name": display_name,
        "manifest_sha256": manifest_sha,
        "database": database,
        "database_sha256": database_sha,
        "counts": counts,
        "created_named_rows": value["created_named_rows"],
        "reuse_rows": reuse_rows,
        "artwork_tracks": artwork_tracks,
        "artwork_files": artwork_tracks * 3,
        "holds": value["holds"],
        "warnings": value["warnings"],
        "samples": samples,
        "plan_document": output.join("import-plan.json"),
        "plan_sha256": sha(&output.join("import-plan.json")).ok(),
        "request": {"path": request_path, "sha256": request_sha},
        "mode": value["mode"],
        "rb_write": false,
        "production_write": false,
        "library_write": false,
        "summary_text": format!(
            "写入预览（只读）：将新建曲目行 {}、复用 {}、歌单行 1、歌单成员行 {}、封面 {} 张。",
            counts["content_created"].as_u64().unwrap_or(0),
            counts["content_reused"].as_u64().unwrap_or(0),
            counts["placement"].as_u64().unwrap_or(0),
            artwork_tracks * 3,
        ),
    }))
}

// ---------------------------------------------------------------------------
// rbimport-gate：写库前的只读红绿灯（D24 单写者锁语义 + 关闭状态如实呈现）
// ---------------------------------------------------------------------------

/// 库目录里的写锁：只读观察；遇到独占句柄（真并发写者）如实标红，
/// 陈旧锁按 D24 语义「可接管但必须留证」——本工具不会自己去删。
fn writer_lock_rows(library: &Path) -> Vec<Value> {
    let mut rows = vec![];
    let names = [
        "huaidj-cover-writer.lock",
        "mixtape-cover-writer.lock",
        "huaidj-artwork-writer.lock",
        "mixtape-artwork-writer.lock",
        "master.db.huaidj-writer.lock",
        "master.db.mixtape-writer.lock",
    ];
    for name in names {
        let path = library.join(name);
        if !path.exists() {
            continue;
        }
        let raw = match fs::read(&path) {
            Ok(raw) => raw,
            Err(_) => {
                rows.push(json!({"path": path, "kind": "live_holder",
                    "text": "有写库任务正在使用曲库（写锁在被独占持有）；本工具只看不动。"}));
                continue;
            }
        };
        let verdict = huaidj_rekordbox_scope::writer_lock::classify(
            &raw,
            &huaidj_rekordbox_scope::writer_lock::host_name(),
        );
        let text = match verdict.kind() {
            "owner_alive" => "有一个正在运行的写库任务占着曲库；等它结束后再试。",
            "foreign_host" => "写锁记录来自另一台电脑，本机无法证明它已结束；需要人工确认。",
            "owner_unverifiable" => "写锁的主人无法确认（记录损坏或进程查不到）；保守起见先不写。",
            "stale_owner" => {
                "发现上次遗留的写锁（主人已不在）；受控写流程会先留证再接管，不会静默删除。"
            }
            _ => "发现无法识别的写锁文件；受控写流程会先留证再处理。",
        };
        rows.push(json!({"path": path, "kind": verdict.kind(), "text": text}));
    }
    rows
}
#[cfg(windows)]
fn exclusively_occupied(path: &Path) -> Option<bool> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            attributes: *mut std::ffi::c_void,
            disposition: u32,
            flags: u32,
            template: *mut std::ffi::c_void,
        ) -> *mut std::ffi::c_void;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        fn GetLastError() -> u32;
    }
    const GENERIC_READ: u32 = 0x8000_0000;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const INVALID: isize = -1;
    let name = path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ,
            0,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if handle as isize == INVALID {
        return match unsafe { GetLastError() } {
            32 | 33 => Some(true),
            _ => None,
        };
    }
    unsafe { CloseHandle(handle) };
    Some(false)
}
#[cfg(not(windows))]
fn exclusively_occupied(_: &Path) -> Option<bool> {
    None
}
fn sidecar_names(database: &Path) -> Vec<Value> {
    let mut rows = vec![];
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = database.as_os_str().to_os_string();
        name.push(suffix);
        let path = PathBuf::from(name);
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if !metadata.is_file() || metadata.len() == 0 {
            continue;
        }
        rows.push(json!({"path": path, "bytes": metadata.len()}));
    }
    rows
}

pub fn rbimport_gate(args: &[String], root: &Path) -> Result<Value> {
    let _ = Flags::parse(args)?;
    let _ = root;
    let mut checks = vec![];
    let process_state = huaidj_rekordbox_scope::closed::classify()
        .map(|state| state.as_str().to_owned())
        .unwrap_or_else(|_| "unknown".into());
    let process_text = match process_state.as_str() {
        "closed" => "rekordbox 没有在运行",
        "agent_only" => "rekordbox 的后台服务在运行（主程序没开）",
        "main_app_running" => "rekordbox 正在运行",
        _ => "没能确认 rekordbox 是否在运行",
    };
    checks.push(json!({"label": "rekordbox", "value": process_text, "state": process_state}));
    let database = huaidj_rekordbox_scope::configured::configured_database();
    let mut occupied = None;
    let mut sidecars = vec![];
    let mut locks = vec![];
    match &database {
        Ok(path) => {
            checks.push(json!({"label": "曲库位置", "value": "已找到", "state": "found"}));
            occupied = exclusively_occupied(path);
            sidecars = sidecar_names(path);
            checks.push(json!({
                "label": "曲库占用",
                "value": match occupied {
                    Some(true) => "曲库文件正被别的程序占用",
                    Some(false) => "曲库文件没有被别的程序占用",
                    None => "没能确认曲库文件是否被占用",
                },
                "state": match occupied { Some(true) => "occupied", Some(false) => "free", None => "unknown" },
            }));
            for row in &sidecars {
                checks.push(json!({"label": "曲库未收尾记录",
                    "value": format!("{} 字节（上次没正常收尾或刚用过）", row["bytes"]),
                    "state": "sidecar"}));
            }
            if let Some(library) = path.parent() {
                locks = writer_lock_rows(library);
            }
            for row in &locks {
                checks.push(json!({"label": "写锁", "value": row["text"], "state": row["kind"]}));
            }
        }
        Err(_) => checks
            .push(json!({"label": "曲库位置", "value": "还没找到曲库位置", "state": "unknown"})),
    }
    let (policy_code, policy) = huaidj_rekordbox_scope::cli(&[
        "library".into(),
        "database".into(),
        "import-status".into(),
        "--json".into(),
    ]);
    let publication_enabled =
        policy_code == 0 && policy["import_publication_enabled"] == json!(true);
    checks.push(json!({
        "label": "写库开关",
        "value": if publication_enabled { "已打开" } else { "关闭（本版本固定关闭）" },
        "state": if publication_enabled { "on" } else { "policy_off" },
    }));
    let live_lock = locks.iter().any(|row| {
        matches!(
            row["kind"].as_str(),
            Some("live_holder" | "owner_alive" | "foreign_host" | "owner_unverifiable")
        )
    });
    let level = match process_state.as_str() {
        "main_app_running" => "red",
        "unknown" | "unknown_rekordbox_named_process" => "red",
        _ if occupied == Some(true) || live_lock => "red",
        _ if database.is_err() => "yellow",
        _ if !sidecars.is_empty() => "yellow",
        _ if process_state == "agent_only" => "yellow",
        _ if occupied.is_none() => "yellow",
        _ => "green",
    };
    let (headline, howto) = match level {
        "red" if process_state == "main_app_running" => (
            "现在不适合写库：rekordbox 正在运行，曲库可能还在用。",
            "先在 rekordbox 里保存好正在做的事，再完全退出它（包括右下角的后台图标），然后点重新检测。",
        ),
        "red" if live_lock => (
            "现在不适合写库：曲库上有一个没结束的写库任务。",
            "等那个任务收尾（或确认它是很久以前遗留的）再点重新检测；本工具不会自己去删锁。",
        ),
        "red" if occupied == Some(true) => (
            "现在不适合写库：曲库文件被别的程序占着。",
            "先关掉正在用曲库的程序（通常是 rekordbox 或它的后台服务），再点重新检测。",
        ),
        "red" => (
            "现在不适合写库：检测到不明来源的 rekordbox 相关程序在运行。",
            "先在任务管理器里结束它，或者重启电脑后再点重新检测；程序不会自己去结束任何进程。",
        ),
        "yellow" if database.is_err() => (
            "现在还不能判断：还没找到你的曲库位置。",
            "点重新检测读取曲库；如果你改过曲库位置，请先在 rekordbox 里打开一次再回来检测。",
        ),
        "yellow" if !sidecars.is_empty() => (
            "现在写库要小心：曲库里还有没收尾的改动。",
            "先在 rekordbox 里正常退出一次，让它把改动收尾，再点重新检测。",
        ),
        "yellow" => (
            "可以读，暂时不建议写：rekordbox 的后台服务还在运行。",
            "只看不动没问题；要写入时先完全退出 rekordbox（含后台服务）再重新检测。",
        ),
        _ => (
            "环境这一关可以写：没有发现 rekordbox 在运行，曲库也没有被占用。",
            "保持现在的状态就好；受控写入之前还会再做一次同样的检查。",
        ),
    };
    let can_write = level == "green" && publication_enabled;
    Ok(json!({
        "schema": "mixtape.rbimport-gate.v1",
        "level": level,
        "headline": headline,
        "howto": howto,
        "checks": checks,
        "write_access": false,
        "import_publication_enabled": publication_enabled,
        "environment_ready": level == "green",
        "can_write": can_write,
        "when_writable": "写入由你确认后进入受控流程：冻结现状 → 完整备份（含封面目录，可独立还原）→ 先写 1~3 首 → 你在 rekordbox 里看过没问题 → 再批量；任一步失败会用备份整库回滚。",
        "before_write": ["冻结现状（记录曲库与封面目录的校验值）", "完整备份，并验证备份能独立还原", "单写者锁：同时只允许一个写者；旧的遗留锁先留证再接管", "先写 1~3 首给你核对", "你确认后再批量；每批写完都重新读库核对"],
        "note": "这只是提前告诉你环境状态，用来决定现在适不适合写库；本版本的写库开关是关的，所以现在点哪里都不会改你的曲库。",
        "checked_at": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        "rb_write": false,
    }))
}

// ---------------------------------------------------------------------------
// classify-evidence：联网证据采集（如实记录每个来源的状态）
// ---------------------------------------------------------------------------

/// 每个在线来源的状态都来自实测：要么是逐首的真实状态，要么是可达性探测的真实结果。
/// 这里不把「没查到」写成「不可用」，也不把「被挡住」写成「没有」。
fn source_status(provenance: &Value, name: &str) -> Value {
    let probes = provenance["sites"]
        .as_array()
        .or_else(|| provenance["probes"].as_array())
        .cloned()
        .unwrap_or_default();
    let probe = probes
        .iter()
        .find(|p| p["site"] == json!(name))
        .cloned()
        .unwrap_or(Value::Null);
    let providers = provenance["providers"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let provider = providers
        .iter()
        .find(|p| p["name"] == json!(name))
        .cloned()
        .unwrap_or(Value::Null);
    let key = match name {
        "musicbrainz" => Some("musicbrainz_status"),
        "discogs" => Some("discogs_status"),
        _ => None,
    };
    let tracks = provenance["tracks"].as_array().cloned().unwrap_or_default();
    let mut matched = 0u64;
    let mut answered = 0u64;
    if let Some(key) = key {
        for track in &tracks {
            let status = track[key].as_str().unwrap_or("");
            if status == "ok" {
                matched += 1;
                answered += 1;
            } else if !matches!(status, "" | "not_checked") {
                answered += 1;
            }
        }
    }
    let status = if let Some(_) = key {
        if answered == 0 {
            "not_consulted"
        } else if matched == 0 {
            "no_match"
        } else {
            "consulted"
        }
    } else if !probe.is_null() {
        probe["status"].as_str().unwrap_or("not_probed")
    } else {
        // 探测没写进 sites 时，用提供方条目里实测的状态（bandcamp/beatport 就是这条路）。
        provider["status"].as_str().unwrap_or("not_probed")
    };
    json!({
        "name": name,
        "status": status,
        "kind": if provider.is_null() { Value::Null } else { provider["kind"].clone() },
        "matched_tracks": matched,
        "checked_tracks": tracks.len(),
        "provider_status": if provider.is_null() { Value::Null } else { provider["status"].clone() },
        "probe_status": if probe.is_null() { Value::Null } else { probe["status"].clone() },
        "http_status": if probe.is_null() { Value::Null } else { probe["http_status"].clone() },
        "token_state": if provider.is_null() { Value::Null } else { provider["token_state"].clone() },
    })
}

pub fn classify_evidence(args: &[String], root: &Path) -> Result<Value> {
    let flags = Flags::parse(args)?;
    let request_path = PathBuf::from(flags.get("--request")?);
    let request_sha = flags.get("--request-sha")?.to_string();
    let pin = ReadOnlyFile::open(&request_path).map_err(|e| e.to_string())?;
    require(
        pin.fact()["sha256"].as_str() == Some(request_sha.as_str()),
        "evidence_request_sha",
    )?;
    let document: Value =
        serde_json::from_slice(&pin.raw_limit(MAX_DOCUMENT)?).map_err(|e| e.to_string())?;
    let request: huaidj_online_evidence::Request =
        serde_json::from_value(document).map_err(|e| e.to_string())?;
    let options = huaidj_online_evidence::Options::from_request(
        &request,
        flags.opt("--cache").map(PathBuf::from),
        false,
    );
    let disclosure = huaidj_online_evidence::disclosure(&request, &options);
    if options.approve_online {
        note(
            root,
            "联网核对已由你确认：只发送歌名、艺人、专辑与时长；不上传音乐。",
        );
    } else {
        note(root, "这次没有联网：只做本机分类。");
    }
    let bundle = huaidj_online_evidence::collect(&request, &options, &|value| {
        if let Some(message) = value["message"].as_str() {
            eprintln!("@session|{}|{}", root.display(), message);
        }
    })
    .map_err(|e| format!("evidence_failed:{e}"))?;
    pin.check().map_err(|e| e.to_string())?;
    let evidence_path = root.join("style-evidence.json");
    let full_path = root.join("evidence-full.json");
    huaidj_online_evidence::save_new(&evidence_path, &bundle.consumer)
        .map_err(|e| e.to_string())?;
    huaidj_online_evidence::save_new(&full_path, &bundle.provenance).map_err(|e| e.to_string())?;
    let sources = ["musicbrainz", "discogs", "bandcamp", "beatport"]
        .iter()
        .map(|name| source_status(&bundle.provenance, name))
        .collect::<Vec<_>>();
    let tracks = bundle.provenance["tracks"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|row| {
            json!({
                "id": row["id"],
                "status": row["status"],
                "status_reason": row["status_reason"],
                "musicbrainz_status": row["musicbrainz_status"],
                "musicbrainz_reason": row["musicbrainz_reason"],
                "discogs_status": row["discogs_status"],
                "discogs_reason": row["discogs_reason"],
                "forwarded_to_consumer": row["forwarded_to_consumer"],
                "unmatched_tags": row["unmatched_tags"],
                "note": row["note"],
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "schema": "mixtape.classify-evidence.v1",
        "status": if options.approve_online { "collected" } else { "local_only" },
        "exit_code": 0,
        "disclosure": disclosure,
        "sources": sources,
        "tracks": tracks,
        "evidence": {"path": evidence_path, "sha256": sha(&evidence_path)?},
        "provenance": {"path": full_path, "sha256": sha(&full_path)?},
        "audio_uploaded": false,
        "paths_sent": false,
        "rb_write": false,
        "library_write": false,
        "summary_text": if options.approve_online {
            "在线证据已采集：只发送了歌名/艺人/专辑/时长；被防护挡住的来源如实记录，未绕过。"
        } else {
            "这次没有联网：只在本机完成。"
        },
    }))
}

// ---------------------------------------------------------------------------
// 单元测试：纯函数（目录命名、歌单名、说明文案）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_display_name_only_rewrites_a_numeric_suffix() {
        assert_eq!(playlist_display_name("Downtempo-97"), "Downtempo 97");
        assert_eq!(playlist_display_name("中文-47"), "中文 47");
        assert_eq!(playlist_display_name("House"), "House");
        assert_eq!(playlist_display_name("Lo-Fi-2024"), "Lo-Fi 2024");
        assert_eq!(playlist_display_name("A-B"), "A-B");
    }

    #[test]
    fn free_plan_dir_skips_existing_numbers() {
        let root = std::env::temp_dir().join(format!("q30-free-plan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        assert_eq!(free_plan_dir(&root).unwrap(), root.join("plan-1"));
        fs::create_dir_all(root.join("plan-1")).unwrap();
        fs::create_dir_all(root.join("plan-2")).unwrap();
        assert_eq!(free_plan_dir(&root).unwrap(), root.join("plan-3"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn free_dir_picks_a_name_without_creating_it() {
        let root = std::env::temp_dir().join(format!("q30-free-dir-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let picked = free_dir(&root, "rekordbox-rows").unwrap();
        assert_eq!(picked, root.join("rekordbox-rows-0"));
        assert!(!picked.exists(), "import-plan 要求输出目录一开始不存在");
        fs::create_dir_all(&picked).unwrap();
        assert_eq!(
            free_dir(&root, "rekordbox-rows").unwrap(),
            root.join("rekordbox-rows-1")
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn flags_reject_unknown_shapes_and_read_repeats() {
        let parsed = Flags::parse(&[
            "--manifest-root".into(),
            "D:/x".into(),
            "--source".into(),
            "a".into(),
            "--source".into(),
            "b".into(),
            "--json".into(),
        ])
        .unwrap();
        assert_eq!(parsed.get("--manifest-root").unwrap(), "D:/x");
        assert_eq!(parsed.many("--source"), vec!["a", "b"]);
        assert!(Flags::parse(&["stray".into()]).is_err());
        assert!(Flags::parse(&["--online".into()]).is_err());
        assert!(Flags::parse(&["--online".into(), "yes".into()])
            .unwrap()
            .yes("--online"));
    }

    #[test]
    fn plain_reasons_never_leak_a_bare_code_for_known_policy_states() {
        for code in [
            "rekordbox_running_current_state_unknown",
            "import_publication_policy_off",
        ] {
            let text = plain_reason(code);
            assert!(text.contains('。') && text.chars().count() > 8);
            assert!(!text.contains("snake_case"));
        }
    }
}
