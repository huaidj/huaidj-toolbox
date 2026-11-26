//! 合成夹具生成器（测试与 selftest 专用）：字节级 ANLZ 与节拍音。
//!
//! 这里生成的字节完全符合真机 ANLZ 的小节布局（`PMAI` 文件头 + 12 字节小节头
//! `tag/size/total_size` + `size` 区内的小节头数据 + `total_size-size` 区的小节内容），
//! 用于在没有 rekordbox 的环境里验证解析与节拍估计逻辑。真机副本的解析另有集成测试。
//!
//! 形位说明（与真机核对的数值）：
//! - `PPTH`：`size = 16`（12 + 4 字节 `len_path`），内容 = UTF-16BE 路径（含结尾 0x0000）；
//! - `PQTZ`：`size = 24`（12 + 12 字节 unknown1/unknown2/len_beats），内容 = 8 字节/拍；
//! - `PCOB`：`size = 24`（12 + 12 字节 list_type/unknown/len_cues/memory_count），内容 = cue 小节；
//! - `PCO2`：`size = 20`（12 + 8 字节 list_type/len_cues/unknown），内容 = 扩展 cue 小节；
//! - `PCPT`/`PCP2`：12 字节头 + 44/28 字节内容（rekordcrate 的字段顺序）。
//! 真机库里这两类 cue 小节都是空的（0 条 cue，实测 5293 首），因此 cue 夹具只验证解析路径。

/// 小节拼接：`tag + size(12+header_len) + total(size+content) + header_data + content`。
fn section(tag: &[u8; 4], header_len: u32, header_data: &[u8], content: &[u8]) -> Vec<u8> {
    assert_eq!(header_data.len(), header_len as usize, "header_data 长度必须等于 header_len");
    let size = 12 + header_len;
    let total = size + content.len() as u32;
    let mut v = Vec::with_capacity(total as usize);
    v.extend_from_slice(tag);
    v.extend_from_slice(&size.to_be_bytes());
    v.extend_from_slice(&total.to_be_bytes());
    v.extend_from_slice(header_data);
    v.extend_from_slice(content);
    v
}

/// 合成一个 ANLZ0000.DAT 字节串：`PMAI + PPTH + PQTZ + PCOB(内存) + PCOB(热)`。
///
/// * `bpm`：写入 `Beat.tempo`（centi-BPM，四舍五入）；
/// * `beats`：拍点数（0 表示空拍格，用于边界夹具）；
/// * `first_beat_ms` / `beat_step_ms`：首拍位置与拍距（毫秒）；
/// * `memory_cues` / `hot_cues`：两类 Cue 的条数（写入 PCPT 小节）。
pub fn synthetic_anlz_bytes(
    bpm: f64,
    beats: usize,
    first_beat_ms: u32,
    beat_step_ms: u32,
    memory_cues: usize,
    hot_cues: usize,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&ppth_section("C:/Music/selftest.wav"));
    body.extend_from_slice(&pqtz_section(bpm, beats, first_beat_ms, beat_step_ms));

    // 两条 PCOB：0 = 内存点，1 = 热 Cue。
    let mem: Vec<Vec<u8>> = (0..memory_cues)
        .map(|i| pcpt_section(0, first_beat_ms + i as u32 * beat_step_ms))
        .collect();
    let hot: Vec<Vec<u8>> = (0..hot_cues)
        .map(|i| pcpt_section(i as u32 + 1, first_beat_ms + i as u32 * beat_step_ms))
        .collect();
    body.extend_from_slice(&pcob_section(0, &mem));
    body.extend_from_slice(&pcob_section(1, &hot));

    wrap_pmai(&body)
}

/// 合成带扩展 Cue 表（`PCO2`，`.EXT` 文件里的形态）的 ANLZ 字节。
pub fn synthetic_anlz_bytes_with_pco2(
    bpm: f64,
    beats: usize,
    first_beat_ms: u32,
    beat_step_ms: u32,
    extended_cues: usize,
    comment: &str,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&ppth_section("C:/Music/selftest.wav"));
    body.extend_from_slice(&pqtz_section(bpm, beats, first_beat_ms, beat_step_ms));
    let cues: Vec<Vec<u8>> = (0..extended_cues)
        .map(|i| pcp2_section(i as u32 + 1, first_beat_ms + i as u32 * beat_step_ms, comment))
        .collect();
    body.extend_from_slice(&pco2_section(0, &cues));
    wrap_pmai(&body)
}

