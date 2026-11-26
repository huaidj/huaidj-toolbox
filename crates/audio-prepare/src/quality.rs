//! Explanations from measured facts, without preference or authenticity scores.
use serde_json::{json, Value};
fn number(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| *n > 0)
}
pub fn family(codec: &str) -> &'static str {
    if matches!(codec, "pcm_mulaw" | "pcm_alaw") {
        return "lossy_family";
    }
    if codec == "wavpack" {
        return "lossless_or_hybrid_family";
    }
    if codec.starts_with("pcm_") || matches!(codec, "flac" | "alac" | "ape" | "wmalossless") {
        "lossless_family"
    } else if matches!(codec, "mp3" | "aac" | "opus" | "vorbis" | "ac3" | "wmav1" | "wmav2" | "wmapro" | "wmavoice") {
        "lossy_family"
    } else {
        "unknown"
    }
}
/// Probe must come from the same pinned file as scan. This pure function grants no authority.
pub fn explain(scan: &Value, spectrum: &Value, probe: &Value) -> Value {
    let p = probe["streams"]
        .as_array()
        .and_then(|a| a.iter().find(|s| s["codec_type"] == "audio"))
        .cloned()
        .unwrap_or(Value::Null);
    let s = scan["facts"]["streams"]
        .as_array()
        .and_then(|a| a.first())
        .cloned()
        .unwrap_or(Value::Null);
    let codec = p["codec_name"]
        .as_str()
        .or_else(|| s["codec"].as_str())
        .unwrap_or("unknown");
    let encoding = family(codec);
    let depth = if encoding == "lossless_family" {
        number(&p["bits_per_raw_sample"]).or_else(|| number(&p["bits_per_sample"]))
    } else {
        None
    };
    let rate = number(&p["sample_rate"]).or_else(|| number(&s["sample_rate_hz"]));
    let rate_label = rate
        .map(|r| format!("{r} Hz"))
        .unwrap_or_else(|| "未知".into());
    let depth_label = depth
        .map(|b| format!("{b} 位（存储规格）"))
        .unwrap_or_else(|| "未知 / 有损编码不适用原始 PCM 位深".into());
    let meaning = match spectrum["state"].as_str() {
        Some("measured") => "谱线仅是带宽线索；低通、采样率、母带处理和有损编码都可能导致截止。",
        Some("silent") => "分析区间静音，无法判断频谱带宽或祖源。",
        Some("insufficient_samples") => "音频过短，谱线信息不足；完整解码结果另行显示。",
        _ => "频谱未测或不支持，不能作为零分、通过或损坏证据。",
    };
    json!({"schema":"mixtape.quality-explanation.v1","container":scan["facts"]["container"],"codec":codec,"encoding_family":encoding,"sample_rate_hz":rate,"channels":p["channels"].as_u64().or_else(||s["channels"].as_u64()),"stored_precision_bits":depth,"precision_basis":if depth.is_some(){"same_file_probe_stored_precision"}else{"unknown_or_not_applicable_to_lossy_encoding"},"decoded_sample_format":p["sample_fmt"],"decode_status":scan["decode_integrity"],"pcm_status":scan["pcm_integrity"],"scan_status":scan["status"],"scan_error":scan["error"],"pcm_facts":scan["pcm_facts"],"spectrum":spectrum,"spectrum_interpretation_zh":meaning,"native_nyquist_hz":rate.map(|r|r/2),"spectrum_analysis_rate_hz":44100,"spectrum_max_seconds":60,"source_authenticity":"unknown","ancestry":"unknown","can_restore_information":false,"taste_rating":null,"quality_score":null,"quality_used_for_taste":false,"summary_zh":format!("实测编码 {codec}；采样率 {rate_label}；位深 {depth_label}。解码检查 {}；PCM 检查 {}。无损编码家族也不等于无损母带；完整解码通过不证明真实祖源或听感。{meaning}",scan["decode_integrity"].as_str().unwrap_or("未测"),scan["pcm_integrity"].as_str().unwrap_or("未测"))})
}
pub fn preparation(converted: &Value, final_probe: &Value, item: &Value) -> Value {
    let source = explain(
        &Value::Null,
        &Value::Null,
        &converted["output"]["source_probe"],
    );
    let output = explain(&item["scan"], &item["spectrum"], final_probe);
    let known_lossy = source["encoding_family"] == "lossy_family";
    json!({"schema":"mixtape.preparation-quality.v1","input_container":converted["output"]["source_container"],"ncm_is_encrypted_container":converted["output"]["source_container"]=="NCM","decoded_original_encoding":source,"decoded_source_sha256":converted["output"]["decoded_source_sha256"],"decoded_original_byte_equal":converted["output"]["decoded_original_byte_equal"],"original_byte_equal":converted["output"]["original_byte_equal"],"requested_preset":converted["plan"]["RequestedPreset"],"effective_preset":converted["plan"]["EffectivePreset"],"decision":converted["plan"]["Note"],"final_output":output,"measurement_stage":"final_owned_output_after_optional_tag_edit","observed_input_lossy_generation":known_lossy,"ancestry":if known_lossy{"known_lossy_input_in_this_bound_conversion"}else{"unknown_before_this_conversion"},"source_authenticity":"unknown","can_restore_information":false,"summary_zh":if known_lossy{"本次输入实测为有损编码；输出 WAV/FLAC 或增加位深不能恢复已丢失的信息。"}else{"本次输入编码与输出规格已记录；更早祖源及母带真实性仍未知。NCM 只表示加密容器。"}})
}
#[cfg(test)]
mod tests {
    #[test]
    fn hybrid_wavpack_and_companded_pcm_are_not_declared_lossless() {
        assert_eq!(super::family("wavpack"), "lossless_or_hybrid_family");
        for codec in ["pcm_mulaw", "pcm_alaw", "wmav1", "wmav2", "wmapro", "wmavoice"] {
            assert_eq!(super::family(codec), "lossy_family");
        }
        assert_eq!(super::family("wmalossless"), "lossless_family");
    }
    use super::*;
    #[test]
    fn lossy_codec_has_no_original_pcm_precision() {
        let q = explain(
            &json!({"status":"success","facts":{"streams":[{"codec":"mp3","sample_rate_hz":44100,"channels":2}]}}),
            &json!({"state":"measured"}),
            &json!({"streams":[{"codec_type":"audio","codec_name":"mp3","bits_per_sample":32,"sample_fmt":"fltp"}]}),
        );
        assert_eq!(q["encoding_family"], "lossy_family");
        assert!(q["stored_precision_bits"].is_null());
        assert_eq!(q["source_authenticity"], "unknown");
    }
    #[test]
    fn filtered_lossless_and_silence_are_not_master_proof() {
        for state in ["measured", "silent", "insufficient_samples", "not_measured"] {
            let q = explain(
                &json!({"status":"success","decode_integrity":"completed","facts":{"streams":[{"codec":"flac"}]}}),
                &json!({"state":state,"strong_bandwidth_drop_hz":16000}),
                &json!({"streams":[{"codec_type":"audio","codec_name":"flac","bits_per_raw_sample":"24"}]}),
            );
            assert_eq!(q["stored_precision_bits"], 24);
            assert_eq!(q["source_authenticity"], "unknown");
            assert_eq!(q["taste_rating"], Value::Null);
            assert_eq!(q["spectrum"]["state"], state);
        }
    }
}
