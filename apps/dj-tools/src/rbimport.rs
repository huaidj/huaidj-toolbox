// SPDX-License-Identifier: GPL-3.0-or-later
//! 「入库 rekordbox」页面（Q30）：选导入集 → 只读核对（M7 复用预判 + 逐行写库预览）
//! → 写库门（D24 单写者锁语义，如实呈现「现在能不能写」）。
//!
//! 边界：
//! * 决策权在用户：本模块只做只读核对与展示，**不写曲库、不打开写库开关**；
//! * 唯一会写的是：工具自己的运行数据目录（记住你选的导入集），以及
//!   `guided rbimport-plan` 在导入集根目录里新建的核对子目录（只有两个 JSON）；
//! * 术语不上屏：界面文案全部是白话，后端错误码只在技术详情里出现。
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;
use serde::Serialize;

const MANIFEST_FILE: &str = "import-manifest.json";
const CONFIG_FILE: &str = "导入集.json";
const MAX_MANIFEST_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CANDIDATE_ROOTS: usize = 8;

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassifyChoice {
    pub id: String,
    pub class_name: String,
}

#[derive(Clone, Default, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    schema: String,
    #[serde(default)]
    root: Option<PathBuf>,
    #[serde(default, rename = "note")]
    _note: Option<String>,
}

fn config_path(c: &Controller) -> PathBuf {
    c.state.join(CONFIG_FILE)
}
fn config(c: &Controller) -> Config {
    let Ok(pin) = ReadOnlyFile::open(&config_path(c)) else {
        return Config::default();
    };
    pin.raw_limit(64 * 1024)
        .and_then(|raw| serde_json::from_slice::<Config>(&raw).map_err(|e| e.to_string()))
        .unwrap_or_default()
}
fn remember(c: &Controller, root: &Path) -> Result<()> {
    data_directory(&c.state)?;
    fs::create_dir_all(&c.state).map_err(|e| e.to_string())?;
    let document = json!({
        "schema": "mixtape.dj-import-set.v1",
        "root": root,
        "note": "只记住你选过的导入集文件夹；不记录音乐内容，也不代表写库许可。",
    });
    let temporary = c.state.join(format!("{CONFIG_FILE}.tmp"));
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&temporary)
        .map_err(|e| e.to_string())?;
    use std::io::Write;
    file.write_all(&serde_json::to_vec(&document).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    fs::rename(&temporary, &config_path(c)).map_err(|e| e.to_string())
}

/// 只读摘要：歌单名 + 条数；不把整个清单塞进界面。
fn manifest_summary(root: &Path) -> Result<Value> {
    let pin = ReadOnlyFile::open(&root.join(MANIFEST_FILE)).map_err(|_| {
        "这个文件夹里没有 import-manifest.json。请选「已准备好的导入集」那一层文件夹：里面应该同时看到 import-manifest.json 和歌单文件夹。".to_string()
    })?;
    let document: Value = serde_json::from_slice(&pin.raw_limit(MAX_MANIFEST_BYTES)?)
        .map_err(|_| "这个导入清单读不出内容，请重新生成导入集。".to_string())?;
    if document["schema"] != json!("huaidj.rekordbox-import-manifest.v1") {
        return Err("这个导入清单不是本工具生成的版本，请重新生成导入集。".into());
    }
    let playlists = document["playlists"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|entry| {
            json!({
                "name": entry["name"],
                "count": entry["count"].as_u64().unwrap_or_else(|| entry["items"].as_array().map(|a| a.len() as u64).unwrap_or(0)),
            })
        })
        .collect::<Vec<_>>();
    pin.check().map_err(|e| e.to_string())?;
    Ok(json!({
        "path": root.join(MANIFEST_FILE),
        "sha256": pin.fact()["sha256"],
        "playlists": playlists,
        "count": playlists.iter().filter_map(|p| p["count"].as_u64()).sum::<u64>(),
    }))
}
fn validate_root(path: &Path) -> Result<()> {
    huaidj_conversion_outcome::validate_local_path(path)?;
    huaidj_identity_cover::source_index::no_links(path)?;
    if !path.is_dir() {
        return Err("请选择文件夹，而不是单个文件".into());
    }
    Ok(())
}

/// 自动发现：在几个已知位置里找带 import-manifest.json 的文件夹（只读，浅层）。
pub(super) fn discover(c: &mut Controller) -> Result<()> {
    let mut roots: Vec<PathBuf> = vec![];
    let push = |path: PathBuf, roots: &mut Vec<PathBuf>| {
        if path.is_dir() && !roots.iter().any(|p| p == &path) && roots.len() < MAX_CANDIDATE_ROOTS {
            roots.push(path);
        }
    };
    if let Some(root) = config(c).root {
        push(root, &mut roots);
    }
    // 工具自己的输出目录与它旁边的一层（整理好的输出常在这里）。
    push(c.output.clone(), &mut roots);
    if let Some(parent) = c.output.parent() {
        push(parent.to_path_buf(), &mut roots);
    }
    // 用户自己加的音乐来源文件夹（导入集常常就放在这些位置下面一层）。
    for folder in intake::settings(c).folders {
        push(folder.clone(), &mut roots);
        if let Ok(entries) = fs::read_dir(&folder) {
            for entry in entries.flatten().take(40) {
                let path = entry.path();
                if entry.file_type().map(|k| k.is_dir()).unwrap_or(false) {
                    push(path, &mut roots);
                }
            }
        }
    }
    let mut rows = vec![];
    for root in roots {
        if root.join(MANIFEST_FILE).is_file() {
            if let Ok(summary) = manifest_summary(&root) {
                rows.push(json!({"path": root, "summary": summary}));
            }
        }
    }
    let state = c.rbimport.get_or_insert_with(|| json!({}));
    state["candidates"] = json!(rows);
    state["discovered"] = json!(true);
    Ok(())
}

