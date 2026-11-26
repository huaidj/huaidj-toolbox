//! ANLZ 只读盘点：定位并解析 `ANLZ000*.DAT` / `.EXT` / `.2EX`。
//!
//! 目录规律（真机核实）：`<share>/PIONEER/USBANLZ/<uuid前3位>/<uuid其余>/ANLZ0000.DAT`，
//! 与封面库 `Artwork/` 同构；`.DAT` 内典型小节顺序 `PPTH, PVBR, PQTZ, PWAV, PWV2, PCOB, PCOB`
//! （两条 PCOB = 内存点表 + 热 Cue 表）。小节内的拍格（PQTZ）与 Cue 表（PCOB/PCO2）经
//! `rekordcrate`（MPL-2.0，内部使用）解析，本模块把它翻译成本 crate 自己的公共结构。
//!
//! 解析失败策略：单文件失败不炸整个盘点——返回 `Err`，调用方把该文件记为 “unparsed”
//! 并继续（真实库里出现过未知小节/截断小节，不能因为一个文件放弃整个库）。

use anyhow::{bail, Context, Result};
use binrw::BinRead;
use serde::Serialize;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

/// `share/PIONEER/USBANLZ` 相对 share 根的固定后缀。
pub const USBANLZ_SUFFIX: &str = "PIONEER/USBANLZ";

/// 分析库的目录名规律：`<uuid 前 3 位>/<uuid 其余部分>`。
#[derive(Debug, Clone, Serialize)]
pub struct AnlzTrackDir {
    /// 曲目 UUID（由目录名拼回，小写）。
    pub uuid: String,
    /// 分析文件所在目录（正斜杠形式，便于写入 JSON）。
    pub dir: String,
    /// 目录内匹配 `ANLZ*` 的文件名（排序后）。
    pub files: Vec<String>,
}

/// 单条拍：beat 序号（小节内 1..4）、tempo（centi-BPM）、时间（毫秒）。
#[derive(Debug, Clone, Serialize)]
pub struct AnlzBeat {
    pub beat_number: u16,
    pub tempo_centibpm: u16,
    pub time_ms: u32,
}

/// 拍格（PQTZ）摘要：库内 BPM / 拍数 / 首拍位置 / 常数速度判定。
#[derive(Debug, Clone, Serialize)]
pub struct AnlzBeatGrid {
    pub beat_count: usize,
    pub bpm_first: f64,
    pub bpm_median: f64,
    pub bpm_min: f64,
    pub bpm_max: f64,
    /// 拍位置隐含的平均 BPM：`(n-1) / (t_last - t_first)`；与 `bpm_median` 不一致时说明拍距不均匀。
    pub bpm_implied_from_times: Option<f64>,
    pub first_beat_ms: u32,
    pub last_beat_ms: u32,
    /// 所有拍点的 tempo 字段是否一致（rekordbox 的常数速度拍格）。
    pub constant_tempo: bool,
    /// tempo 字段与“拍位置隐含 BPM”的最大相对偏差（%），衡量拍距是否自洽。
    pub max_tempo_time_relative_error_pct: f64,
    /// 前若干拍（便于人工核对首拍/相位，不在报告里全量展开）。
    pub head_beats: Vec<AnlzBeat>,
    /// 是否保留全量拍点（仅 `parse_anlz_file_with` 显式要求时为真）。
    #[serde(skip)]
    pub all_beats: Vec<AnlzBeat>,
}

impl AnlzBeatGrid {
    /// 常数速度拍格的代表 BPM：优先使用 tempo 中位数（rekordbox 展示口径）。
    pub fn reference_bpm(&self) -> Option<f64> {
        if self.beat_count == 0 {
            None
        } else {
            Some(self.bpm_median)
        }
    }
}

