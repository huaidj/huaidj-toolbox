//! Bounded local spectrum measurements. A cutoff is a clue, never ancestry proof.
use super::*;
const N: usize = 2048;
pub(super) fn matches_saved(
    measured: &Value,
    persisted: &Value,
    declared_merge: bool,
) -> Result<bool> {
    // Compare the representation readers actually receive from a saved JSON.
    // Keep exact field equality; do not introduce an arbitrary numeric tolerance.
    let bytes = serde_json::to_vec(measured).map_err(|e| e.to_string())?;
    let mut expected: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    // declared_health reads each saved child, then saves its aggregate once.
    // Reproduce that exact second serialization, not a numeric tolerance.
    if declared_merge {
        expected =
            serde_json::from_slice(&serde_json::to_vec(&expected).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
    }
    Ok(&expected == persisted)
}
pub(super) fn measure(samples: &[f32]) -> Value {
    if samples.len() < N {
        return json!({"state":"insufficient_samples","source_authenticity":"unknown"});
    }
    let frames = ((samples.len() / N).min(128)).max(1);
    let mut bands = [0f64; 8];
    let mut total = 0f64;
    for frame in 0..frames {
        let start = if frames == 1 {
            0
        } else {
            frame * (samples.len() - N) / (frames - 1)
        };
        let mut x: Vec<(f64, f64)> = (0..N)
            .map(|i| {
                (
                    f64::from(samples[start + i])
                        * (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (N - 1) as f64).cos()),
                    0.,
                )
            })
            .collect();
        for i in 0..N {
            let j = i.reverse_bits() >> (usize::BITS - 11);
            if j > i {
                x.swap(i, j)
            }
        }
        let mut width = 2;
        while width <= N {
            for base in (0..N).step_by(width) {
                for at in 0..width / 2 {
                    let angle = -std::f64::consts::TAU * at as f64 / width as f64;
                    let (sin, cos) = angle.sin_cos();
                    let (a, b) = x[base + at + width / 2];
                    let (re, im) = (a * cos - b * sin, a * sin + b * cos);
                    let left = x[base + at];
                    x[base + at] = (left.0 + re, left.1 + im);
                    x[base + at + width / 2] = (left.0 - re, left.1 - im);
                }
            }
            width *= 2;
        }
        for (bin, (re, im)) in x.iter().enumerate().take(N / 2).skip(1) {
            let energy = re * re + im * im;
            let freq = bin as f64 * 44100. / N as f64;
            total += energy;
            if (14000.0..22000.0).contains(&freq) {
                bands[((freq - 14000.) / 1000.) as usize] += energy;
            }
        }
    }
    let mut cutoff = None;
    for i in 1..6 {
        if bands[i - 1] > total * 1e-7
            && bands[i] < bands[i - 1] * 1e-4
            && bands[i..].iter().sum::<f64>() < bands[i - 1] * 1e-3
        {
            cutoff = Some(14000 + i * 1000);
            break;
        }
    }
    json!({"state":if total>1e-15{"measured"}else{"silent"},"analysis":"hann_2048_fft_128_distributed_frames_first_60_seconds_mono_44100","frames":frames,"band_start_hz":14000,"band_width_hz":1000,"relative_band_energy":bands.map(|b|if total>0.{b/total}else{0.}),"strong_bandwidth_drop_hz":cutoff,"possible_lossy_transcode_or_filtered_master":cutoff.is_some(),"source_authenticity":"unknown","interpretation":"Bandwidth filtering, source sampling rate, mastering and lossy encoding can all explain a cutoff; this measurement does not prove authenticity."})
}
pub(super) fn analyze(
    ffmpeg: &Path,
    source: &Path,
    root: &Path,
    marker: Option<&Path>,
) -> Result<Value> {
    let output = root.join("spectral.f32");
    let args = arguments(source,&output);
    let (code, _) = native_prepare::bounded_scan(ffmpeg, &args, root, marker)?;
    if code != 0 {
        return Err("spectral_decode_failed".into());
    }
    let mut f = read_lease(&output)?;
    let length = f.metadata().map_err(|e| e.to_string())?.len();
    if length > 44100 * 60 * 4 || length % 4 != 0 {
        return Err("spectral_output_limit".into());
    }
    let mut raw = Vec::new();
    f.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let samples: Vec<f32> = raw
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    if samples.iter().any(|s| !s.is_finite()) {
        return Err("nonfinite_pcm".into());
    }
    let mut v = measure(&samples);
    v["decoded_sample_count"] = json!(samples.len());
    v["pcm_sha256"] = json!(hash(&raw));
    Ok(v)
}
pub(super) fn arguments(source:&Path,output:&Path)->Vec<String> {
    vec![
        "-v".into(),
        "error".into(),
        "-n".into(),
        "-i".into(),
        source.display().to_string(),
        "-map".into(),
        "0:a:0".into(),
        "-t".into(),
        "60".into(),
        "-ac".into(),
        "1".into(),
        "-ar".into(),
        "44100".into(),
        "-c:a".into(),
        "pcm_f32le".into(),
        "-f".into(),
        "f32le".into(),
        output.display().to_string(),
    ]
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "local read-only diagnostic requires explicit cache and selected path"]
    fn selected_saved_pcm_diagnostic() {
        let path = std::env::var("MIXTAPE_DIAGNOSTIC_CACHE").unwrap();
        let source = std::env::var("MIXTAPE_DIAGNOSTIC_SOURCE").unwrap();
        let cache: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let item = cache["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["fact"]["path"] == source)
            .unwrap();
        let raw = fs::read(item["spectrum_source"]["path"].as_str().unwrap()).unwrap();
        assert_eq!(hash(&raw), item["spectrum_source"]["sha256"]);
        let samples: Vec<f32> = raw
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        let mut measured = measure(&samples);
        measured["decoded_sample_count"] = json!(samples.len());
        measured["pcm_sha256"] = json!(hash(&raw));
        let reparsed: Value =
            serde_json::from_slice(&serde_json::to_vec(&measured).unwrap()).unwrap();
        for (k, v) in measured.as_object().unwrap() {
            if reparsed[k] != item["spectrum"][k] {
                eprintln!(
                    "DIAGNOSTIC {k}: measured={v} reparsed={} saved={}",
                    reparsed[k], item["spectrum"][k]
                );
            }
        }
        assert!(matches_saved(
            &measured,
            &item["spectrum"],
            cache["child_exit_codes"].is_array()
        )
        .unwrap());
    }
    #[test]
    fn silent_and_tonal_audio_do_not_prove_lossy_source() {
        assert_eq!(measure(&vec![0.; N])["state"], "silent");
        let s: Vec<_> = (0..N * 2)
            .map(|i| (std::f32::consts::TAU * i as f32 * 1000. / 44100.).sin())
            .collect();
        assert_eq!(measure(&s)["source_authenticity"], "unknown");
        assert_eq!(
            measure(&s)["possible_lossy_transcode_or_filtered_master"],
            false
        );
    }
    #[test]
    fn filtered_spectrum_is_a_clue_with_unknown_authenticity() {
        let s: Vec<f32> = (0..N)
            .map(|i| {
                (500..690)
                    .map(|bin| {
                        (std::f64::consts::TAU * bin as f64 * i as f64 / N as f64).sin() / 190.
                    })
                    .sum::<f64>() as f32
            })
            .collect();
        let r = measure(&s);
        assert_eq!(r["possible_lossy_transcode_or_filtered_master"], true);
        assert_eq!(r["source_authenticity"], "unknown");
    }
    #[test]
    fn cached_measurement_replays_the_persisted_json_representation() {
        let measured = json!({"relative_band_energy":[0.00018915933229567754f64],"source_authenticity":"unknown"});
        let persisted: Value =
            serde_json::from_slice(&serde_json::to_vec(&measured).unwrap()).unwrap();
        assert_eq!(measured, persisted); // Exact parser preserves every measured bit.
        assert!(matches_saved(&measured, &persisted, false).unwrap());
        let mut altered = persisted.clone();
        let value = persisted["relative_band_energy"][0].as_f64().unwrap();
        altered["relative_band_energy"][0] = json!(f64::from_bits(value.to_bits()+1));
        assert!(!matches_saved(&measured, &altered, false).unwrap());
    }
    #[test]
    fn declared_merge_replays_exact_second_serialization_only() {
        let measured =
            json!({"relative_band_energy":[5.380766229164222e-10f64],"pcm_sha256":"same_bytes"});
        let child: Value = serde_json::from_slice(&serde_json::to_vec(&measured).unwrap()).unwrap();
        let merged: Value = serde_json::from_slice(&serde_json::to_vec(&child).unwrap()).unwrap();
        assert_eq!(measured, child);
        assert_eq!(child, merged);
        assert!(matches_saved(&measured, &merged, false).unwrap());
        assert!(matches_saved(&measured, &merged, true).unwrap());
        let mut altered = merged.clone();
        let value = merged["relative_band_energy"][0].as_f64().unwrap();
        altered["relative_band_energy"][0] = json!(f64::from_bits(value.to_bits()+1));
        assert!(!matches_saved(&measured, &altered, false).unwrap());
        assert!(!matches_saved(&measured, &altered, true).unwrap());
        let mut altered = merged;
        altered["pcm_sha256"] = json!("other_bytes");
        assert!(!matches_saved(&measured, &altered, true).unwrap());
    }
}