/// 选定导入集（只读；记住选择只写本工具自己的运行数据目录）。
pub(super) fn select(c: &mut Controller, path: &Path) -> Result<()> {
    validate_root(path)?;
    let summary = manifest_summary(path)?;
    remember(c, path)?;
    let state = c.rbimport.get_or_insert_with(|| json!({}));
    state["root"] = json!(path);
    state["summary"] = summary;
    state["plan"] = Value::Null;
    state["db_plans"] = json!({});
    state["gate"] = Value::Null;
    Ok(())
}

/// 只读核对：跑 `guided rbimport-plan`（import-set plan + M7 预判）。
pub(super) fn plan(c: &mut Controller, emit: &dyn Fn(Value)) -> Result<()> {
    let root = c
        .rbimport
        .as_ref()
        .and_then(|state| state["root"].as_str().map(PathBuf::from))
        .ok_or("请先选择导入集文件夹")?;
    let job = c.job(&c.state.join("入库记录"))?;
    let plan = c.call(
        "rbimport-plan",
        &job,
        &[
            "--manifest-root".into(),
            root.to_string_lossy().into_owned(),
        ],
        emit,
    )?;
    let state = c.rbimport.get_or_insert_with(|| json!({}));
    state["plan"] = plan;
    Ok(())
}

/// 逐行写库预览：跑 `guided rbimport-db-plan`（只读读曲库，不改动）。
pub(super) fn db_plan(
    c: &mut Controller,
    playlist: &str,
    playlist_name: &str,
    emit: &dyn Fn(Value),
) -> Result<()> {
    let root = c
        .rbimport
        .as_ref()
        .and_then(|state| state["root"].as_str().map(PathBuf::from))
        .ok_or("请先选择导入集文件夹")?;
    let job = c.job(&c.state.join("入库记录"))?;
    let result = c.call(
        "rbimport-db-plan",
        &job,
        &[
            "--manifest-root".into(),
            root.to_string_lossy().into_owned(),
            "--playlist".into(),
            playlist.to_owned(),
            "--playlist-name".into(),
            playlist_name.to_owned(),
        ],
        emit,
    )?;
    let state = c.rbimport.get_or_insert_with(|| json!({}));
    if !state["db_plans"].is_object() {
        state["db_plans"] = json!({});
    }
    state["db_plans"][playlist] = result;
    Ok(())
}

/// 写库门：只读红绿灯（D24 锁语义 + 写库开关状态）。
pub(super) fn gate(c: &mut Controller, emit: &dyn Fn(Value)) -> Result<()> {
    let job = c.job(&c.state.join("入库记录"))?;
    let gate = c.call("rbimport-gate", &job, &[], emit)?;
    let state = c.rbimport.get_or_insert_with(|| json!({}));
    state["gate"] = gate;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "q30-rbimport-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }
    fn write_manifest(root: &Path, playlists: &[(&str, u64)]) {
        let playlists = playlists
            .iter()
            .map(|(name, count)| {
                let items = (0..*count)
                    .map(|n| {
                        json!({"ordinal": n, "state": "copied_verified", "source": "F:/x/a.wav",
                            "target": format!("{}/{}", root.join(name).display(), n),
                            "bytes": 1, "sha256": "a".repeat(64), "cover_state": "embedded_present",
                            "cover_document": null, "exit_code": 0, "facts": {}, "format": "wav"})
                    })
                    .collect::<Vec<_>>();
                json!({"name": name, "source_run": "F:/x", "target_dir": root.join(name), "count": count, "items": items})
            })
            .collect::<Vec<_>>();
        fs::write(
            root.join(MANIFEST_FILE),
            serde_json::to_vec(&json!({"schema": "huaidj.rekordbox-import-manifest.v1", "generated_unix": 0, "playlists": playlists})).unwrap(),
        )
        .unwrap();
    }
    fn controller(root: &Path) -> Controller {
        let backend = root.join("HuaiDJPrepare.exe");
        fs::write(&backend, b"controlled-test-backend, never executed").unwrap();
        let state = root.join("state");
        fs::create_dir_all(&state).unwrap();
        Controller::new(Tool::Toolbox, backend, state).unwrap()
    }

    #[test]
    fn discovery_and_selection_only_read_the_manifest() {
        let root = scratch("discover");
        let import = root.join("导入集");
        fs::create_dir_all(&import).unwrap();
        write_manifest(&import, &[("Downtempo-97", 97), ("中文-47", 47)]);
        let mut c = controller(&root);
        c.output = root.clone();
        select(&mut c, &import).unwrap();
        let state = c.rbimport.clone().unwrap();
        assert_eq!(state["root"], json!(import));
        assert_eq!(state["summary"]["count"], json!(144));
        assert!(config(&c).root.is_some(), "选择要能记住");
        discover(&mut c).unwrap();
        let rows = c.rbimport.as_ref().unwrap()["candidates"].clone();
        assert!(rows
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["path"] == json!(import)));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn selecting_a_folder_without_a_manifest_fails_with_a_plain_reason() {
        let root = scratch("missing");
        let empty = root.join("不是导入集");
        fs::create_dir_all(&empty).unwrap();
        let mut c = controller(&root);
        let error = select(&mut c, &empty).unwrap_err();
        assert!(error.contains("import-manifest.json"));
        assert!(c.rbimport.is_none(), "识别失败时不要留下半截状态");
        fs::remove_dir_all(&root).unwrap();
    }
}
