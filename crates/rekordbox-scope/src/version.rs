//! rekordbox 6 / 7 版本事实、读取适配与写入门。
//!
//! 事实来源（每条都写进输出的 `evidence`，不在这里假装更多）：
//!
//! * **曲库版本标记**：解密后读 `djmdProperty.DBVersion`。本机 6.6.1 真机曲库
//!   （SHA `96c930a3…`，只读那次 schema dump）报 `"6000"`；6.x 家族 = 已在本机
//!   真机曲库上验证过的格式。
//! * **应用版本**：`%APPDATA%\Pioneer\rekordboxAgent\storage\options.json` 的
//!   `lang-path`（本机 6.6.1：`C:\Program Files\Pioneer\rekordbox 6.6.1\locale\…`）；
//!   读不到时退回扫 `%ProgramFiles%\Pioneer` 与 `%ProgramFiles%\rekordbox` 下的
//!   版本目录。
//!
//! 支持策略（红线：写只对已验证家族开放；不能适配要明说、不许当成损坏）：
//!
//! | DBVersion 家族 | 读取 | 写入 |
//! |---|---|---|
//! | `6`（如 `6000`） | 已验证 | **允许**（唯一已验证写入家族） |
//! | `7`（如 `7000`） | 按同一 SQLCipher+结构格式适配，输出标注**未验证** | **拒绝**（人话原因） |
//! | 其它数字 / 认不出 | **明确拒绝**：`rekordbox_database_version_not_supported` | 拒绝 |
//! | 无标记（缺 `djmdProperty`） | **明确拒绝**：`rekordbox_database_version_unversioned` | 拒绝 |
//!
//! 7.x 的“同格式”判断依据是外部资料（pyrekordbox：`MasterDatabase` 同时服务
//! 6/7、默认密钥同一常量；见 findings/Q33 报告的事实表），**不是本机实测**——
//! 因此读取结果一律带 `read: "adapted_unverified"` / `verified: false`，
//! 绝不冒充已验证。
use anyhow::{bail, ensure, Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

/// 读取已在本机验证过的家族（唯一）。
pub const VERIFIED_READ_FAMILIES: &[u32] = &[6];
/// 读取允许但**未验证**的家族（按同一格式适配；输出会明确标注）。
pub const UNVERIFIED_READ_FAMILIES: &[u32] = &[7];
/// 写入已在本机验证过的家族（唯一；见 `findings/Q33-rekordbox6-and-7.md`）。
pub const VERIFIED_WRITE_FAMILIES: &[u32] = &[6];

/// 读取支持等级（机器可读 + 人话）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadSupport {
    /// 已在真机曲库上验证过（rekordbox 6.x）。
    Verified,
    /// 按同一格式适配，但本机没有该版本样本，未验证（rekordbox 7.x）。
    AdaptedUnverified,
    /// 无法适配：明确拒绝，不是文件损坏。
    Unsupported,
}

impl ReadSupport {
    pub fn code(self) -> &'static str {
        match self {
            ReadSupport::Verified => "verified",
            ReadSupport::AdaptedUnverified => "adapted_unverified",
            ReadSupport::Unsupported => "unsupported",
        }
    }
}

/// 一次曲库版本判定的事实包（可直接进 JSON 输出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DatabaseVersion {
    /// `djmdProperty.DBVersion` 原样值（没有标记时为 null）。
    pub db_version: Option<String>,
    /// 从标记解析出的前导主版本号（解析不出为 null）。
    pub major: Option<u32>,
    /// 家族名：`rekordbox6` / `rekordbox7` / `other` / `unrecognized` / `unversioned`。
    pub family: &'static str,
    /// 读取支持等级。
    pub read: ReadSupport,
    /// 写入是否已在本工具里验证过（目前只有 6.x 家族为 true）。
    pub write_verified: bool,
    /// 这条判定的具体依据（表名/列名/原值/行数）。
    pub evidence: String,
}