/// 单个 Cue（或 loop）。
#[derive(Debug, Clone, Serialize)]
pub struct AnlzCue {
    /// `0` = 非热 Cue（内存点），`1..=8` = 热 Cue 槽位 A..H。
    pub hot_cue: u32,
    /// `"point"` / `"loop"`。
    pub kind: String,
    pub time_ms: u32,
    /// loop 结束点（非 loop 时为 0）。
    pub loop_ms: u32,
    /// 扩展 Cue（PCO2）附带的注释；基础 Cue（PCOB）为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// 一条 Cue 列表（PCOB 或 PCO2）：内存点或热 Cue。
#[derive(Debug, Clone, Serialize)]
pub struct AnlzCueList {
    /// `"memory"` 或 `"hot"`。
    pub list: String,
    /// 来源小节：`"PCOB"`（基础）或 `"PCO2"`（扩展）。
    pub section: String,
    pub cue_count: usize,
    pub point_count: usize,
    pub loop_count: usize,
    pub cues: Vec<AnlzCue>,
}

/// 单个 ANLZ 文件的只读摘要。
#[derive(Debug, Clone, Serialize)]
pub struct AnlzFile {
    pub file_name: String,
    pub byte_len: u64,
    /// 小节 tag 顺序（如 `["PPTH","PVBR","PQTZ","PWAV","PWV2","PCOB","PCOB"]`）。
    pub sections: Vec<String>,
    /// PPTH：rekordbox 记录的被分析音频路径（本地分析库里通常只有文件名）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analysis_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beat_grid: Option<AnlzBeatGrid>,
    pub cue_lists: Vec<AnlzCueList>,
    /// 解析过程中遇到的非致命情况（未知小节等）。
    pub warnings: Vec<String>,
}

impl AnlzFile {
    /// 内存点（memory cue）总数。
    pub fn memory_cue_count(&self) -> usize {
        self.cue_lists
            .iter()
            .filter(|l| l.list == "memory")
            .map(|l| l.cue_count)
            .sum()
    }

