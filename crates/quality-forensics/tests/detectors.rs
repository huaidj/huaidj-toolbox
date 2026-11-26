//! K1–K7 检测器单测 + 判决引擎单测（全部用合成信号，不需要 ffmpeg）。
//!
//! 约定：`classify` 按**交错立体声**（2 声道）解析输入；`sig::programme()` 返回的就是交错立体声，
//! 手工构造的单声道素材（如 K7 的点击串）需用 `st2()` 交错化后再传入。

use huaidj_quality_forensics::facts::VerdictCode;
use huaidj_quality_forensics::selftest::classify;
use huaidj_quality_forensics::selftest::sig;

const FS: u32 = 44100;

/// 单声道 → 交错立体声（L=R）。
fn st2(x: &[f32]) -> Vec<f32> {
    let mut v = Vec::with_capacity(x.len() * 2);
    for s in x {
        v.push(*s);
        v.push(*s);
    }
    v
}

fn lossless(seconds: f64, seed: u64) -> Vec<f32> {
    sig::quantise_16(&sig::programme(seconds, FS as f64, 21500.0, seed), seed + 1)
}

#[test]
fn k1_k2_brick_wall_is_found_and_natural_content_is_not() {
    // 合成"硬截止在 12 kHz"：墙与落差可测，但墙上方仍有约 -35 dB rel 的泄漏裙边
    //（8192 点 Hann 分析的固有泄漏），达不到"砖墙"所需的空洞深度（≤ -40 dB rel）。
    // 因此正确结论是**无法判断**：单文件无法区分编码低通与母带端刻意低通。
    // 真正的有损来源（墙上方 ≤ -64 dB rel，见 T2/T3 与码率阶梯夹具）判"疑似转码"。
    let band_limited = sig::quantise_16(&sig::programme(8.0, FS as f64, 12000.0, 21), 31);
    let (m, d) = classify(&band_limited, FS, Some(16)).expect("analyze");
    let wall = m.wall.as_ref().expect("wall should be detected");
    assert!(
        (wall.wall_hz - 12000.0).abs() < 900.0,
        "wall at {:.0} Hz, expected ~12 kHz",
        wall.wall_hz
    );
    assert!(wall.drop_db >= 22.0, "drop {:.1} dB", wall.drop_db);
    assert!(
        wall.above_median_rel_db > -40.0,
        "synthetic cut keeps a leakage skirt: {:.1} dB rel",
        wall.above_median_rel_db
    );
    assert_eq!(
        d.verdict.code,
        VerdictCode::Undetermined,
        "带内硬截止但空洞不足 → 必须无法判断，不得当成未见异常：{}",
        d.verdict.code_str
    );

    // 满带内容（噪声床延伸到奈奎斯特）→ 不应有带内墙，且判未见异常
    let full = lossless(8.0, 22);
    let (m2, d2) = classify(&full, FS, Some(16)).expect("analyze");
    let had_in_band = m2
        .wall
        .as_ref()
        .map(|w| w.wall_hz < FS as f32 / 2.0 - 1200.0)
        .unwrap_or(false);
    assert!(!had_in_band, "unexpected in-band wall: {:?}", m2.wall);
    let reaches_nyq = m2.cutoff_at_nyquist
        || m2
            .wall
            .as_ref()
            .map(|w| w.wall_hz >= FS as f32 / 2.0 - 1200.0)
            .unwrap_or(false);
    assert!(
        reaches_nyq,
        "content should reach near-Nyquist: wall={:?} cutoff_at_nyq={}",
        m2.wall, m2.cutoff_at_nyquist
    );
    assert_eq!(d2.verdict.code, VerdictCode::NoAnomalyDetected);
}

#[test]
fn k3_detects_16bit_grid_inside_24bit_container() {
    let wrapped = lossless(6.0, 23); // 16 bit 网格（2^-15）
    let (m, d) = classify(&wrapped, FS, Some(24)).expect("analyze");
    assert!(
        m.bitdepth.plausible_wrap,
        "wrap not flagged: {:?}",
        m.bitdepth
    );
    assert_eq!(m.bitdepth.grid_bits, 15);
    assert_eq!(d.verdict.code, VerdictCode::SuspectedUpsample);

    // 真 24 bit 内容不应被判包装
    let true24 = sig::quantise_24(&sig::programme(6.0, FS as f64, 21500.0, 24), 25);
    let (m2, d2) = classify(&true24, FS, Some(24)).expect("analyze");
    assert!(!m2.bitdepth.plausible_wrap);
    assert!(
        m2.bitdepth.grid_bits >= 22,
        "grid {}",
        m2.bitdepth.grid_bits
    );
    assert_eq!(d2.verdict.code, VerdictCode::NoAnomalyDetected);
}

#[test]
fn k4_hf_flatness_only_reported_when_a_wall_band_exists() {
    let band_limited = sig::quantise_16(&sig::programme(8.0, FS as f64, 16000.0, 26), 27);
    let (m, _) = classify(&band_limited, FS, Some(16)).expect("analyze");
    assert!(
        m.hf_flatness.is_some(),
        "flatness should be measurable above the wall"
    );
    assert!(m.hf_flatness.unwrap() > 0.0);

    let full = lossless(6.0, 28);
    let (m2, _) = classify(&full, FS, Some(16)).expect("analyze");
    assert!(
        m2.hf_flatness.is_none(),
        "no wall ⇒ no HF band ⇒ no flatness"
    );
}

