use chrono::{DateTime, NaiveDate, NaiveDateTime};
pub mod safe;
use serde::{de, Deserialize, Deserializer, Serialize};
use serde_json::{Map, Number, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::OpenOptions, io::Read, path::Path};

pub const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ROWS: usize = 50_000;
const MAX_TEXT: usize = 4_000_000;
pub type Result<T> = std::result::Result<T, String>;

// Saved-plan reader only: no matcher, copying, database or account client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Kind {
    Playlist,
    Files,
}
#[derive(Debug, Serialize)]
pub struct Row {
    pub set: String,
    pub input_index: u64,
    pub disposition: String,
    pub status: String,
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub source: String,
    pub target: String,
    pub historical_source_exists: Option<bool>,
    pub historical_target_exists: Option<bool>,
}
#[derive(Debug, Serialize)]
pub struct Conflict {
    pub normalized_path: String,
    pub row_numbers: Vec<usize>,
    pub file_identity_verified: bool,
    pub blocking_verified: bool,
}
#[derive(Debug, Serialize)]
pub struct Preview {
    pub kind: Kind,
    pub input_path: String,
    pub input_sha256: String,
    pub generated_at: String,
    pub recorded_mode: String,
    pub as_of_date_utc: String,
    pub stale: Option<bool>,
    pub age_warning: String,
    pub selected_count: usize,
    pub skipped_count: usize,
    pub below_min_sets: Option<usize>,
    pub duplicate_source_groups: Vec<Conflict>,
    pub duplicate_target_groups: Vec<Conflict>,
    pub recorded_duplicate_sources: Value,
    pub recorded_duplicate_targets: Value,
    pub recorded_totals: Value,
    pub recorded_options: Value,
    pub warnings: Vec<String>,
    pub path_comparison_method: &'static str,
    pub current_file_identity_verified: bool,
    pub rows: Vec<Row>,
}