impl DatabaseVersion {
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// 版本标记 → **家族**主版本号。
///
/// 取**第一个字符**（已核实/预期的标记都是「家族号打头」）：
/// * 真机 6.6.1 曲库：`"6000"` → 6（6.0.0.0 式四位标记）；
/// * 点分形式 `"6.6.1"` → 6；单数字 `"7"` → 7；
/// * 非数字开头（`"vNext"` 等）→ None → 家族 `unrecognized` → 读取拒绝。
///
/// 这是刻意保守的启发式：只有首字符能证明是这个家族；更精细的补丁号不参与判定，
/// 未知家族明确拒绝而不是猜。
fn major_of(v: &str) -> Option<u32> {
    v.trim().chars().next()?.to_digit(10)
}

fn family_of(db_version: Option<&str>) -> (Option<u32>, &'static str) {
    match db_version {
        None => (None, "unversioned"),
        Some(v) => match major_of(v) {
            Some(6) => (Some(6), "rekordbox6"),
            Some(7) => (Some(7), "rekordbox7"),
            Some(_) => (major_of(v), "other"),
            None => (None, "unrecognized"),
        },
    }
}

/// 只探测、不判定：读 `djmdProperty.DBVersion`（表不存在 → unversioned）。
pub fn facts(c: &Connection) -> Result<DatabaseVersion> {
    let table = c.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='djmdProperty'",
        [],
        |r| r.get::<_, i64>(0),
    )?;
    let (db_version, evidence) = if table == 0 {
        (
            None,
            "没有 djmdProperty 表（不是本工具认识的 rekordbox 6/7 曲库结构标记）".to_string(),
        )
    } else {
        let rows: Vec<Option<String>> = {
            let mut stmt = c.prepare("SELECT DBVersion FROM djmdProperty LIMIT 2")?;
            let mut cursor = stmt.query([])?;
            let mut out = vec![];
            while let Some(r) = cursor.next()? {
                out.push(r.get::<_, Option<String>>(0)?);
            }
            out
        };
        let value = rows
            .first()
            .cloned()
            .flatten()
            .filter(|v| !v.trim().is_empty());
        match &value {
            Some(v) => (
                Some(v.clone()),
                format!(
                    "djmdProperty.DBVersion = \"{v}\"（{} 行）",
                    rows.len().max(1)
                ),
            ),
            None => (None, "djmdProperty 表存在但 DBVersion 为空".to_string()),
        }
    };
    let (major, family) = family_of(db_version.as_deref());
    let read = match major {
        Some(m) if VERIFIED_READ_FAMILIES.contains(&m) => ReadSupport::Verified,
        Some(m) if UNVERIFIED_READ_FAMILIES.contains(&m) => ReadSupport::AdaptedUnverified,
        _ => ReadSupport::Unsupported,
    };
    let write_verified = matches!(major, Some(m) if VERIFIED_WRITE_FAMILIES.contains(&m))
        && matches!(read, ReadSupport::Verified);
    Ok(DatabaseVersion {
        db_version,
        major,
        family,
        read,
        write_verified,
        evidence,
    })
}

/// 读取门：可适配 → 放行（facts 带支持等级）；不能适配 → **明确拒绝**。
pub fn require_read(c: &Connection) -> Result<DatabaseVersion> {
    let v = facts(c)?;
    match v.read {
        ReadSupport::Verified | ReadSupport::AdaptedUnverified => Ok(v),
        ReadSupport::Unsupported => {
            let what = match (&v.db_version, v.family) {
                (Some(db), _) => format!("这个曲库报告的版本是「{db}」"),
                (None, "unrecognized") => {
                    "这个曲库的版本标记认不出来（不是数字开头的版本串）".to_string()
                }
                (None, _) => "这个曲库里没有 djmdProperty.DBVersion 版本标记".to_string(),
            };
            let code = if v.family == "unversioned" {
                "rekordbox_database_version_unversioned"
            } else {
                "rekordbox_database_version_not_supported"
            };
            bail!(
                "{code}：{what}；本工具目前适配 rekordbox 6（已验证）与 7（读取适配、未验证）两种曲库，\
                 {}. 这不是文件损坏。",
                if v.family == "unversioned" {
                    "无法确认版本前不会读取，也不会去改它"
                } else {
                    "这个版本暂不支持读取，也不会去改它"
                }
            );
        }
    }
}

/// 探测到的 rekordbox 应用版本（只读；读不到就是 None，绝不猜）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppVersion {
    pub version: String,
    pub major: u32,
    /// 具体出处（options.json 路径 / 安装目录）。
    pub evidence: String,
}

