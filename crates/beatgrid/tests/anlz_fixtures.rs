//! ANLZ 解析测试：合成夹具（字节级，含边界）+ 真机副本（如果本机存在）。
//!
//! 真机副本来源：把真库里的 `ANLZ*.DAT` 复制到 owned 测试目录（只读源、副本在测试侧），
//! 由环境变量 `HUAIDJ_BEATGRID_REAL_ANLZ` 指定（示例：`D:/mixtape-tests/beatgrid-anlz-fixtures`）；
//! 未设置时该用例响亮跳过。

use huaidj_beatgrid::anlz::{self, parse_anlz_bytes, parse_anlz_file, parse_track_dir};
use huaidj_beatgrid::synthetic::synthetic_anlz_bytes;
use std::path::{Path, PathBuf};

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "huaidj-beatgrid-test-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("mkdir temp");
    d
}

/// 合成夹具：128.00 BPM、16 拍、首拍 500ms、拍距 468ms、1 内存点 + 1 热 Cue。
#[test]
fn synthetic_fixture_parses_with_exact_fields() {
    let bytes = synthetic_anlz_bytes(128.0, 16, 500, 468, 1, 1);
    let info = parse_anlz_bytes(&bytes).expect("parse synthetic ANLZ");

    assert_eq!(
        info.sections,
        vec!["PPTH", "PQTZ", "PCOB", "PCOB"],
        "小节顺序应与合成器一致"
    );
    assert_eq!(info.analysis_path.as_deref(), Some("C:/Music/selftest.wav"));

    let grid = info.beat_grid.as_ref().expect("beat grid");
    assert_eq!(grid.beat_count, 16);
    assert!((grid.bpm_median - 128.0).abs() < 1e-9, "bpm = {}", grid.bpm_median);
    assert!(grid.constant_tempo, "合成拍格应为常数速度");
    assert_eq!(grid.first_beat_ms, 500);
    assert_eq!(grid.last_beat_ms, 500 + 15 * 468);
    // 拍距 468ms ⇒ 隐含 BPM ≈ 128.2，tempo 字段 128.00，两者相差 < 0.2%（自洽性检查项）。
    let implied = grid.bpm_implied_from_times.expect("implied bpm");
    assert!((implied - 128.205).abs() < 0.05, "implied = {implied}");
    assert!(grid.max_tempo_time_relative_error_pct < 0.2);

    // Cue：PCOB(0)=内存点 1 条，PCOB(1)=热 Cue 1 条。
    assert_eq!(info.memory_cue_count(), 1);
    assert_eq!(info.hot_cue_count(), 1);
    let hot = info
        .cue_lists
        .iter()
        .find(|l| l.list == "hot")
        .expect("hot list");
    assert_eq!(hot.cues[0].hot_cue, 1);
    assert_eq!(hot.cues[0].time_ms, 500);
    assert!(info.warnings.is_empty(), "warnings: {:?}", info.warnings);
}

/// 边界夹具：0 拍（空拍格）+ 0 Cue —— 解析必须成功而不是崩溃。
#[test]
fn synthetic_empty_grid_and_cues_parse() {
    let bytes = synthetic_anlz_bytes(0.0, 0, 0, 0, 0, 0);
    let info = parse_anlz_bytes(&bytes).expect("parse empty synthetic ANLZ");
    let grid = info.beat_grid.as_ref().expect("beat grid section present");
    assert_eq!(grid.beat_count, 0);
    assert_eq!(grid.bpm_median, 0.0);
    assert!(grid.bpm_implied_from_times.is_none());
    assert_eq!(info.memory_cue_count(), 0);
    assert_eq!(info.hot_cue_count(), 0);
}

/// 真机命名（`ANLZ0001.DAT`）写盘后，`parse_track_dir` / `parse_anlz_file` 都能读到。
#[test]
fn track_dir_with_anlz0001_dat_is_discovered() {
    let dir = temp_dir("anlz0001");
    let bytes = synthetic_anlz_bytes(124.0, 8, 100, 484, 2, 0);
    std::fs::write(dir.join("ANLZ0001.DAT"), &bytes).expect("write fixture");

    let files = anlz::anlz_files_in(&dir).expect("list anlz files");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file_name().unwrap().to_string_lossy(), "ANLZ0001.DAT");

    let (parsed, errors) = parse_track_dir(&dir).expect("parse track dir");
    assert!(errors.is_empty());
    assert_eq!(parsed.len(), 1);
    let g = parsed[0].beat_grid.as_ref().expect("grid");
    assert_eq!(g.beat_count, 8);
    assert!((g.bpm_first - 124.0).abs() < 1e-9);
    assert_eq!(parsed[0].memory_cue_count(), 2);

    let single = parse_anlz_file(&files[0]).expect("parse single file");
    assert_eq!(single.byte_len, bytes.len() as u64);
    assert_eq!(single.file_name, "ANLZ0001.DAT");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 截断夹具：文件被砍掉一半时必须报错（而不是返回错误数据）。