struct Strict(Value);
impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Strict;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON without duplicate object keys")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> std::result::Result<Strict, E> {
                Ok(Strict(Value::Bool(v)))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> std::result::Result<Strict, E> {
                Ok(Strict(Value::Number(v.into())))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> std::result::Result<Strict, E> {
                Ok(Strict(Value::Number(v.into())))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Strict, E> {
                Number::from_f64(v)
                    .map(|n| Strict(Value::Number(n)))
                    .ok_or_else(|| E::custom("non-finite number"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Strict, E> {
                Ok(Strict(Value::String(v.into())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> std::result::Result<Strict, E> {
                Ok(Strict(Value::String(v)))
            }
            fn visit_unit<E: de::Error>(self) -> std::result::Result<Strict, E> {
                Ok(Strict(Value::Null))
            }
            fn visit_seq<A: de::SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> std::result::Result<Strict, A::Error> {
                let mut v = Vec::new();
                while let Some(Strict(x)) = a.next_element()? {
                    v.push(x);
                }
                Ok(Strict(Value::Array(v)))
            }
            fn visit_map<A: de::MapAccess<'de>>(
                self,
                mut a: A,
            ) -> std::result::Result<Strict, A::Error> {
                let mut v = Map::new();
                while let Some(k) = a.next_key::<String>()? {
                    if v.contains_key(&k) {
                        return Err(de::Error::custom(format!("duplicate JSON key: {k}")));
                    }
                    let Strict(x) = a.next_value()?;
                    v.insert(k, x);
                }
                Ok(Strict(Value::Object(v)))
            }
        }
        d.deserialize_any(Visitor)
    }
}
fn required_str<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("字段 {key} 必须是字符串"))
}
fn optional_str(v: &Value, key: &str) -> Result<String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(format!("字段 {key} 必须是字符串")),
    }
}
fn array<'a>(v: &'a Value, key: &str) -> Result<&'a [Value]> {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("字段 {key} 必须是数组"))
}
fn index(v: &Value, key: &str) -> Result<u64> {
    v.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("字段 {key} 必须是非负整数"))
}
fn optional_bool(v: &Value, key: &str) -> Result<Option<bool>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        _ => Err(format!("字段 {key} 必须是布尔值")),
    }
}
// Path TEXT candidates only. OS ordinal comparison avoids Unicode full casing
// expansions/compatibility folds. It does not establish live file identity.
// https://learn.microsoft.com/en-us/windows/win32/api/stringapiset/nf-stringapiset-comparestringordinal
#[derive(Debug)]
struct PathKey {
    text: String,
    wide: Vec<u16>,
}
impl Ord for PathKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        #[cfg(windows)]
        {
            #[link(name = "kernel32")]
            extern "system" {
                fn CompareStringOrdinal(
                    a: *const u16,
                    an: i32,
                    b: *const u16,
                    bn: i32,
                    ignore_case: i32,
                ) -> i32;
            }
            // Valid non-null buffers (including empty strings), bounded counted
            // UTF-16 lengths and BOOL=1 satisfy the API's parameter contract.
            let result = unsafe {
                CompareStringOrdinal(
                    self.wide.as_ptr(),
                    (self.wide.len() - 1) as i32,
                    other.wide.as_ptr(),
                    (other.wide.len() - 1) as i32,
                    1,
                )
            };
            match result {
                1 => std::cmp::Ordering::Less,
                2 => std::cmp::Ordering::Equal,
                3 => std::cmp::Ordering::Greater,
                // No Unicode fallback and no successful preview on API failure.
                _ => panic!("Windows path-text comparison failed; preview aborted"),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (&self.wide, &other.wide);
            panic!("Windows path-text comparison requires Windows")
        }
    }
}
impl PartialOrd for PathKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for PathKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for PathKey {}
fn normalized(s: &str) -> PathKey {
    let text = s
        .trim_start_matches('\u{feff}')
        .trim()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    assert!(wide.len() <= MAX_BYTES); // Every key originates in the bounded JSON.
    wide.push(0); // Keep the pointer valid even for a zero-length counted string.
    PathKey { text, wide }
}
fn conflicts(rows: &[Row], target: bool) -> Vec<Conflict> {
    let mut groups: BTreeMap<PathKey, Vec<usize>> = BTreeMap::new();
    for (i, r) in rows.iter().enumerate() {
        let path = if target { &r.target } else { &r.source };
        if !path.is_empty() && r.disposition != "跳过" {
            groups.entry(normalized(path)).or_default().push(i + 1);
        }
    }
    groups
        .into_iter()
        .filter(|(_, rows)| rows.len() > 1)
        .map(|(normalized_path, row_numbers)| Conflict {
            normalized_path: normalized_path.text,
            row_numbers,
            file_identity_verified: false,
            blocking_verified: false,
        })
        .collect()
}
fn age(generated: &str, as_of: NaiveDate) -> (Option<bool>, String) {
    let dated = DateTime::parse_from_rfc3339(generated)
        .ok()
        .map(|v| (v.with_timezone(&chrono::Utc).date_naive(), true))
        .or_else(|| {
            NaiveDateTime::parse_from_str(generated, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|v| (v.date(), false))
        });
    match dated {
        Some((date, timezone)) => {
            let days = (as_of - date).num_days();
            let zone = if timezone {
                ""
            } else {
                "；原时间缺少时区，仅按日期比较"
            };
            if days < 0 {
                (None, format!("计划日期在未来，时效无法确认{zone}"))
            } else if days > 30 {
                (
                    Some(true),
                    format!("过期提示：计划日期距今天{days}天（超过30天）{zone}"),
                )
            } else {
                (
                    Some(false),
                    format!("计划日期距今天{days}天{zone}；当前文件/曲库仍未核查"),
                )
            }
        }
        None => (None, "计划时间缺失或格式无法识别，时效未确认".into()),
    }
}
pub fn parse(bytes: &[u8], input_path: String, as_of: NaiveDate) -> Result<Preview> {
    if !cfg!(windows) {
        return Err("Windows path-text comparison requires Windows".into());
    }
    if bytes.len() > MAX_BYTES {
        return Err("计划超过16MiB，不做截断预览".into());
    }
    let raw = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let Strict(doc) = serde_json::from_slice(raw).map_err(|e| format!("计划JSON无效：{e}"))?;
    let kind = match (doc.get("playlists").is_some(), doc.get("actions").is_some()) {
        (true, false) => Kind::Playlist,
        (false, true) => Kind::Files,
        _ => return Err(
            "请选择保存的 playlist-write-plan.json 或 file-organize-plan.json，不能混合两种结构"
                .into(),
        ),
    };
    let mode = required_str(&doc, "mode")?;
    if !matches!(mode, "dry-run" | "copy") {
        return Err("不支持的历史计划mode".into());
    }
    let generated = optional_str(&doc, "generated_at")?;
    let (stale, age_warning) = age(&generated, as_of);
    let mut rows = Vec::new();
    let mut below_min_sets = 0;
    let mut warnings = vec!["只读保存的计划；未执行复制、移动、写库或账号操作。源和目标路径只作文本显示，当前存在性一律未核查。".into()];
    warnings.push("重复路径仅为 Windows Ordinal 忽略大小写的文本候选；FileID、目录大小写敏感设置、链接和短文件名均未核查，不能认定为同一实体文件或已验证的复制阻塞。".into());
    if mode == "copy" {
        warnings.push("输入标记为历史copy；本次仅预览，不能视为本次复制成功。".into());
    }
    match kind {
        Kind::Playlist => {
            warnings.push("本文件没有复制目标清单；目标冲突尚无法核查，请另外打开对应文件预览。选中曲目按原records顺序展示，跳过项单独列示，输入序号保留。".into());
            for set in array(&doc, "playlists")? {
                let name = required_str(set, "playlist_name")?;
                if optional_bool(set, "below_min_tracks")? == Some(true) {
                    below_min_sets += 1;
                }
                for (key, disposition) in [("records", "选中"), ("skipped", "跳过")] {
                    for record in array(set, key)? {
                        let selected = record.get("selected").unwrap_or(&Value::Null);
                        let input = record.get("input").unwrap_or(&Value::Null);
                        let selected_title = optional_str(selected, "title")?;
                        let selected_artist = optional_str(selected, "artist")?;
                        let input_title = optional_str(input, "name")?;
                        let input_artist = optional_str(input, "artist")?;
                        let (title, artist) = if disposition == "跳过" {
                            (input_title, input_artist)
                        } else {
                            (
                                if selected_title.is_empty() {
                                    input_title
                                } else {
                                    selected_title
                                },
                                if selected_artist.is_empty() {
                                    input_artist
                                } else {
                                    selected_artist
                                },
                            )
                        };
                        rows.push(Row {
                            set: name.into(),
                            input_index: index(record, "index")?,
                            disposition: disposition.into(),
                            status: required_str(record, "status")?.into(),
                            track_id: optional_str(record, "track_id")?,
                            title,
                            artist,
                            source: optional_str(selected, "file_path")?,
                            target: String::new(),
                            historical_source_exists: None,
                            historical_target_exists: None,
                        });
                    }
                }
            }
        }
        Kind::Files => {
            warnings.push("本文件仅含已生成的文件动作，没有完整跳过记录；请另外打开歌单计划。重复目标为阻塞冲突，不能隐藏或当作复制完成。".into());
            for action in array(&doc, "actions")? {
                let selected = action.get("selected").unwrap_or(&Value::Null);
                rows.push(Row {
                    set: required_str(action, "playlist_name")?.into(),
                    input_index: index(action, "input_index")?,
                    disposition: "文件动作".into(),
                    status: required_str(action, "status")?.into(),
                    track_id: optional_str(action, "track_id")?,
                    title: optional_str(selected, "title")?,
                    artist: optional_str(selected, "artist")?,
                    source: required_str(action, "source")?.into(),
                    target: required_str(action, "target")?.into(),
                    historical_source_exists: optional_bool(action, "source_exists")?,
                    historical_target_exists: optional_bool(action, "target_exists")?,
                });
            }
        }
    }
    if rows.len() > MAX_ROWS {
        return Err("计划超过50000条，不做截断预览".into());
    }
    let duplicate_source_groups = conflicts(&rows, false);
    let duplicate_target_groups = conflicts(&rows, true);
    if kind == Kind::Files {
        for (key, actual_groups) in [
            ("duplicate_sources", &duplicate_source_groups),
            ("duplicate_targets", &duplicate_target_groups),
        ] {
            if let Some(recorded) = doc.get(key).and_then(Value::as_object) {
                let recorded_keys: std::collections::BTreeSet<_> =
                    recorded.keys().map(|p| normalized(p)).collect();
                let actual_keys: std::collections::BTreeSet<_> = actual_groups
                    .iter()
                    .map(|g| normalized(&g.normalized_path))
                    .collect();
                if recorded_keys != actual_keys {
                    warnings.push(format!("{key}保存计数与本次路径诊断不同（含路径键差异）：记录{}组／本次{}组；原冲突表与本次诊断均保留。", recorded.len(), actual_groups.len()));
                }
            }
        }
    }
    let result = Preview {
        kind,
        input_path,
        input_sha256: format!("{:x}", Sha256::digest(bytes)),
        generated_at: generated,
        recorded_mode: mode.into(),
        as_of_date_utc: as_of.to_string(),
        stale,
        age_warning,
        selected_count: rows.iter().filter(|r| r.disposition != "跳过").count(),
        skipped_count: rows.iter().filter(|r| r.disposition == "跳过").count(),
        below_min_sets: (kind == Kind::Playlist).then_some(below_min_sets),
        duplicate_source_groups,
        duplicate_target_groups,
        recorded_duplicate_sources: doc.get("duplicate_sources").cloned().unwrap_or(Value::Null),
        recorded_duplicate_targets: doc.get("duplicate_targets").cloned().unwrap_or(Value::Null),
        recorded_totals: doc.get("totals").cloned().unwrap_or(Value::Null),
        recorded_options: [
            "include_low_confidence",
            "include_library_only",
            "min_tracks",
            "source_plan_json",
        ]
        .into_iter()
        .filter_map(|key| doc.get(key).cloned().map(|value| (key.to_string(), value)))
        .collect::<Map<String, Value>>()
        .into(),
        warnings,
        path_comparison_method: "Windows CompareStringOrdinal(ignore_case=1), separator/outer-whitespace normalization; text candidates only",
        current_file_identity_verified: false,
        rows,
    };
    if result.text().encode_utf16().count() > MAX_TEXT {
        return Err("可显示文本超过400万字符，不做截断预览".into());
    }
    Ok(result)
}
pub fn load(path: &Path, as_of: NaiveDate) -> Result<Preview> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // Other readers only during the complete bounded read.
    }
    let file = options
        .open(path)
        .map_err(|e| format!("无法只读打开计划：{e}"))?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("计划必须为文件".into());
    }
    let mut bytes = Vec::new();
    file.take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    parse(&bytes, path.to_string_lossy().into(), as_of)
}
fn visible(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            if c.is_control() {
                format!("\\u{{{:x}}}", c as u32).chars().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}
fn recorded_table(label: &str, value: &Value) -> String {
    let mut text = format!("\r\n保存的{label}表（原记录）：\r\n");
    match value {
        Value::Object(entries) if entries.is_empty() => text.push_str("  原表未记录冲突条目\r\n"),
        Value::Object(entries) => {
            for (path, count) in entries {
                text.push_str(&format!(
                    "  {label}：{} | 保存次数：{}\r\n",
                    visible(path),
                    count
                ));
            }
        }
        Value::Null => text.push_str("  原文件未提供此表\r\n"),
        other => text.push_str(&format!("  原表格式无法识别，完整原值保留：{other}\r\n")),
    }
    text
}
impl Preview {
    pub fn text(&self) -> String {
        let skipped = if self.kind == Kind::Playlist {
            self.skipped_count.to_string()
        } else {
            "此文件未记录".into()
        };
        let below = self
            .below_min_sets
            .map(|n| n.to_string())
            .unwrap_or_else(|| "此文件未记录".into());
        let mut s = format!("保存计划：{}\r\nSHA256：{}\r\n原生成时间：{}\r\n{}\r\n本文件选中/动作：{}；跳过：{}；标为低于最小曲目数的SET：{}\r\n重复源文本候选：{}组；重复目标文本候选：{}组（文件身份未核查）\r\n", visible(&self.input_path), self.input_sha256, visible(&self.generated_at), self.age_warning, self.selected_count, skipped, below, self.duplicate_source_groups.len(), self.duplicate_target_groups.len());
        s.push_str(&format!(
            "检查日期(UTC)：{}\r\n保存的统计（原记录）：{}\r\n保存的选项（原记录）：{}\r\n",
            self.as_of_date_utc, self.recorded_totals, self.recorded_options
        ));
        for warning in &self.warnings {
            s.push_str(&format!("提示：{warning}\r\n"));
        }
        if self.kind == Kind::Files {
            s.push_str(&recorded_table(
                "目标冲突（历史阻塞记录；当前未核查）",
                &self.recorded_duplicate_targets,
            ));
            s.push_str(&recorded_table("重复源", &self.recorded_duplicate_sources));
        }
        for (label, groups) in [
            (
                "重复目标文本候选（文件身份未核查）",
                &self.duplicate_target_groups,
            ),
            (
                "重复源文本候选（文件身份未核查）",
                &self.duplicate_source_groups,
            ),
        ] {
            for c in groups {
                s.push_str(&format!(
                    "{label}：{}；展示行{:?}\r\n",
                    visible(&c.normalized_path),
                    c.row_numbers
                ));
            }
        }
        s.push_str("\r\n原计划条目（展示行与输入序号分别保留）：\r\n");
        for (i, r) in self.rows.iter().enumerate() {
            s.push_str(&format!(
                "[{}] {} | 输入#{} | {} | {} | {} - {}\r\n  ID:{} | SET:{}\r\n  源（跳过行仅为未选中的候选）:{}\r\n",
                i + 1,
                r.disposition,
                r.input_index,
                visible(&r.status),
                if r.historical_source_exists == Some(false) {
                    "历史记录缺失；当前未核查"
                } else {
                    "当前存在性未核查"
                },
                visible(&r.artist),
                visible(&r.title),
                visible(&r.track_id),
                visible(&r.set),
                visible(&r.source)
            ));
            if !r.target.is_empty() {
                s.push_str(&format!(
                    "  目标:{} | 历史目标存在:{}；当前未核查\r\n",
                    visible(&r.target),
                    match r.historical_target_exists {
                        Some(true) => "是",
                        Some(false) => "否",
                        None => "未记录",
                    }
                ));
            }
        }
        s
    }
}
#[derive(Default)]
pub struct Session {
    pub playlist: Option<Preview>,
    pub files: Option<Preview>,
}
impl Session {
    pub fn replace(&mut self, kind: Kind, result: Result<Preview>) -> Result<()> {
        let slot = match kind {
            Kind::Playlist => &mut self.playlist,
            Kind::Files => &mut self.files,
        };
        *slot = None; // No previous success under a newly selected failed plan.
        let p = result?;
        if p.kind != kind {
            return Err("选择的文件类型与按钮不符；已清除该面板的旧预览".into());
        }
        *slot = Some(p);
        Ok(())
    }
}