fn major_of_version(v: &str) -> Option<u32> {
    // 应用版本串是点分形式（`6.6.1`），首字符即主版本。
    major_of(v)
}

/// 从 `%APPDATA%\Pioneer\rekordboxAgent\storage\options.json` 的 `lang-path`
/// 或 `%ProgramFiles%` 安装目录读应用版本（best effort，只读）。
pub fn installed_app_version() -> Option<AppVersion> {
    if let Some(v) = app_version_from_agent_options() {
        return Some(v);
    }
    app_version_from_install_dirs()
}

fn app_version_from_agent_options() -> Option<AppVersion> {
    let appdata = std::env::var_os("APPDATA")?;
    let path = PathBuf::from(appdata)
        .join("Pioneer")
        .join("rekordboxAgent")
        .join("storage")
        .join("options.json");
    let raw = std::fs::read(&path).ok()?;
    let value: Value = serde_json::from_slice(&raw).ok()?;
    let options = value.get("options")?.as_array()?;
    let lang = options.iter().find_map(|pair| {
        let pair = pair.as_array()?;
        if pair.len() == 2 && pair[0].as_str() == Some("lang-path") {
            pair[1].as_str().map(str::to_owned)
        } else {
            None
        }
    })?;
    let version = version_token(&lang)?;
    Some(AppVersion {
        major: major_of_version(&version)?,
        version,
        evidence: format!("{} 的 lang-path（{lang}）", path.display()),
    })
}

fn app_version_from_install_dirs() -> Option<AppVersion> {
    let program_files = std::env::var_os("ProgramFiles")?;
    let mut best: Option<AppVersion> = None;
    for rel in ["rekordbox", "Pioneer"] {
        let root = PathBuf::from(&program_files).join(rel);
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(version) = install_dir_version(&name) else {
                continue;
            };
            let Some(major) = major_of_version(&version) else {
                continue;
            };
            let candidate = AppVersion {
                version,
                major,
                evidence: format!("安装目录 {}（{rel}）", entry.path().display()),
            };
            if best
                .as_ref()
                .map(|b| version_greater(&candidate.version, &b.version))
                .unwrap_or(true)
            {
                best = Some(candidate);
            }
        }
    }
    best
}

/// `rekordbox 7.1.4` / `rekordbox6.6.1` 里的版本号（与 source-discovery 同规则）。
fn install_dir_version(name: &str) -> Option<String> {
    let lower = name.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("rekordbox")?.trim();
    let rest = rest.strip_suffix(".app").unwrap_or(rest);
    if rest.is_empty()
        || !rest.starts_with(|c: char| c.is_ascii_digit())
        || !rest.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return None;
    }
    let v = rest.trim_end_matches('.');
    (!v.is_empty()).then(|| v.to_string())
}

/// 任意字符串里 `rekordbox <版本>` 的版本号（如 lang-path、DisplayName）。
///
/// 依次检查每一处 `rekordbox`：路径里可能先出现 `...\rekordbox\rekordbox 7.1.4\...`
/// （安装根目录名也是 rekordbox），必须取**第一处后面真的跟着版本号**的位置。
fn version_token(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut from = 0usize;
    while let Some(at) = lower[from..].find("rekordbox") {
        let after = from + at + "rekordbox".len();
        let tail = lower[after..].trim_start();
        let token: String = tail
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let token = token.trim_end_matches('.');
        if !token.is_empty() && token.starts_with(|c: char| c.is_ascii_digit()) {
            return Some(token.to_string());
        }
        from = after;
    }
    None
}

fn components(v: &str) -> Vec<u32> {
    v.split('.').filter_map(|p| p.parse().ok()).collect()
}

fn version_greater(a: &str, b: &str) -> bool {
    components(a) > components(b)
}