    /// 热 Cue 总数。
    pub fn hot_cue_count(&self) -> usize {
        self.cue_lists
            .iter()
            .filter(|l| l.list == "hot")
            .map(|l| l.cue_count)
            .sum()
    }
}

/// 把 `share`（rekordbox 应用目录下的 `share`，或直接是 `.../PIONEER/USBANLZ`）解析成 ANLZ 根。
pub fn anlz_root_from_share(share_or_root: &Path) -> PathBuf {
    let direct = share_or_root.join(USBANLZ_SUFFIX);
    if direct.is_dir() {
        return direct;
    }
    let name = share_or_root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if name.eq_ignore_ascii_case("USBANLZ") {
        return share_or_root.to_path_buf();
    }
    share_or_root.join(USBANLZ_SUFFIX)
}

/// 从 `<uuid前3位>/<uuid其余>` 目录名拼回完整 UUID（小写）。
pub fn track_uuid_from_dir(root: &Path, dir: &Path) -> Option<String> {
    let rest = dir.strip_prefix(root).ok()?;
    let mut it = rest.iter();
    let first = it.next()?.to_str()?;
    let second = it.next()?.to_str()?;
    if first.len() != 3 {
        return None;
    }
    Some(format!("{first}{second}").to_ascii_lowercase())
}

/// 列出分析库里所有 `<3位>/<其余>` 曲目目录（不解析文件内容）。
pub fn list_track_dirs(anlz_root: &Path) -> Result<Vec<AnlzTrackDir>> {
    let mut out = Vec::new();
    if !anlz_root.is_dir() {
        bail!("ANLZ 根目录不存在: {}", anlz_root.display());
    }
    for top in sorted_entries(anlz_root)? {
        if !top.is_dir() {
            continue;
        }
        for track in sorted_entries(&top)? {
            if !track.is_dir() {
                continue;
            }
            let Some(uuid) = track_uuid_from_dir(anlz_root, &track) else {
                continue;
            };
            let mut files: Vec<String> = sorted_entries(&track)?
                .into_iter()
                .filter(|p| p.is_file() && is_anlz_name(p))
                .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
                .collect();
            files.sort();
            out.push(AnlzTrackDir {
                uuid,
                dir: path_string(&track),
                files,
            });
        }
    }
    out.sort_by(|a, b| a.uuid.cmp(&b.uuid));
    Ok(out)
}

/// 目录内符合 `ANLZ0000.DAT/.EXT/.2EX` 规律的文件路径（排序）。
pub fn anlz_files_in(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = sorted_entries(dir)?
        .into_iter()
        .filter(|p| p.is_file() && is_anlz_name(p))
        .collect();
    v.sort();
    Ok(v)
}

fn is_anlz_name(p: &Path) -> bool {
    let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let Some(num) = stem.strip_prefix("ANLZ") else {
        return false;
    };
    num.len() == 4
        && num.bytes().all(|b| b.is_ascii_digit())
        && matches!(ext.to_ascii_uppercase().as_str(), "DAT" | "EXT" | "2EX")
}

fn path_string(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn sorted_entries(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("read_dir {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    v.sort();
    Ok(v)
}

/// 解析目录内全部 `ANLZ*` 文件（.DAT/.EXT/.2EX），返回逐文件摘要；
/// 单文件失败以 `Err` 形式进入 `errors`，不影响其他文件。
pub fn parse_track_dir(dir: &Path) -> Result<(Vec<AnlzFile>, Vec<(String, String)>)> {
    let mut ok = Vec::new();
    let mut errors = Vec::new();
    for p in anlz_files_in(dir)? {
        match parse_anlz_file(&p) {
            Ok(f) => ok.push(f),
            Err(e) => errors.push((
                p.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                format!("{e:#}"),
            )),
        }
    }
    Ok((ok, errors))
}

/// 读取并解析单个 ANLZ 文件（只读：`fs::read`）。
pub fn parse_anlz_file(path: &Path) -> Result<AnlzFile> {
    let bytes = fs::read(path).with_context(|| format!("读取失败 {}", path.display()))?;
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut info = parse_anlz_bytes(&bytes).with_context(|| format!("解析失败 {name}"))?;
    info.file_name = name;
    info.byte_len = bytes.len() as u64;
    Ok(info)
}

/// 解析内存中的 ANLZ 字节（测试夹具与 `parse_anlz_file` 共用）。
pub fn parse_anlz_bytes(bytes: &[u8]) -> Result<AnlzFile> {
    // rekordcrate 类型仅在此函数内部出现：对外只暴露本模块的结构。
    let anlz = rekordcrate::anlz::ANLZ::read(&mut Cursor::new(bytes))
        .map_err(|e| anyhow::anyhow!("ANLZ 结构解析失败: {e}"))?;

    let mut sections = Vec::with_capacity(anlz.sections.len());
    let mut warnings = Vec::new();
    let mut analysis_path = None;
    let mut beat_grid = None;
    let mut cue_lists = Vec::new();

    for section in &anlz.sections {
        sections.push(tag_of(&section.header.kind));
        match &section.content {
            rekordcrate::anlz::Content::Path(p) => {
                analysis_path = Some(p.path.to_string());
            }
            rekordcrate::anlz::Content::BeatGrid(bg) => {
                beat_grid = Some(beat_grid_from(bg));
            }
            rekordcrate::anlz::Content::CueList(cl) => {
                cue_lists.push(cue_list_from(cl));
            }
            rekordcrate::anlz::Content::ExtendedCueList(ecl) => {
                cue_lists.push(extended_cue_list_from(ecl));
            }
            rekordcrate::anlz::Content::Unknown(_) => {
                warnings.push(format!(
                    "未知小节 tag={} size={} total_size={}",
                    tag_of(&section.header.kind),
                    section.header.size,
                    section.header.total_size
                ));
            }
            // 波形等已知但不展开的小节：tags 列表里已经能看出来，不再逐条告警。
            _ => {}
        }
    }

    Ok(AnlzFile {
        file_name: String::new(),
        byte_len: bytes.len() as u64,
        sections,
        analysis_path,
        beat_grid,
        cue_lists,
        warnings,
    })
}

fn tag_of(kind: &rekordcrate::anlz::ContentKind) -> String {
    use rekordcrate::anlz::ContentKind as K;
    match kind {
        K::File => "PMAI",
        K::BeatGrid => "PQTZ",
        K::CueList => "PCOB",
        K::ExtendedCueList => "PCO2",
        K::ExtendedCue => "PCP2",
        K::Cue => "PCPT",
        K::Path => "PPTH",
        K::VBR => "PVBR",
        K::WaveformPreview => "PWAV",
        K::TinyWaveformPreview => "PWV2",
        K::WaveformDetail => "PWV3",
        K::WaveformColorPreview => "PWV4",
        K::WaveformColorDetail => "PWV5",
        K::SongStructure => "PSSI",
        K::Unknown(raw) => return format!("{}", String::from_utf8_lossy(raw)),
    }
    .to_string()
}

fn beat_grid_from(bg: &rekordcrate::anlz::BeatGrid) -> AnlzBeatGrid {
    let beats: Vec<AnlzBeat> = bg
        .beats
        .iter()
        .map(|b| AnlzBeat {
            beat_number: b.beat_number,
            tempo_centibpm: b.tempo,
            time_ms: b.time,
        })
        .collect();

    let mut tempos: Vec<f64> = beats.iter().map(|b| b.tempo_centibpm as f64 / 100.0).collect();
    tempos.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let (bpm_min, bpm_max, bpm_median, bpm_first) = if tempos.is_empty() {
        (0.0, 0.0, 0.0, 0.0)
    } else {
        let median = if tempos.len() % 2 == 1 {
            tempos[tempos.len() / 2]
        } else {
            (tempos[tempos.len() / 2 - 1] + tempos[tempos.len() / 2]) / 2.0
        };
        (tempos[0], tempos[tempos.len() - 1], median, tempos[0])
    };
    let constant_tempo = bpm_max - bpm_min < f64::EPSILON;

    let first_beat_ms = beats.first().map(|b| b.time_ms).unwrap_or(0);
    let last_beat_ms = beats.last().map(|b| b.time_ms).unwrap_or(0);
    let bpm_implied_from_times = if beats.len() >= 2 && last_beat_ms > first_beat_ms {
        let span_s = (last_beat_ms - first_beat_ms) as f64 / 1000.0;
        Some((beats.len() - 1) as f64 * 60.0 / span_s)
    } else {
        None
    };
    // tempo 字段 vs 拍距隐含 BPM 的最大相对偏差（%）。
    let max_tempo_time_relative_error_pct = match bpm_implied_from_times {
        Some(implied) if implied > 0.0 => {
            let worst = tempos
                .iter()
                .map(|t| ((t - implied) / implied).abs() * 100.0)
                .fold(0.0f64, f64::max);
            worst
        }
        _ => 0.0,
    };

    AnlzBeatGrid {
        beat_count: beats.len(),
        bpm_first,
        bpm_median,
        bpm_min,
        bpm_max,
        bpm_implied_from_times,
        first_beat_ms,
        last_beat_ms,
        constant_tempo,
        max_tempo_time_relative_error_pct,
        head_beats: beats.iter().take(8).cloned().collect(),
        all_beats: beats,
    }
}

fn cue_list_from(cl: &rekordcrate::anlz::CueList) -> AnlzCueList {
    let list = match cl.list_type {
        rekordcrate::anlz::CueListType::MemoryCues => "memory",
        rekordcrate::anlz::CueListType::HotCues => "hot",
    };
    let cues: Vec<AnlzCue> = cl
        .cues
        .iter()
        .map(|c| AnlzCue {
            hot_cue: c.hot_cue,
            kind: cue_type_name(&c.cue_type),
            time_ms: c.time,
            loop_ms: c.loop_time,
            comment: None,
        })
        .collect();
    cue_counts(list, "PCOB", cues)
}

fn extended_cue_list_from(ecl: &rekordcrate::anlz::ExtendedCueList) -> AnlzCueList {
    let list = match ecl.list_type {
        rekordcrate::anlz::CueListType::MemoryCues => "memory",
        rekordcrate::anlz::CueListType::HotCues => "hot",
    };
    let cues: Vec<AnlzCue> = ecl
        .cues
        .iter()
        .map(|c| AnlzCue {
            hot_cue: c.hot_cue,
            kind: cue_type_name(&c.cue_type),
            time_ms: c.time,
            loop_ms: c.loop_time,
            comment: Some(c.comment.to_string()),
        })
        .collect();
    cue_counts(list, "PCO2", cues)
}

fn cue_type_name(t: &rekordcrate::anlz::CueType) -> String {
    match t {
        rekordcrate::anlz::CueType::Point => "point",
        rekordcrate::anlz::CueType::Loop => "loop",
    }
    .to_string()
}

fn cue_counts(list: &str, section: &str, cues: Vec<AnlzCue>) -> AnlzCueList {
    let point_count = cues.iter().filter(|c| c.kind == "point").count();
    let loop_count = cues.iter().filter(|c| c.kind == "loop").count();
    AnlzCueList {
        list: list.to_string(),
        section: section.to_string(),
        cue_count: cues.len(),
        point_count,
        loop_count,
        cues,
    }
}
