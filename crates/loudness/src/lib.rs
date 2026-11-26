//! Offline dependency-staging crate (P5/P6 intake for findings/D5-opensource-survey.md).
//!
//! This crate deliberately carries no product logic yet. Its single job is to keep
//! the six newly adopted third-party dependencies pinned exactly and to prove, via
//! `cargo test --offline -p huaidj-loudness`, that they link and run inside the
//! offline vendored build (see `findings/D9-vendor-new-deps.md`).

/// Marker so the crate has a non-empty public surface for `cargo metadata`/docs.
pub const STAGING_ONLY: &str = "huaidj-loudness is a dependency-smoke-test staging crate";

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    /// One smoke call per newly vendored dependency: the smallest API the later
    /// P5/P6/B4-03 wiring will actually use. All I/O is in-memory, so this test is
    /// hermetic and only needs the offline vendored build to work.
    #[test]
    fn deps_available_offline() {
        // --- ebur128 (P5): EBU R128 loudness + true-peak meter ---------------
        let mut meter =
            ebur128::EbuR128::new(1, 48_000, ebur128::Mode::I | ebur128::Mode::TRUE_PEAK)
                .expect("EbuR128::new");
        let frames: Vec<f32> = (0..48_000)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.5
            })
            .collect();
        meter.add_frames_f32(&frames).expect("add_frames_f32");
        let loudness = meter.loudness_global().expect("loudness_global");
        assert!(loudness.is_finite(), "loudness not finite: {loudness}");
        let true_peak = meter.true_peak(0).expect("true_peak");
        assert!(
            true_peak.is_finite() && true_peak > 0.0,
            "implausible true peak: {true_peak}"
        );

        // --- encoding_rs (B4-03): explicit non-UTF-8 decode, no lossy replace -
        let gbk_bytes: &[u8] = b"\xC4\xE3\xBA\xC3"; // "你好" in GBK
        let decoded = encoding_rs::GBK
            .decode_without_bom_handling_and_without_replacement(gbk_bytes)
            .expect("GBK decode must not fail");
        assert_eq!(&*decoded, "你好");

        // --- chardetng (B4-03): charset detection feeding that decode --------
        let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
        let sample = encoding_rs::GBK
            .encode("这是一个用于编码检测的中文测试句子，包含常用汉字和标点符号。")
            .0;
        detector.feed(&sample, true);
        let guessed = detector.guess(None, chardetng::Utf8Detection::Allow);
        assert_eq!(
            guessed.name(),
            "GBK",
            "chardetng guessed {} instead of GBK",
            guessed.name()
        );

        // --- lofty (B4-03): read an empty tag set from a synthesized WAV -----
        let tagged = lofty::probe::Probe::new(Cursor::new(synth_silent_wav()))
            .guess_file_type()
            .expect("WAV file-type guess")
            .read()
            .expect("lofty read");
        assert_eq!(
            lofty::file::TaggedFileExt::file_type(&tagged),
            lofty::file::FileType::Wav
        );
        assert!(
            lofty::file::TaggedFileExt::tags(&tagged).is_empty(),
            "synthesized WAV must carry no tags"
        );

        // --- rekordcrate (P6): construct + byte-round-trip a minimal ANLZ ----
        let beat = rekordcrate::anlz::Beat {
            beat_number: 1,
            tempo: 12_800, // 128.00 BPM in centi-BPM
            time: 0,
        };
        let mut buffer = Cursor::new(Vec::new());
        binrw::BinWrite::write(&beat, &mut buffer).expect("BinWrite");
        buffer.set_position(0);
        let parsed: rekordcrate::anlz::Beat = binrw::BinRead::read(&mut buffer).expect("BinRead");
        assert_eq!(parsed, beat);
        // The crate's own error enum is reachable and constructible, too.
        let _ = rekordcrate::Error::IOError(std::io::Error::other("loudness smoke"));

        // --- stratum-dsp (P6): BPM/key analysis with the `ml` feature OFF ----
        let sr = 44_100u32;
        let samples: Vec<f32> = (0..sr as usize * 6)
            .map(|i| {
                let t = i as f32 / sr as f32;
                // 128 BPM percussive pulse train so the analyzer has a tempo.
                let phase = (t * 128.0 / 60.0).fract();
                let envelope = (-phase * 12.0).exp();
                (2.0 * std::f32::consts::PI * 220.0 * t).sin() * envelope * 0.8
            })
            .collect();
        let analysis =
            stratum_dsp::analyze_audio(&samples, sr, stratum_dsp::AnalysisConfig::default())
                .expect("analyze_audio");
        assert!(
            analysis.bpm.is_finite() && analysis.bpm > 0.0,
            "implausible BPM: {}",
            analysis.bpm
        );
        assert!((0.0..=1.0).contains(&analysis.bpm_confidence));
        assert!(!analysis.key.name().is_empty());
    }

    /// Minimal 44.1 kHz / 16-bit / mono PCM WAV holding 0.1 s of silence.
    fn synth_silent_wav() -> Vec<u8> {
        let sample_rate: u32 = 44_100;
        let data_len: u32 = sample_rate / 10 * 2;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
        out.extend_from_slice(&2u16.to_le_bytes()); // block align
        out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.resize(out.len() + data_len as usize, 0);
        out
    }
}