/// 写入门：仅对已验证家族开放。
///
/// * 曲库必须是 rekordbox 6 家族（本工具唯一端到端排练验证过的格式）；
/// * 若探测到已安装应用主版本 ≥ 7（即使曲库标记看着像 6）也拒绝——
///   「你的 rekordbox 是 X 版，我还没验证过这种曲库，先不写」。
pub fn require_write_verified(c: &Connection, app: &Option<AppVersion>) -> Result<DatabaseVersion> {
    let v = require_read(c)?;
    if !v.write_verified {
        let shown = v
            .db_version
            .clone()
            .unwrap_or_else(|| "(没有版本标记)".into());
        bail!(
            "rekordbox_database_version_unverified_for_write：这个曲库是 {}（DBVersion「{shown}」），\
             我还没验证过这种曲库的写入，先不写；本工具目前只对 rekordbox 6 的曲库验证过写入。\
             曲库保持原样，没有被改动。",
            v.family
        );
    }
    if let Some(app) = app {
        ensure!(
            app.major < 7,
            "rekordbox_app_version_unverified_for_write：检测到你装的是 rekordbox {}（{}），\
             我还没验证过这种曲库，先不写；本工具目前只对 rekordbox 6 的曲库验证过写入。",
            app.version,
            app.evidence
        );
    }
    Ok(v)
}

// ---------------------------------------------------------------------------
// 版本探测请求（CLI: library database version REQUEST SHA --json）
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VersionRequest {
    schema: String,
    database: PathBuf,
    database_sha256: String,
    owned_workdir: PathBuf,
    output: PathBuf,
}