#[test]
fn truncated_fixture_reports_error() {
    let bytes = synthetic_anlz_bytes(128.0, 16, 500, 468, 1, 1);
    let truncated = &bytes[..bytes.len() / 2];
    let err = parse_anlz_bytes(truncated);
    assert!(err.is_err(), "截断文件必须解析失败");
}

/// 未改动源字节：解析只读，不修改输入缓冲。
#[test]
fn parse_does_not_mutate_input() {
    let bytes = synthetic_anlz_bytes(120.0, 4, 0, 500, 1, 1);
    let copy = bytes.clone();
    let _ = parse_anlz_bytes(&bytes).expect("parse");
    assert_eq!(bytes, copy, "解析不得修改输入字节");
}

/// 扩展 Cue 表（PCO2）：解析出注释并与基础 PCOB 区分开。
#[test]
fn pco2_extended_cues_parse_with_comment() {
    use huaidj_beatgrid::synthetic::synthetic_anlz_bytes_with_pco2;
    let bytes = synthetic_anlz_bytes_with_pco2(126.0, 8, 240, 476, 2, "intro cue");
    let info = parse_anlz_bytes(&bytes).expect("parse with PCO2");
    assert!(info.sections.contains(&"PCO2".to_string()));
    let ext = info
        .cue_lists
        .iter()
        .find(|l| l.section == "PCO2")
        .expect("PCO2 list");
    assert_eq!(ext.list, "memory");
    assert_eq!(ext.cue_count, 2);
    assert_eq!(ext.cues[0].comment.as_deref(), Some("intro cue"));
    assert_eq!(ext.cues[1].time_ms, 240 + 476);
}

/// 真机副本夹具（可选）：复制自 `share/PIONEER/USBANLZ`，源只读。
#[test]
fn real_anlz_copy_parses() {
    let Ok(dir) = std::env::var("HUAIDJ_BEATGRID_REAL_ANLZ") else {
        eprintln!(
            "SKIPPED real_anlz_copy_parses: HUAIDJ_BEATGRID_REAL_ANLZ is not set (owned copy of real ANLZ*.DAT files; example: D:\\mixtape-tests\\beatgrid-anlz-fixtures)"
        );
        return;
    };
    let dir = PathBuf::from(dir);
    if !dir.is_dir() {
        eprintln!(
            "跳过 real_anlz_copy_parses：未找到真机副本目录 {}（设置 HUAIDJ_BEATGRID_REAL_ANLZ 以启用）",
            dir.display()
        );
        return;
    }
    let mut checked = 0usize;
    for entry in std::fs::read_dir(&dir).expect("read fixture dir") {
        let p = entry.expect("entry").path();
        if !p.is_file() {
            continue;
        }
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        if !name.to_ascii_uppercase().starts_with("ANLZ") {
            continue;
        }
        let info = parse_anlz_file(&p).expect("parse real ANLZ copy");
        let grid = info.beat_grid.as_ref().expect("真机 ANLZ 应有 PQTZ");
        assert!(grid.beat_count > 100, "{name}: beat_count={}", grid.beat_count);
        assert!(
            (40.0..=250.0).contains(&grid.bpm_median),
            "{name}: 库内 BPM 不合理: {}",
            grid.bpm_median
        );
        assert!(info.analysis_path.is_some(), "{name}: 应有 PPTH");
        // 全量拍点必须严格递增（rekordbox 常数速度拍格）。
        let beats = &grid.all_beats;
        for w in beats.windows(2) {
            assert!(w[1].time_ms > w[0].time_ms, "{name}: 拍点非递增");
        }
        checked += 1;
    }
    assert!(checked > 0, "副本目录里没有找到任何 ANLZ 文件: {}", dir.display());
    eprintln!("real_anlz_copy_parses: 校验了 {checked} 个真机副本文件");
}

/// 目录名 → UUID 的还原（`<3位>/<其余>`）。
#[test]
fn uuid_reconstruction_matches_real_layout() {
    let root = Path::new("X:/USBANLZ");
    let dir = Path::new("X:/USBANLZ/411/d44a9-2be4-45de-a964-b4c611e139a5");
    let uuid = anlz::track_uuid_from_dir(root, dir).expect("uuid");
    assert_eq!(uuid, "411d44a9-2be4-45de-a964-b4c611e139a5");
}