fn wrap_pmai(body: &[u8]) -> Vec<u8> {
    // PMAI：size = 28（12 头 + 16 字节头部数据），total = 28 + body。
    let mut out = Vec::new();
    out.extend_from_slice(b"PMAI");
    out.extend_from_slice(&28u32.to_be_bytes());
    out.extend_from_slice(&(28 + body.len() as u32).to_be_bytes());
    let mut header_data = vec![0u8; 16];
    header_data[0..4].copy_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(&header_data);
    out.extend_from_slice(body);
    out
}

fn utf16be(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .flat_map(|u| u.to_be_bytes())
        .chain([0u8, 0u8])
        .collect()
}

fn ppth_section(path: &str) -> Vec<u8> {
    let bytes = utf16be(path);
    let mut header_data = Vec::new();
    header_data.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    section(b"PPTH", 4, &header_data, &bytes)
}

fn pqtz_section(bpm: f64, beats: usize, first_beat_ms: u32, beat_step_ms: u32) -> Vec<u8> {
    let mut header_data = Vec::new();
    header_data.extend_from_slice(&0u32.to_be_bytes());
    header_data.extend_from_slice(&0x0080_0000u32.to_be_bytes());
    header_data.extend_from_slice(&(beats as u32).to_be_bytes());
    let mut content = Vec::with_capacity(beats * 8);
    for i in 0..beats {
        let beat_number = (i % 4) as u16 + 1;
        content.extend_from_slice(&beat_number.to_be_bytes());
        content.extend_from_slice(&((bpm * 100.0).round() as u16).to_be_bytes());
        content.extend_from_slice(&(first_beat_ms + i as u32 * beat_step_ms).to_be_bytes());
    }
    section(b"PQTZ", 12, &header_data, &content)
}

fn pcpt_section(hot: u32, time_ms: u32) -> Vec<u8> {
    let mut c = Vec::new();
    c.extend_from_slice(&hot.to_be_bytes());
    c.extend_from_slice(&0u32.to_be_bytes()); // status
    c.extend_from_slice(&0x0010_0000u32.to_be_bytes());
    c.extend_from_slice(&0xFFFFu16.to_be_bytes()); // order_first
    c.extend_from_slice(&1u16.to_be_bytes()); // order_last
    c.push(0); // cue_type = point
    c.push(0);
    c.extend_from_slice(&1000u16.to_be_bytes());
    c.extend_from_slice(&time_ms.to_be_bytes());
    c.extend_from_slice(&0u32.to_be_bytes()); // loop_time
    for _ in 0..4 {
        c.extend_from_slice(&0u32.to_be_bytes());
    }
    section(b"PCPT", 0, &[], &c)
}

fn pcob_section(list_type: u32, cues: &[Vec<u8>]) -> Vec<u8> {
    let mut header_data = Vec::new();
    header_data.extend_from_slice(&list_type.to_be_bytes());
    header_data.extend_from_slice(&0u16.to_be_bytes());
    header_data.extend_from_slice(&(cues.len() as u16).to_be_bytes());
    header_data.extend_from_slice(&0u32.to_be_bytes());
    let mut content = Vec::new();
    for c in cues {
        content.extend_from_slice(c);
    }
    section(b"PCOB", 12, &header_data, &content)
}

fn pcp2_section(hot: u32, time_ms: u32, comment: &str) -> Vec<u8> {
    let mut c = Vec::new();
    c.extend_from_slice(&hot.to_be_bytes());
    c.push(0); // cue_type = point
    c.push(0); // unknown1
    c.extend_from_slice(&1000u16.to_be_bytes()); // unknown2
    c.extend_from_slice(&time_ms.to_be_bytes());
    c.extend_from_slice(&0u32.to_be_bytes()); // loop_time
    c.push(0); // color = None
    c.push(0); // unknown3
    c.extend_from_slice(&0u16.to_be_bytes()); // unknown4
    c.extend_from_slice(&0u32.to_be_bytes()); // unknown5
    c.extend_from_slice(&0u16.to_be_bytes()); // loop_numerator
    c.extend_from_slice(&0u16.to_be_bytes()); // loop_denominator
    let comment_bytes = utf16be(comment);
    c.extend_from_slice(&(comment_bytes.len() as u32).to_be_bytes());
    c.extend_from_slice(&comment_bytes);
    c.push(0); // hot_cue_color_index
    c.extend_from_slice(&[0u8, 0, 0]); // hot_cue_color_rgb
    for _ in 0..5 {
        c.extend_from_slice(&0u32.to_be_bytes()); // unknown6..10
    }
    section(b"PCP2", 0, &[], &c)
}

