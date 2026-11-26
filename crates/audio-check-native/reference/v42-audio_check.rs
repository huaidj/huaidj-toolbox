//! Read-only DJ audio checks; decoded facts and health never certify a master.
use crate::conversion_quality::Quality;
use crate::{
    conversion_cancel as cancel, conversion_execute as execute, conversion_report as report,
    cover_sync as guard,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

pub const ENGINE_SHA256: &str = "560156e003abea506ccbfba733985c774310b20d045bcb27909cc4a10a53b4d3";
const MAX_FILES: usize = 10000;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckRow {
    pub path: PathBuf,
    pub sha256: Option<String>,
    pub title: String,
    pub artist: String,
    pub quality: Option<Quality>,
    pub health: DecodeHealth,
    pub priority: String,
    pub reason: String,
    pub warnings: Vec<String>,
    pub audio_streams: Option<usize>,
    pub checked_stream: Option<usize>,
    pub ai_processing: String,
    pub master_source: String,
    #[serde(default)]
    pub tags: crate::conversion_metadata::Tags,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct ScanReport {
    pub schema: String,
    pub run_id: String,
    pub started_at: String,
    pub ended_at: String,
    pub state: String,
    pub requested: usize,
    pub checked: usize,
    pub cancelled: bool,
    pub engine_sha256: String,
    pub rows: Vec<CheckRow>,
    pub source_writes: u64,
    pub database_writes: u64,
    pub network_requests: u64,
    pub limitations: String,
    #[serde(default)]
    pub input_warnings: Vec<String>,
    #[serde(default)]
    pub local_alternatives: Vec<CheckRow>,
    #[serde(default)]
    pub local_matches: Vec<crate::audio_workflow::LocalMatch>,
}
#[derive(Default, Clone)]
pub struct ScanOptions {
    pub conversion_reports: Vec<PathBuf>,
    pub local_directories: Vec<PathBuf>,
}
fn brief(value: impl ToString) -> String {
    value.to_string().chars().take(4096).collect()
}
pub(crate) fn file_sha(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut bytes = [0_u8; 65536];
    loop {
        cancel::checkpoint()?;
        let count = file.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        digest.update(&bytes[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}
fn empty_health(integrity: Integrity, note: impl ToString) -> DecodeHealth {
    DecodeHealth {
        integrity,
        decoded_seconds: None,
        declared_seconds: None,
        peak_dbfs: None,
        rms_dbfs: None,
        clipped_samples: 0,
        samples: 0,
        note: brief(note),
    }
}
fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}
fn encrypted(path: &Path) -> bool {
    matches!(
        extension(path).as_str(),
        "ncm"
            | "qmc"
            | "qmc0"
            | "qmc3"
            | "qmcflac"
            | "mgg"
            | "mflac"
            | "kgm"
            | "kgma"
            | "kgg"
            | "kwm"
    )
}
fn relevant(path: &Path) -> bool {
    encrypted(path)
        || matches!(
            extension(path).as_str(),
            "mp3"
                | "mp2"
                | "flac"
                | "wav"
                | "aif"
                | "aiff"
                | "m4a"
                | "aac"
                | "ogg"
                | "opus"
                | "wma"
                | "wv"
                | "caf"
                | "ape"
                | "tta"
                | "mka"
        )
}
pub(crate) fn local_path(path: &Path) -> Result<()> {
    let value = path.to_string_lossy();
    ensure!(
        !(value.starts_with("\\\\") && !value.starts_with("\\\\?\\"))
            && !value.starts_with("//")
            && !value.to_ascii_lowercase().starts_with("\\\\?\\unc\\"),
        "只读扫描接受本机路径，不读取网络共享"
    );
    #[cfg(windows)]
    {
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()?.join(path)
        };
        let text = absolute.to_string_lossy();
        let plain = text.trim_start_matches("\\\\?\\");
        ensure!(plain.as_bytes().get(1) == Some(&b':'), "无法核实本机盘符");
        let root: Vec<u16> = format!("{}\\", &plain[..2])
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let kind = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) };
        ensure!(
            matches!(kind, 2 | 3 | 5 | 6),
            "网络盘或未知驱动器不作为本机扫描目录"
        );
    }
    Ok(())
}
fn collect(path: &Path, files: &mut BTreeSet<PathBuf>) -> Result<()> {
    cancel::checkpoint()?;
    local_path(path)?;
    guard::no_links(path)?;
    if path.is_file() {
        files.insert(path.canonicalize()?);
    } else {
        ensure!(path.is_dir(), "输入路径不存在");
        let mut dirs = vec![path.to_path_buf()];
        let mut entries = 0_usize;
        while let Some(dir) = dirs.pop() {
            cancel::checkpoint()?;
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                entries += 1;
                ensure!(entries <= 200000, "目录项目超过扫描上限，请缩小范围");
                let p = entry.path();
                guard::no_links(&p)?;
                if p.is_dir() {
                    dirs.push(p);
                } else if p.is_file() && relevant(&p) {
                    files.insert(p.canonicalize()?);
                }
                ensure!(files.len() <= MAX_FILES, "一次最多检查一万首，请分批");
            }
        }
    }
    ensure!(files.len() <= MAX_FILES, "一次最多检查一万首，请分批");
    Ok(())
}
fn streams(stderr: &[u8]) -> Option<usize> {
    let text = String::from_utf8_lossy(stderr);
    let input = text.split("Output #").next()?;
    let count = input
        .lines()
        .filter(|line| line.trim_start().starts_with("Stream #0:") && line.contains("Audio:"))
        .count();
    (count > 0).then_some(count)
}
fn declared_seconds(path: &Path, q: &Quality) -> Option<f64> {
    // RFC 9639 STREAMINFO: total samples is the low 36 bits of bytes 18..26.
    if q.codec == "flac" {
        let mut header = [0_u8; 42];
        let mut file = fs::File::open(path).ok()?;
        file.read_exact(&mut header).ok()?;
        if &header[..4] == b"fLaC" && header[4] & 0x7f == 0 && header[5..8] == [0, 0, 34] {
            let packed = u64::from_be_bytes(header[18..26].try_into().ok()?);
            let rate = (packed >> 44) as u32;
            let samples = packed & 0x0f_ffff_ffff;
            if rate == q.sample_rate && samples > 0 {
                return Some(samples as f64 / rate as f64);
            }
        }
    }
    q.duration_seconds
}
fn decode(
    path: &Path,
    engine: &Path,
    quality: Option<&Quality>,
) -> Result<(DecodeHealth, Option<usize>)> {
    let mut args: Vec<OsString> = [
        "-hide_banner",
        "-nostdin",
        "-v",
        "info",
        "-xerror",
        "-err_detect",
        "explode",
        "-i",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    args.push(path.into());
    args.extend(
        [
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-c:a",
            "pcm_f64le",
            "-f",
            "f64le",
            "-",
        ]
        .iter()
        .map(OsString::from),
    );
    let (success, stats, stderr) = execute::capture_stream_timeout(
        engine,
        &args,
        |reader| pcm_stats(reader),
        Some(std::time::Duration::from_secs(900)),
    )?;
    let stream_count = streams(&stderr);
    if !success {
        return Ok((
            empty_health(Integrity::Failed, String::from_utf8_lossy(&stderr)),
            stream_count,
        ));
    }
    let Some(q) = quality else {
        return Ok((
            empty_health(
                Integrity::Unknown,
                "完成 PCM 解码，但缺少可核实的编码/时长事实",
            ),
            stream_count,
        ));
    };
    ensure!(
        stats.samples % q.channels as u64 == 0,
        "尾部 PCM 声道样本不完整"
    );
    let seconds = stats.samples as f64 / q.channels as f64 / q.sample_rate as f64;
    let declared = declared_seconds(path, q);
    let truncated =
        declared.is_some_and(|declared| declared - seconds > 0.5_f64.max(declared * 0.01));
    let db = |value: f64| (value > 0.0).then(|| 20.0 * value.log10());
    Ok((DecodeHealth {
        integrity:if truncated {Integrity::Truncated} else {Integrity::Complete},
        decoded_seconds:Some(seconds), declared_seconds:declared, peak_dbfs:db(stats.peak), rms_dbfs:db((stats.sum_squares/stats.samples as f64).sqrt()),
        clipped_samples:stats.clipped, samples:stats.samples,
        note:if truncated {"全曲解码时长明显短于声明/包时长，需检查截断或错误声明"} else {"首音频流从头到尾解码；保留采样率/声道及浮点过载。峰值/响度为健康事实，不判母带来源；未测真峰值或 LUFS"}.into(),
    },stream_count))
}
fn check_one(path: &Path, engine: &Path) -> Result<CheckRow> {
    let _lease = report::lease(path)?;
    let sha = file_sha(path)?;
    let mut row = CheckRow {
        path: path.into(),
        sha256: Some(sha.clone()),
        title: path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .take(512)
            .collect(),
        artist: String::new(),
        quality: None,
        health: empty_health(Integrity::Unknown, "未执行"),
        priority: "Unknown".into(),
        reason: String::new(),
        warnings: Vec::new(),
        audio_streams: None,
        checked_stream: None,
        ai_processing: "Unknown".into(),
        master_source: "Unknown".into(),
        tags: Default::default(),
    };
    if encrypted(path) {
        row.health = empty_health(
            Integrity::Unsupported,
            "加密容器请先由转换器解包；自测不修改或解包源文件",
        );
    } else {
        match crate::conversion_quality::inspect(path, engine) {
            Ok(mut q) => {
                match crate::conversion_quality::recorded_lossy(path, &sha) {
                    Ok(ancestry) => {
                        q.known_lossy_source_codec = ancestry;
                        q.explain_ancestry();
                    }
                    Err(e) => row.warnings.push(brief(format!("质量记录未采用：{e}"))),
                }
                row.quality = Some(q);
            }
            Err(e) => {
                if e.is::<cancel::Cancelled>() {
                    return Err(e);
                }
                row.warnings.push(brief(format!("编码事实未能读取：{e}")));
            }
        }
        match decode(path, engine, row.quality.as_ref()) {
            Ok((health, count)) => {
                row.health = health;
                row.audio_streams = count;
                row.checked_stream = Some(0);
            }
            Err(e) => {
                if e.is::<cancel::Cancelled>() {
                    return Err(e);
                }
                let integrity = if e.is::<execute::AudioTimeout>() {
                    Integrity::Unknown
                } else {
                    Integrity::Failed
                };
                row.health = empty_health(integrity, e);
            }
        }
        if row.audio_streams.is_some_and(|n| n > 1) {
            row.warnings
                .push("包含多个音频流；仅第一个完成检测，其余流未验证".into());
            if row.health.integrity == Integrity::Complete {
                row.health.integrity = Integrity::Unknown;
                row.health.note += "；首流完成不代表整个多流文件完整";
            }
        }
        match crate::conversion_metadata::read(engine, path, false) {
            Ok(tags) => {
                if let Some(title) = tags.get("title") {
                    row.title = title.chars().take(512).collect();
                }
                if let Some(artist) = tags.get("artist") {
                    row.artist = artist.chars().take(512).collect();
                }
                row.tags = tags
                    .into_iter()
                    .filter(|(name, _)| {
                        matches!(
                            name.as_str(),
                            "title"
                                | "artist"
                                | "album"
                                | "album_artist"
                                | "track"
                                | "disc"
                                | "date"
                                | "genre"
                                | "isrc"
                                | "remixer"
                                | "comment"
                        )
                    })
                    .map(|(name, value)| (name, value.chars().take(1024).collect()))
                    .collect();
            }
            Err(e) => {
                if e.is::<cancel::Cancelled>() {
                    return Err(e);
                }
                row.warnings
                    .push("元数据未能读取，使用文件名；购买版本须人工核对".into());
            }
        }
    }
    ensure!(file_sha(path)? == sha, "检测期间文件变化，结果作废");
    let (priority, reason) = priority(row.quality.as_ref(), &row.health.integrity);
    row.priority = priority.into();
    row.reason = reason.into();
    Ok(row)
}
pub fn scan(
    inputs: &[PathBuf],
    engine: &Path,
    out: &Path,
    progress: impl FnMut(usize, usize, &CheckRow),
) -> Result<PathBuf> {
    scan_with_options(inputs, engine, out, ScanOptions::default(), progress)
}
pub fn scan_with_options(
    inputs: &[PathBuf],
    engine: &Path,
    out: &Path,
    options: ScanOptions,
    mut progress: impl FnMut(usize, usize, &CheckRow),
) -> Result<PathBuf> {
    ensure!(!inputs.is_empty(), "请添加待检测音频或目录");
    local_path(engine)?;
    local_path(out)?;
    guard::no_links(engine)?;
    let _engine_lease = report::lease(engine)?;
    ensure!(
        file_sha(engine)? == ENGINE_SHA256,
        "FFmpeg 缺失、损坏或被替换；请完整解压受验证发行包"
    );
    ensure!(
        out.is_absolute() && !out.exists(),
        "报告必须使用新的绝对目录，不覆盖已有内容"
    );
    guard::no_links(out)?;
    // Windows canonical paths have a verbatim prefix. Compare both sides in the
    // same representation, including when the output directory does not exist.
    let out = out
        .parent()
        .ok_or_else(|| anyhow::anyhow!("报告缺少父目录"))?
        .canonicalize()?
        .join(
            out.file_name()
                .ok_or_else(|| anyhow::anyhow!("报告目录名称无效"))?,
        );
    let mut files = BTreeSet::new();
    let mut input_warnings = Vec::new();
    for input in inputs {
        local_path(input)?;
        if input.is_dir() {
            ensure!(
                !out.starts_with(input.canonicalize()?),
                "报告目录须位于待扫描曲库外"
            );
        }
        if crate::audio_inputs::is_playlist(input) {
            let list = crate::audio_inputs::read(input)?;
            input_warnings.extend(list.skipped);
            for path in list.paths {
                collect(&path, &mut files)?;
            }
        } else {
            collect(input, &mut files)?;
        }
    }
    let mut local_files = BTreeSet::new();
    ensure!(
        options.local_directories.len() <= 10 && options.conversion_reports.len() <= 32,
        "备选目录或来源报告过多"
    );
    for dir in &options.local_directories {
        local_path(dir)?;
        ensure!(
            dir.is_dir() && !out.starts_with(dir.canonicalize()?),
            "备选需要本机目录，报告位于备选曲库外"
        );
        collect(dir, &mut local_files)?;
    }
    local_files.retain(|p| !files.contains(p));
    ensure!(
        files.len() + local_files.len() <= MAX_FILES,
        "主曲目与本地备选总计最多一万首"
    );
    let mut evidence = Vec::new();
    for path in &options.conversion_reports {
        local_path(path)?;
        match crate::audio_evidence::load(path) {
            Ok(index) => evidence.push(index),
            Err(e) => input_warnings.push(brief(format!("来源报告未采用：{e}"))),
        }
    }
    ensure!(!files.is_empty(), "没有找到待检查音频");
    let started = chrono::Utc::now().to_rfc3339();
    fs::create_dir(&out)?;
    let mut result=ScanReport {schema:"mixtape.dj-audio-check.v1".into(),run_id:uuid::Uuid::new_v4().to_string(),started_at:started,ended_at:String::new(),state:"Running".into(),requested:files.len(),checked:0,cancelled:false,engine_sha256:ENGINE_SHA256.into(),rows:Vec::new(),source_writes:0,database_writes:0,network_requests:0,input_warnings,local_alternatives:Vec::new(),local_matches:Vec::new(),limitations:"全曲完整性与频谱抽样分别记录；未证明原始母带、AI 加工或真无损。多流仅检查首音频流。没有购买检索、登录或下载；不扫描账户凭据。".into()};
    for path in files {
        let mut row = match cancel::checkpoint().and_then(|_| check_one(&path, engine)) {
            Ok(row) => row,
            Err(e) if e.is::<cancel::Cancelled>() => {
                result.cancelled = true;
                break;
            }
            Err(e) => CheckRow {
                path,
                sha256: None,
                title: String::new(),
                artist: String::new(),
                quality: None,
                health: empty_health(Integrity::Unknown, e),
                priority: "Unknown".into(),
                reason: "读取失败或文件变化，结果不可采用".into(),
                warnings: Vec::new(),
                audio_streams: None,
                checked_stream: None,
                ai_processing: "Unknown".into(),
                master_source: "Unknown".into(),
                tags: Default::default(),
            },
        };
        for index in &evidence {
            crate::audio_evidence::apply(&mut row, index);
        }
        result.checked += 1;
        progress(result.checked, result.requested, &row);
        result.rows.push(row);
    }
    if !result.cancelled {
        for path in local_files {
            match cancel::checkpoint().and_then(|_| check_one(&path, engine)) {
                Ok(row) => result.local_alternatives.push(row),
                Err(e) if e.is::<cancel::Cancelled>() => {
                    result.cancelled = true;
                    break;
                }
                Err(e) => result
                    .input_warnings
                    .push(brief(format!("备选未采用：{e}"))),
            }
        }
        match crate::audio_workflow::local_matches(&result.rows, &result.local_alternatives) {
            Ok(matches) => result.local_matches = matches,
            Err(e) if e.is::<cancel::Cancelled>() => result.cancelled = true,
            Err(e) => result.input_warnings.push(brief(e)),
        }
    }
    result.ended_at = chrono::Utc::now().to_rfc3339();
    result.state = if result.cancelled {
        "Cancelled"
    } else {
        "Completed"
    }
    .into();
    ensure!(
        guard::sha256(engine)? == ENGINE_SHA256,
        "检查引擎变化，拒绝发布结果"
    );
    let path = out.join("audio-check.json");
    let bytes = serde_json::to_vec_pretty(&result)?;
    ensure!(bytes.len() <= 128 * 1024 * 1024, "报告超过允许大小");
    crate::conversion_artwork::write_new(&path, &bytes)?;
    ensure!(
        guard::sha256(&path)? == report::digest(&bytes),
        "自测报告回读失败"
    );
    let page = html(&result);
    ensure!(page.len() <= 128 * 1024 * 1024, "可读报告过大");
    crate::conversion_artwork::write_new(&out.join("audio-check.html"), page.as_bytes())?;
    let csv = csv(&result);
    ensure!(csv.len() <= 128 * 1024 * 1024, "CSV 报告过大");
    crate::conversion_artwork::write_new(&out.join("audio-check.csv"), csv.as_bytes())?;
    Ok(path)
}
fn csv_cell(value: &str) -> String {
    // Quoting alone does not stop Excel formulas in untrusted music tags.
    let mut safe = value.to_string();
    if value.trim_start().starts_with(['=', '+', '-', '@']) || value.starts_with(['\t', '\r', '\n'])
    {
        safe.insert(0, '\'');
    }
    format!("\"{}\"", safe.replace('"', "\"\""))
}
pub(crate) fn share_text(value: &str) -> String {
    let bytes=value.as_bytes();let mut out=String::new();let mut retained=0;let mut i=0;
    while i+2<bytes.len() {
        let boundary=i==0||!bytes[i-1].is_ascii_alphanumeric()&&bytes[i-1]!=b'_';
        if boundary&&bytes[i].is_ascii_alphabetic()&&bytes[i+1]==b':'&&matches!(bytes[i+2],b'\\'|b'/') {
            out.push_str(&value[retained..i]);out.push_str("[本机路径]");i+=3;
            while i<bytes.len()&&!matches!(bytes[i],b'\r'|b'\n'|b'"'|b'\'') {i+=1;}
            retained=i;
        }else{i+=1;}
    }
    out.push_str(&value[retained..]);out
}
pub fn csv(report: &ScanReport) -> String {
    let mut out = String::from(
        "\u{feff}文件名,曲名,艺人,SHA256,编码,采样率,位深,平均码率,完整性,解码秒数,峰值dBFS,优先级,说明,警告,AI加工,母带来源,商品状态,价格状态\r\n",
    );
    for row in &report.rows {
        let q = row.quality.as_ref();
        let fields = vec![
            row.path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            row.title.clone(),
            row.artist.clone(),
            row.sha256.clone().unwrap_or_default(),
            q.map(|q| q.codec.clone()).unwrap_or_default(),
            q.map(|q| q.sample_rate.to_string()).unwrap_or_default(),
            q.and_then(|q| q.bit_depth)
                .map(|v| v.to_string())
                .unwrap_or_default(),
            q.and_then(|q| q.bitrate_kbps)
                .map(|v| format!("{v:.3}"))
                .unwrap_or_default(),
            format!("{:?}", row.health.integrity),
            row.health
                .decoded_seconds
                .map(|v| format!("{v:.6}"))
                .unwrap_or_default(),
            row.health
                .peak_dbfs
                .map(|v| format!("{v:.3}"))
                .unwrap_or_default(),
            row.priority.clone(),
            row.reason.clone(),
            row.warnings.join("；"),
            row.ai_processing.clone(),
            row.master_source.clone(),
            "未检索".into(),
            "未知".into(),
        ];
        out += &fields
            .iter()
            .map(|v| csv_cell(&share_text(v)))
            .collect::<Vec<_>>()
            .join(",");
        out += "\r\n";
    }
    out
}
pub fn html(report: &ScanReport) -> String {
    fn escape(value: &str) -> String {
        share_text(value)
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&#39;")
    }
    let mut out = String::from(
        "<!doctype html><html lang=zh-CN><meta charset=utf-8><title>DJ 音质自测</title><style>body{font:15px system-ui;margin:24px;color:#18202b;background:#f6f7f9}table{border-collapse:collapse;background:white;width:100%}td,th{padding:10px;border:1px solid #cdd2d9;text-align:left;vertical-align:top}a{color:#1656a9}small{color:#596171}</style><h1>DJ 音质自测</h1>",
    );
    out += &format!(
        "<p>状态：{}；已检查 {} / {} 首。扫描只读，无音频、数据库写入或网络请求。</p><p>编码、完整解码和峰值是实测事实；频谱只给提示。AI 加工与原始母带来源未知。正版搜索入口未核实商品或价格，未知价格不计预算。</p><table><tr><th>曲目</th><th>实测编码</th><th>完整性 / 健康</th><th>检查优先级与说明</th><th>正版候选与价格</th></tr>",
        escape(&report.state),
        report.checked,
        report.requested
    );
    for row in &report.rows {
        let facts = row
            .quality
            .as_ref()
            .map(|q| {
                format!(
                    "{} / {} Hz / {} 位 / {} 声道 / {} kbps",
                    q.codec,
                    q.sample_rate,
                    q.bit_depth
                        .map(|b| b.to_string())
                        .unwrap_or_else(|| "未知".into()),
                    q.channels,
                    q.bitrate_kbps
                        .map(|b| format!("{b:.1}"))
                        .unwrap_or_else(|| "未知".into())
                )
            })
            .unwrap_or_else(|| "编码未知".into());
        let health = format!(
            "{:?}；时长 {} 秒；峰值 {} dBFS；削波样本 {}",
            row.health.integrity,
            row.health
                .decoded_seconds
                .map(|v| format!("{v:.3}"))
                .unwrap_or_else(|| "未知".into()),
            row.health
                .peak_dbfs
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "静音或未知".into()),
            row.health.clipped_samples
        );
        let mut links = String::from("价格：未知；尚未核实<br>");
        if matches!(row.priority.as_str(), "P0" | "P1") && !row.title.is_empty() {
            if let Ok(search) = crate::audio_offers::search(
                crate::audio_offers::Query {
                    title: row.title.clone(),
                    artist: row.artist.clone(),
                    duration_seconds: row.quality.as_ref().and_then(|q| q.duration_seconds),
                    territory: "CN".into(),
                },
                false,
            ) {
                for candidate in search.candidates {
                    links += &format!(
                        "<a target=_blank rel=noopener href=\"{}\">{}</a><br>",
                        escape(&candidate.url),
                        escape(&candidate.provider)
                    );
                }
            }
        }
        let note = format!(
            "{}；{}；{}",
            row.reason,
            row.quality
                .as_ref()
                .map(|q| q.assessment.as_str())
                .unwrap_or("来源无法判断"),
            row.warnings.join("；")
        );
        out += &format!(
            "<tr><td>{}<br>{}<br><small>{}</small></td><td>{}</td><td>{}<br><small>{}</small></td><td>{}：{}</td><td>{}</td></tr>",
            escape(&row.title),
            escape(&row.artist),
            escape(&row.path.file_name().unwrap_or_default().to_string_lossy()),
            escape(&facts),
            escape(&health),
            escape(&row.health.note),
            escape(&row.priority),
            escape(&note),
            links
        );
    }
    out += "</table><h2>来源与输入提示</h2>";
    for warning in &report.input_warnings {
        out += &format!("<p>{}</p>", escape(warning));
    }
    out += "<h2>明确选择的本地备选</h2><p>只列候选，不自动认定更好母带，也不替换或移动音频。</p><table><tr><th>备选文件</th><th>匹配状态</th><th>说明</th></tr>";
    for candidate in &report.local_matches {
        out += &format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape(&candidate.file_name),
            escape(&candidate.state),
            escape(&candidate.note)
        );
    }
    out += "</table></html>";
    out
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Integrity {
    Complete,
    Failed,
    Truncated,
    Unknown,
    Unsupported,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecodeHealth {
    pub integrity: Integrity,
    pub decoded_seconds: Option<f64>,
    #[serde(default)]
    pub declared_seconds: Option<f64>,
    pub peak_dbfs: Option<f64>,
    pub rms_dbfs: Option<f64>,
    pub clipped_samples: u64,
    pub samples: u64,
    pub note: String,
}
#[derive(Default, Debug)]
struct PcmStats {
    samples: u64,
    peak: f64,
    sum_squares: f64,
    clipped: u64,
}
fn pcm_stats(mut reader: impl Read) -> Result<PcmStats> {
    let mut stats = PcmStats::default();
    let mut buffer = [0_u8; 65536];
    let mut carry = Vec::with_capacity(8);
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        for byte in &buffer[..count] {
            carry.push(*byte);
            if carry.len() == 8 {
                let value = f64::from_le_bytes(carry.as_slice().try_into()?);
                carry.clear();
                ensure!(value.is_finite(), "解码得到非有限 PCM 数值");
                stats.samples = stats
                    .samples
                    .checked_add(1)
                    .ok_or_else(|| anyhow::anyhow!("音频样本过多"))?;
                ensure!(stats.samples <= 384000 * 8 * 86400_u64, "音频超过 24 小时");
                stats.peak = stats.peak.max(value.abs());
                stats.sum_squares += value * value;
                ensure!(stats.sum_squares.is_finite(), "PCM 能量异常");
                stats.clipped += u64::from(value.abs() >= 1.0);
            }
        }
    }
    ensure!(
        carry.is_empty() && stats.samples > 0,
        "PCM 解码为空或尾部被截断"
    );
    Ok(stats)
}
pub fn priority(quality: Option<&Quality>, integrity: &Integrity) -> (&'static str, &'static str) {
    if matches!(integrity, Integrity::Failed | Integrity::Truncated) {
        return ("P0", "文件完整性异常，先检查或替换文件");
    }
    if *integrity != Integrity::Complete {
        return ("Unknown", "完整性未验证，不判来源或低质");
    }
    let Some(q) = quality else {
        return ("Unknown", "缺少实际编码事实");
    };
    if q.codec_class != "Lossy" && q.known_lossy_source_codec.is_some() {
        return ("P0", "SHA 绑定记录证实有损来源，无损封装不会恢复信息");
    }
    if q.codec_class == "Lossy" {
        return if matches!(q.codec.as_str(), "mp3" | "aac")
            && q.bitrate_kbps.is_some_and(|b| b <= 193.0)
        {
            ("P0", "实测有损编码码率较低，优先试听并查更好版本")
        } else {
            if q.codec == "mp3" && q.bitrate_kbps.is_some_and(|b| b >= 300.0) {
                ("P2", "高码率 MP3 仍属有损；可保留并按需要试听升级")
            } else {
                ("P1", "已确认有损编码，可查同版本无损下载")
            }
        };
    }
    if matches!(q.codec_class.as_str(), "PCM" | "Lossless") {
        if q.assessment.contains("疑似有损转制") {
            return ("P1", "频谱存在转制或低通线索，需要对照；不能据此判假无损");
        }
        if q.active_samples < 1000 && !q.assessment.contains("未见明显") {
            return ("Unknown", "静音或抽样不足，来源未知");
        }
        return ("Pass", "当前编码与完整性可用；AI 加工和原始母带来源未知");
    }
    ("Unknown", "编码类型未能可靠判断")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn float_decode_retains_overload_and_small_samples() {
        let values = [1.25_f64, -0.5, 0.000001, 0.0];
        let bytes: Vec<_> = values.iter().flat_map(|x| x.to_le_bytes()).collect();
        let stats = pcm_stats(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(stats.samples, 4);
        assert_eq!(stats.peak, 1.25);
        assert_eq!(stats.clipped, 1);
        assert!(stats.sum_squares > 1.8125);
    }
    #[test]
    fn malformed_pcm_cannot_pass_integrity() {
        assert!(pcm_stats(std::io::Cursor::new(vec![0; 7])).is_err());
        assert!(pcm_stats(std::io::Cursor::new(f64::NAN.to_le_bytes())).is_err());
    }
    #[test]
    fn integrity_failure_precedes_quality_or_purchase_priority() {
        assert_eq!(priority(None, &Integrity::Failed).0, "P0");
        assert_eq!(priority(None, &Integrity::Unsupported).0, "Unknown");
        assert_eq!(priority(None, &Integrity::Complete).0, "Unknown");
    }
    #[test]
    fn known_lossy_ancestry_is_not_upgraded_by_pcm() {
        let q = Quality {
            codec_class: "PCM".into(),
            codec: "pcm_s24le".into(),
            known_lossy_source_codec: Some("mp3".into()),
            ..Quality::default()
        };
        assert_eq!(priority(Some(&q), &Integrity::Complete).0, "P0");
    }
    #[test]
    fn spectrum_suspicion_never_becomes_a_master_certificate() {
        let mut q = Quality {
            codec_class: "Lossless".into(),
            assessment: "疑似有损转制或人为低通；需试听".into(),
            ..Quality::default()
        };
        assert_eq!(priority(Some(&q), &Integrity::Complete).0, "P1");
        q.assessment = "未见明显转码迹象；母带来源仍无法确认".into();
        assert_eq!(priority(Some(&q), &Integrity::Complete).0, "Pass");
    }
    #[test]
    fn high_rate_mp3_is_optional_p2_and_csv_tags_cannot_execute_formulas() {
        let q = Quality {
            codec: "mp3".into(),
            codec_class: "Lossy".into(),
            bitrate_kbps: Some(319.9),
            ..Quality::default()
        };
        assert_eq!(priority(Some(&q), &Integrity::Complete).0, "P2");
        assert_eq!(csv_cell("=HYPERLINK(\"x\")"), "\"'=HYPERLINK(\"\"x\"\")\"");
        assert_eq!(csv_cell("正常,标签"), "\"正常,标签\"");
        assert_eq!(
            share_text("读取失败 F:\\private user\\song.wav"),
            "读取失败 [本机路径]"
        );
        assert_eq!(
            share_text("https://artist.bandcamp.com/album/a"),
            "https://artist.bandcamp.com/album/a"
        );
    }
}
