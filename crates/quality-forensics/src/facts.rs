//! 输出契约：`mixtape.authenticity-facts.v1`（可喂给 Q20 备注块/MyTag 的渲染函数）。

use crate::analyze::Metrics;
use crate::pcm::StreamInfo;
use serde::{Deserialize, Serialize};

pub const FACTS_SCHEMA: &str = "mixtape.authenticity-facts.v1";

/// 允许的结论类别（对齐规格 §0 的四类 + 无法判断）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictCode {
    /// 检测未见异常（在已实现检测项下没发现可复核问题；不等于真无损/母带级）
    NoAnomalyDetected,
    /// 来源本身就是有损格式（MP3/AAC 等），且带宽与其声称档位相符：**中性表述，不是问题**
    LossySource,
    /// 疑似由较低码率转码得到（需有"带宽/截止明显低于容器声称档位"的证据）
    SuspectedTranscode,
    /// 疑似升采样/非原生高解析
    SuspectedUpsample,
    /// 疑似经过增强/修复处理
    SuspectedEnhancement,
    /// 依据不足
    Undetermined,
}

impl VerdictCode {
    pub fn zh(&self) -> &'static str {
        match self {
            VerdictCode::NoAnomalyDetected => "检测未见异常",
            VerdictCode::LossySource => "来源为有损格式（未见异常）",
            VerdictCode::SuspectedTranscode => "疑似由较低码率转码得到",
            VerdictCode::SuspectedUpsample => "疑似升采样/非原生高解析",
            VerdictCode::SuspectedEnhancement => "疑似经过增强/修复处理",
            VerdictCode::Undetermined => "无法判断",
        }
    }
    /// 备注/MyTag 用的中文短句。
    pub fn zh_short(&self) -> &'static str {
        match self {
            VerdictCode::NoAnomalyDetected => "检测未见异常",
            // E6 裁决：有损格式本身且带宽与档位相符 ⇒ 中性「未见异常」，
            // 不再写「来源为有损格式」（与句首「来源 …」重复且把非问题说成问题）。
            VerdictCode::LossySource => "未见异常",
            VerdictCode::SuspectedTranscode => "疑似由较低码率转码得到",
            VerdictCode::SuspectedUpsample => "疑似升采样，非原生高解析",
            VerdictCode::SuspectedEnhancement => "疑似经过增强处理",
            VerdictCode::Undetermined => "还需要你听一下",
        }
    }
    pub fn code_str(&self) -> &'static str {
        match self {
            VerdictCode::NoAnomalyDetected => "no_anomaly_detected",
            VerdictCode::LossySource => "lossy_source",
            VerdictCode::SuspectedTranscode => "suspected_transcode",
            VerdictCode::SuspectedUpsample => "suspected_upsample",
            VerdictCode::SuspectedEnhancement => "suspected_enhancement",
            VerdictCode::Undetermined => "undetermined",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

/// 单个检测器的输出：value/unit/evidence + 该检测器自身的倾向。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectorFact {
    pub id: String,
    pub name: String,
    pub value: serde_json::Value,
    pub unit: String,
    pub evidence: String,
    /// 该检测器单独看给出的倾向（"none" 表示无异常线索）。
    pub hint: String,
    pub hint_zh: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Verdict {
    pub code: VerdictCode,
    pub code_str: String,
    pub zh: String,
    pub zh_short: String,
    pub confidence: Confidence,
    /// 结论依据（每条都可复核：哪一项、什么数值、什么阈值）。
    pub reasons: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_evidence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_source_bitrate_kbps: Option<u32>,
    /// 该结论**不能**证明什么（随结论一起输出，避免被当成"母带真伪"判定）。
    pub limits: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FactReport {
    pub schema: String,
    /// "ok" = 本文件分析完成；批处理中的失败项见 AnalyzeReport.errors。
    pub status: String,
    pub path: String,
    pub file_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub stream: StreamInfo,
    pub metrics: Metrics,
    pub detectors: Vec<DetectorFact>,
    pub verdict: Verdict,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileError {
    pub path: String,
    /// "error"（分析失败/文件损坏/工具缺失）或 "panic"（分析线程 panic，已被隔离）。
    pub status: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnalyzeReport {
    pub schema: String,
    pub generated_unix: u64,
    pub tool: String,
    pub tool_version: String,
    pub threshold_note: String,
    pub inputs: Vec<FactReport>,
    /// 单文件失败清单：**不影响**其余文件继续处理（批处理不因一首坏文件整体失败）。
    pub errors: Vec<FileError>,
    pub summary: serde_json::Value,
}