/// 对一个 `master.db` 做只读版本探测，把事实与支持判定写进 `output/database-version.json`。
pub(super) fn probe_request(q: VersionRequest) -> Result<Value> {
    ensure!(
        q.schema == "mixtape.database-version-request.v1",
        "database_version_schema"
    );
    huaidj_audio_prepare::validate_owned_output(&q.owned_workdir, &q.output)
        .map_err(|e| anyhow::anyhow!(e))?;
    ensure!(
        !q.database.starts_with(&q.output)
            && !q
                .output
                .starts_with(q.database.parent().context("db_parent")?),
        "database_output_overlap"
    );
    ensure!(
        q.database.file_name().is_some_and(|n| n == "master.db"),
        "explicit_master_database_required"
    );
    crate::closed::require_readable()?;
    let source =
        huaidj_audio_prepare::ReadOnlyFile::open(&q.database).map_err(|e| anyhow::anyhow!(e))?;
    ensure!(
        source.fact()["sha256"] == q.database_sha256.to_lowercase(),
        "database_source_CAS"
    );
    let app = installed_app_version();
    let (db, open_error) = match crate::open(&q.database, false) {
        Ok(c) => {
            let facts = facts(&c)?;
            crate::closed::require_readable()?;
            (Some(facts), None)
        }
        Err(e) => (None, Some(e.to_string())),
    };
    let read = match (&db, &open_error) {
        (Some(f), _) => f.read.code().to_string(),
        (None, _) => "unreadable".to_string(),
    };
    let write = match (&db, &open_error, &app) {
        (Some(f), _, _) if f.write_verified => "verified",
        (Some(f), _, _) if matches!(f.read, ReadSupport::Unsupported) => {
            "refused_version_unsupported"
        }
        (Some(_), _, Some(a)) if a.major >= 7 => "refused_app_version_unverified",
        (Some(_), _, _) => "refused_version_unverified",
        (None, _, _) => "refused_unreadable",
    };
    let mut notes: Vec<String> = Vec::new();
    if let Some(f) = &db {
        if f.read == ReadSupport::AdaptedUnverified {
            notes.push(
                "读取按同一 SQLCipher + 结构格式适配，但本机没有该版本的真实样本，未验证；\
                 输出的每一项都标着 unverified，请不要把它当成已验证结论。"
                    .into(),
            );
        }
    }
    if let Some(e) = &open_error {
        notes.push(format!(
            "用已知的 rekordbox 6/7 格式密钥打不开：可能是版本尚未适配的曲库、或不是 rekordbox 曲库——\
             不要当成文件损坏。（底层错误：{e}）"
        ));
    }
    source.check().map_err(|e| anyhow::anyhow!(e))?;
    std::fs::create_dir_all(&q.output)?;
    let result = json!({
        "schema": "mixtape.database-version.v1",
        "status": "read_only_version_probe",
        "database": q.database,
        "database_sha256": q.database_sha256,
        "database_version": db.as_ref().map(|d| d.to_json()),
        "read": read,
        "write": write,
        "app_version": app,
        "notes": notes,
        "rb_write": false,
        "production_write": false,
    });
    crate::save(&q.output.join("database-version.json"), &result)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn_with_property(db_version: Option<&str>) -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE djmdProperty(DBID TEXT PRIMARY KEY, DBVersion TEXT, BaseDBDrive TEXT, CurrentDBDrive TEXT, DeviceID TEXT, Reserved1 TEXT, Reserved2 TEXT, Reserved3 TEXT, Reserved4 TEXT, Reserved5 TEXT, created_at TEXT, updated_at TEXT)",
        )
        .unwrap();
        c.execute(
            "INSERT INTO djmdProperty VALUES('2053781352',?1,'','','dev',NULL,NULL,NULL,NULL,NULL,'2026-01-01','2026-01-01')",
            rusqlite::params![db_version],
        )
        .unwrap();
        c
    }

    #[test]
    fn six_family_is_verified_for_read_and_write() {
        let v = facts(&conn_with_property(Some("6000"))).unwrap();
        assert_eq!(v.major, Some(6));
        assert_eq!(v.family, "rekordbox6");
        assert_eq!(v.read, ReadSupport::Verified);
        assert!(v.write_verified);
        assert!(v.evidence.contains("\"6000\""));
        assert!(require_read(&conn_with_property(Some("6000"))).is_ok());
    }

    #[test]
    fn seven_family_reads_unverified_and_refuses_write_with_human_reason() {
        let c = conn_with_property(Some("7000"));
        let v = require_read(&c).unwrap();
        assert_eq!(v.family, "rekordbox7");
        assert_eq!(v.read, ReadSupport::AdaptedUnverified);
        assert!(!v.write_verified);
        let err = require_write_verified(&c, &None).unwrap_err().to_string();
        assert!(
            err.starts_with("rekordbox_database_version_unverified_for_write"),
            "{err}"
        );
        assert!(err.contains("先不写"), "必须给人话原因：{err}");
        assert!(err.contains("rekordbox 6"), "{err}");
    }

    #[test]
    fn other_and_missing_markers_are_refused_explicitly_not_as_corruption() {
        for (marker, code) in [
            (Some("5000"), "rekordbox_database_version_not_supported"),
            (Some("9000"), "rekordbox_database_version_not_supported"),
            (Some("vNext"), "rekordbox_database_version_not_supported"),
            (None, "rekordbox_database_version_unversioned"),
        ] {
            let c = conn_with_property(marker);
            let err = require_read(&c).unwrap_err().to_string();
            assert!(err.starts_with(code), "marker {marker:?}: {err}");
            assert!(err.contains("这不是文件损坏"), "marker {marker:?}: {err}");
            // 写入门同样拒绝（先读后写，拒绝原因来自读取门）。
            let err = require_write_verified(&c, &None).unwrap_err().to_string();
            assert!(err.starts_with(code), "marker {marker:?}: {err}");
        }
    }

    #[test]
    fn missing_property_table_is_unversioned_not_an_open_failure() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE djmdContent(ID TEXT PRIMARY KEY)")
            .unwrap();
        let v = facts(&c).unwrap();
        assert_eq!(v.family, "unversioned");
        assert_eq!(v.read, ReadSupport::Unsupported);
        assert!(v.db_version.is_none());
    }

    #[test]
    fn installed_v7_app_blocks_write_even_when_database_marker_looks_like_six() {
        let c = conn_with_property(Some("6000"));
        assert!(require_write_verified(&c, &None).is_ok());
        let app = Some(AppVersion {
            version: "7.1.4".into(),
            major: 7,
            evidence: "test".into(),
        });
        let err = require_write_verified(&c, &app).unwrap_err().to_string();
        assert!(
            err.starts_with("rekordbox_app_version_unverified_for_write"),
            "{err}"
        );
        assert!(err.contains("7.1.4"), "{err}");
        assert!(err.contains("先不写"), "{err}");
    }

    #[test]
    fn version_token_and_ordering_helpers_are_strict() {
        assert_eq!(
            version_token("C:/Program Files/rekordbox/rekordbox 7.1.4/x/en.lang").as_deref(),
            Some("7.1.4")
        );
        assert_eq!(version_token("no version here"), None);
        assert_eq!(version_token("rekordboxAgent-win32-x64"), None);
        assert!(version_greater("7.1.4", "6.6.1"));
        assert!(!version_greater("6.6.1", "7.1.4"));
        assert_eq!(components("6.6.1.0013"), vec![6, 6, 1, 13]);
    }
}