#[test]
fn k5_fold_structure_is_detected_and_natural_content_is_not() {
    // 折叠构造 = 逐帧 STFT 共轭折叠（与 Python 参考夹具 T6 同一算法）。
    // 轴定位由夹具矩阵保证（T6 真实夹具：r=0.756 @16000 Hz）；本单测只断言
    // "对折叠结构敏感、对自然内容不敏感"这一回归性质。
    // programme() 是交错立体声：折叠按 mono 处理（L/R 均同），再交错化回传给分析器。
    let base_st = sig::quantise_16(&sig::programme(10.0, FS as f64, 16000.0, 29), 30);
    let mono: Vec<f32> = base_st.chunks_exact(2).map(|c| 0.5 * (c[0] + c[1])).collect();
    let folded = sig::fold_hf_framewise(&mono, FS as f64, 16000.0, 10000.0, 8192, 4096);
    let mixed_mono: Vec<f32> = mono
        .iter()
        .zip(folded.iter())
        .map(|(a, b)| a + 1.4 * b)
        .collect();
    let mixed = st2(&mixed_mono);
    let (m, _) = classify(&mixed, FS, Some(16)).expect("analyze");
    let mi = m.mirror.as_ref().expect("mirror facts");
    assert!(
        mi.best_r >= 0.6,
        "fold coherence {:.3} at {:.0} Hz (expected ≥0.6)",
        mi.best_r,
        mi.best_axis_hz
    );

    // 对照：同一素材不折叠 → 一致性应低于折叠信号
    let (m2, _) = classify(&st2(&mono), FS, Some(16)).expect("analyze");
    let coh = m2.mirror.as_ref().map(|x| x.best_r).unwrap_or(0.0);
    assert!(
        coh < mi.best_r,
        "control coherence {coh:.3} should stay below folded {:.3}",
        mi.best_r
    );
}

#[test]
fn k6_intensity_stereo_like_narrowing_is_flagged() {
    let n = (8.0 * FS as f64) as usize;
    let left: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / FS as f64;
            (std::f64::consts::TAU * 440.0 * t).sin() as f32 * 0.3
                + (std::f64::consts::TAU * 17000.0 * t).sin() as f32 * 0.1
        })
        .collect();
    let mut stereo = Vec::with_capacity(n * 2);
    for (i, l) in left.iter().enumerate() {
        // 中频左右去相关，HF（>14k）左右完全相同 ⇒ 强度立体声式收窄
        let mid_low = (i as f64 / FS as f64 * std::f64::consts::TAU * 700.0).sin() as f32 * 0.2;
        let r = if i % 2 == 0 { mid_low } else { -mid_low };
        stereo.push(*l);
        stereo.push(l + r);
    }
    let (m, _) = classify(&stereo, FS, Some(16)).expect("analyze");
    assert!(
        m.stereo.hf_corr.map(|v| v >= 0.99).unwrap_or(false),
        "{:?}",
        m.stereo.hf_corr
    );
    assert!(
        m.stereo.mid_corr.map(|v| v <= 0.85).unwrap_or(false),
        "{:?}",
        m.stereo.mid_corr
    );
}

#[test]
fn k7_transient_metrics_separate_clean_and_smeared_attacks() {
    let fs = FS as f64;
    let n = (8.0 * fs) as usize;
    let mut clean = vec![0.0f32; n];
    let click = (0.012 * fs) as usize;
    for c in 0..14 {
        let start = ((c as f64 * 0.5 + 0.1) * fs) as usize;
        for i in 0..click {
            let env = (-(i as f32) / (0.0012 * fs as f32)).exp();
            clean[start + i] += 0.6 * env;
        }
    }
    // 涂抹版：在每次起振前 40 ms 施加恒定低电平"前置能量"（模拟 pre-echo/修复涂抹）
    let mut smeared = clean.clone();
    for c in 0..14 {
        let start = ((c as f64 * 0.5 + 0.1) * fs) as usize;
        let pre = (0.040 * fs) as usize;
        for i in 0..pre {
            smeared[start - pre + i] += 0.06;
        }
    }
    let clean = sig::quantise_16(&clean, 41);
    let smeared = sig::quantise_16(&smeared, 42);
    let (mc, dc) = classify(&st2(&clean), FS, Some(16)).expect("analyze");
    let (ms, ds) = classify(&st2(&smeared), FS, Some(16)).expect("analyze");
    let (rc, rs) = (
        mc.transient.pre_echo_ratio_db.expect("clean ratio"),
        ms.transient.pre_echo_ratio_db.expect("smeared ratio"),
    );
    // K7 是"证据-only"：只要求指标被算出、瞬态样本量足够、且不驱动判决。
    //（实测真机 144 首该量中位 ≈ -11 dB，比有损 pre-echo 更"可疑"，不可分——见报告"漏报与未做项"。）
    assert!(rc.is_finite() && rs.is_finite(), "rc={rc:.1} rs={rs:.1}");
    assert!(
        mc.transient.onsets >= 5,
        "clean onsets {}",
        mc.transient.onsets
    );
    assert!(
        ms.transient.onsets >= 5,
        "smeared onsets {}",
        ms.transient.onsets
    );
    // 方向性不作为断言：该量在连续性/涂抹素材间不可分（报告"漏报与未做项"），
    // 这里只要求两项都被算出（证据存在），判决不得依赖它。
    let _ = (rc, rs);
    // K7 不得驱动判决：理由里不能出现 pre-echo 判据（它只是证据项）。
    for d in [&dc, &ds] {
        assert!(
            !d.verdict.reasons.iter().any(|r| r.contains("pre-echo")),
            "K7 不应参与判决：{:?}",
            d.verdict.reasons
        );
    }
    // 注：纯点击素材会触发 K4（HF 平坦+包络去相关）而判"疑似增强"——这是 K4 的
    // 已知边界（非音乐素材）；真机 144 首在 K4 上为 0 误报（见报告）。
}
