use serde::Serialize;

/// Advisory progress only. Completed facts and job_result.json remain authoritative.
/// Observers must return promptly; the CLI uses a bounded nonblocking queue.
#[derive(Clone, Debug, Serialize)]
pub struct JobProgress {
    pub schema: &'static str,
    pub run_id: String,
    pub input_id: String,
    pub stage: &'static str,
    pub message: &'static str,
    pub owned_process_id: Option<u32>,
}
impl JobProgress {
    pub(crate) fn new(run_id: &str, input_id: &str, stage: &'static str, pid: Option<u32>) -> Self {
        let message = match stage {
            "hashing" => "正在核对文件字节",
            "probing" => "正在识别实际音频格式",
            "decoding" => "正在完整解码并检查完整性",
            "decode_completed" => "完整解码已完成；后续统计仍在进行",
            "mp3_frames" => "正在检查 MP3 帧边界",
            "pcm_streaming" => "已收到实际 PCM 样本，正在计算样本峰值与 RMS",
            _ => "检查正在进行",
        };
        Self {
            schema: "urn:mixtape:audio-check:progress:1",
            run_id: run_id.into(),
            input_id: input_id.into(),
            stage,
            message,
            owned_process_id: pid,
        }
    }
}