fn pco2_section(list_type: u32, cues: &[Vec<u8>]) -> Vec<u8> {
    let mut header_data = Vec::new();
    header_data.extend_from_slice(&list_type.to_be_bytes());
    header_data.extend_from_slice(&(cues.len() as u16).to_be_bytes());
    header_data.extend_from_slice(&0u16.to_be_bytes());
    let mut content = Vec::new();
    for c in cues {
        content.extend_from_slice(c);
    }
    section(b"PCO2", 8, &header_data, &content)
}

/// 合成节拍音：`bpm` 的点击声（指数衰减正弦）+ 极低底噪，首拍在 `first_beat_secs`。
pub fn synthetic_click_track(
    sample_rate: u32,
    bpm: f64,
    seconds: f64,
    first_beat_secs: f64,
) -> Vec<f32> {
    let n = (sample_rate as f64 * seconds) as usize;
    let mut out = vec![0.0f32; n];
    let period = 60.0 / bpm;
    let mut t = first_beat_secs;
    while t < seconds {
        let start = (t * sample_rate as f64) as usize;
        for k in 0..(sample_rate as f64 * 0.03) as usize {
            if start + k >= n {
                break;
            }
            let env = (-(k as f32) / (sample_rate as f32 * 0.008)).exp();
            out[start + k] +=
                env * (2.0 * std::f32::consts::PI * 1200.0 * k as f32 / sample_rate as f32).sin();
        }
        t += period;
    }
    out
}

/// 合成更接近舞曲的节拍音：拍点重低频“kick” + 反拍 hi-hat + 2/4 拍 clap。
/// 用于验证“有反拍噪声时 BPM 仍是拍速而不是倍速”等 octave 边界。
pub fn synthetic_beat_track(
    sample_rate: u32,
    bpm: f64,
    seconds: f64,
    first_beat_secs: f64,
    offbeat_hats: bool,
) -> Vec<f32> {
    let n = (sample_rate as f64 * seconds) as usize;
    let mut out = vec![0.0f32; n];
    let period = 60.0 / bpm;
    let mut beat_idx = 0usize;
    let mut t = first_beat_secs;
    while t < seconds {
        let start = (t * sample_rate as f64) as usize;
        // kick：低频衰减
        for k in 0..(sample_rate as f64 * 0.12) as usize {
            if start + k >= n {
                break;
            }
            let env = (-(k as f32) / (sample_rate as f32 * 0.02)).exp();
            let freq = 120.0 - 60.0 * (k as f32 / (sample_rate as f32 * 0.12));
            out[start + k] += 0.9
                * env
                * (2.0 * std::f32::consts::PI * freq * k as f32 / sample_rate as f32).sin();
        }
        // clap：2、4 拍
        if beat_idx % 4 == 1 || beat_idx % 4 == 3 {
            for k in 0..(sample_rate as f64 * 0.05) as usize {
                if start + k >= n {
                    break;
                }
                let env = (-(k as f32) / (sample_rate as f32 * 0.012)).exp();
                out[start + k] += 0.35 * env * pseudo_noise(start + k, 17);
            }
        }
        // 反拍 hat
        if offbeat_hats {
            let hstart = ((t + period * 0.5) * sample_rate as f64) as usize;
            for k in 0..(sample_rate as f64 * 0.03) as usize {
                if hstart + k >= n {
                    break;
                }
                let env = (-(k as f32) / (sample_rate as f32 * 0.005)).exp();
                out[hstart + k] += 0.25 * env * pseudo_noise(hstart + k, 91);
            }
        }
        beat_idx += 1;
        t += period;
    }
    out
}

fn pseudo_noise(seed: usize, salt: usize) -> f32 {
    let x = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(salt.wrapping_mul(1442695040888963407));
    let v = ((x >> 33) as u32) as f32 / u32::MAX as f32;
    v * 2.0 - 1.0
}
