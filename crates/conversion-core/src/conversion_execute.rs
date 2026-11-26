//! Execute one validated audio plan into a new private directory.
//! No artwork, published files, library, GUI, network or queue operations.
use crate::conversion_plan::{self, Plan, Preset};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

pub(crate) struct CapturedProcess {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

fn drain_bounded(mut reader: impl Read, limit: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let mut kept = Vec::new();
    let mut overflow = false;
    let mut buffer = [0; 4096];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let take = count.min(limit.saturating_sub(kept.len()));
        kept.extend_from_slice(&buffer[..take]);
        overflow |= take < count;
    }
    Ok((kept, overflow))
}

// Shared by metadata reads/repair. Drain BOTH pipes before waiting/joining.
pub(crate) fn capture(ffmpeg: &Path, args: &[std::ffi::OsString]) -> Result<CapturedProcess> {
    capture_limit(
        ffmpeg,
        args,
        4 * 1024 * 1024,
        "音频标签超过 4 MiB，拒绝使用截断标签",
    )
}
pub(crate) fn capture_limit(
    ffmpeg: &Path,
    args: &[std::ffi::OsString],
    limit: usize,
    label: &str,
) -> Result<CapturedProcess> {
    let (success, (stdout, overflow), stderr) = capture_stream(ffmpeg, args, move |reader| {
        Ok(drain_bounded(reader, limit)?)
    })?;
    ensure!(!overflow, "{label}");
    crate::trace::captured_stdout(&stdout);
    Ok(CapturedProcess {
        success,
        stdout,
        stderr,
    })
}
/// Reduce stdout as it arrives; neither packet logs nor sampled PCM grow without a bound.
/// On parser failure the pipe is still drained. Cancellation kills/reaps our child only.
pub(crate) fn capture_stream<T: Send + 'static>(
    ffmpeg: &Path,
    args: &[std::ffi::OsString],
    reader: impl FnOnce(&mut std::process::ChildStdout) -> Result<T> + Send + 'static,
) -> Result<(bool, T, Vec<u8>)> {
    capture_stream_timeout(
        ffmpeg,
        args,
        reader,
        Some(std::time::Duration::from_secs(30)),
    )
}
#[derive(Debug)]
pub(crate) struct AudioTimeout;
impl std::fmt::Display for AudioTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("音频检查超过本阶段 30 秒时限，完整性未验")
    }
}
impl std::error::Error for AudioTimeout {}
pub(crate) fn capture_stream_timeout<T: Send + 'static>(
    ffmpeg: &Path,
    args: &[std::ffi::OsString],
    reader: impl FnOnce(&mut std::process::ChildStdout) -> Result<T> + Send + 'static,
    timeout: Option<std::time::Duration>,
) -> Result<(bool, T, Vec<u8>)> {
    let mut command = Command::new(ffmpeg);
    // Every caller supplies local inputs. Apply this input option before EACH
    // input, so demuxers cannot open a network protocol if the engine changes.
    for arg in args {
        if arg == "-i" {
            command.args(["-protocol_whitelist", "file,pipe"]);
        }
        command.arg(arg);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = ChildGuard(command.spawn().context("无法启动 FFmpeg 标签引擎")?);
    let stdout = child.0.stdout.take().unwrap();
    let stderr = child.0.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut stdout = stdout;
        let result = reader(&mut stdout);
        std::io::copy(&mut stdout, &mut std::io::sink())?;
        result
    });
    let err = std::thread::spawn(move || drain_bounded(stderr, 32768));
    // Waiting for this child is a stage of its own: restart the shared stage
    // budget so earlier stages cannot consume it. The explicit per-call
    // `timeout` and the renewed deadline both still kill a hung child.
    crate::conversion_cancel::renew();
    let started = std::time::Instant::now();
    let waited = (|| -> Result<std::process::ExitStatus> {
        loop {
            crate::conversion_cancel::checkpoint()?;
            if timeout.is_some_and(|limit| started.elapsed() >= limit) {
                return Err(AudioTimeout.into());
            }
            if let Some(status) = child.0.try_wait()? {
                return Ok(status);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    })();
    let status = match waited {
        Ok(status) => status,
        Err(error) => {
            let _ = child.0.kill();
            let killed = child.0.wait().ok();
            crate::trace::record(
                ffmpeg,
                &command
                    .get_args()
                    .map(|a| a.to_os_string())
                    .collect::<Vec<_>>(),
                killed.and_then(|s| s.code()),
                true,
                None,
                None,
            );
            let _ = out.join();
            let _ = err.join();
            return Err(error);
        }
    };
    let stdout = out
        .join()
        .map_err(|_| anyhow::anyhow!("标签回读线程异常"))??;
    let (stderr, _) = err
        .join()
        .map_err(|_| anyhow::anyhow!("标签错误回读线程异常"))??;
    crate::trace::record(
        ffmpeg,
        &command
            .get_args()
            .map(|a| a.to_os_string())
            .collect::<Vec<_>>(),
        status.code(),
        false,
        None,
        Some(&stderr),
    );
    Ok((status.success(), stdout, stderr))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Execution {
    pub schema: &'static str,
    pub source_path: PathBuf,
    pub source_sha256: String,
    pub audio_path: PathBuf,
    pub audio_sha256: String,
    pub reencoded: bool,
    pub tags: crate::conversion_metadata::Tags,
    pub name: crate::conversion_name::NameDecision,
}
fn digest(source: &mut File) -> Result<String> {
    // One full-file hash pass is one stage: renew before it so an earlier long
    // stage cannot starve it; the per-chunk checkpoint below keeps it bounded.
    crate::conversion_cancel::renew();
    source.seek(SeekFrom::Start(0))?;
    let mut sha = Sha256::new();
    let mut bytes = [0; 65536];
    loop {
        crate::conversion_cancel::checkpoint()?;
        let count = source.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        sha.update(&bytes[..count]);
    }
    Ok(format!("{:x}", sha.finalize()))
}
struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
struct OutputGuard {
    directory: PathBuf,
    audio: PathBuf,
    committed: bool,
}
impl Drop for OutputGuard {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.audio);
            let _ = fs::remove_dir(&self.directory);
        }
    }
}
fn drain_diagnostics(mut reader: impl Read) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let mut bytes = [0; 4096];
    loop {
        let count = reader.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        let take = count.min(32768usize.saturating_sub(kept.len()));
        kept.extend(&bytes[..take]);
    }
    Ok(kept)
}
pub(crate) fn encode(ffmpeg: &Path, source: &Path, output: &Path, args: &[String]) -> Result<()> {
    let tags = crate::conversion_metadata::read(ffmpeg, source, true)?;
    let mut command = Command::new(ffmpeg);
    command
        .args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-xerror",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
        ])
        .arg(source)
        .args(["-map", "0:a:0", "-map_metadata", "0", "-vn", "-sn", "-dn"])
        .args(args);
    for (key, value) in tags {
        if !crate::native::container_tag(&key) {
            command.args(["-metadata", &format!("{key}={value}")]);
        }
    }
    if output.extension().is_some_and(|e| e == "m4a") {
        command.args(["-movflags", "use_metadata_tags"]);
    }
    command
        .arg("-n")
        .arg(output)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = ChildGuard(command.spawn().context("无法启动 FFmpeg 音频引擎")?);
    let stderr = child.0.stderr.take().unwrap();
    // Drain while running; retain a bounded diagnostic even for noisy failures.
    let diagnostics = std::thread::spawn(move || drain_diagnostics(stderr));
    let status = match crate::conversion_cancel::wait(&mut child.0) {
        Ok(status) => status,
        Err(error) => {
            let _ = child.0.kill();
            let killed = child.0.wait().ok();
            crate::trace::record(
                ffmpeg,
                &command
                    .get_args()
                    .map(|a| a.to_os_string())
                    .collect::<Vec<_>>(),
                killed.and_then(|s| s.code()),
                true,
                None,
                None,
            );
            let _ = diagnostics.join();
            return Err(error);
        }
    };
    let diagnostic = diagnostics
        .join()
        .map_err(|_| anyhow::anyhow!("FFmpeg 错误回读线程异常"))??;
    crate::trace::record(
        ffmpeg,
        &command
            .get_args()
            .map(|a| a.to_os_string())
            .collect::<Vec<_>>(),
        status.code(),
        false,
        Some(&[]),
        Some(&diagnostic),
    );
    ensure!(
        status.success(),
        "FFmpeg 转换失败：{}",
        String::from_utf8_lossy(&diagnostic).trim()
    );
    ensure!(
        output.is_file() && fs::metadata(output)?.len() > 0,
        "FFmpeg 未生成音频"
    );
    Ok(())
}
pub fn run(request: &Path, out: &Path, ffmpeg: &Path) -> Result<(Plan, Execution)> {
    crate::cover_sync::no_links(out)?;
    crate::cover_sync::no_links(ffmpeg)?;
    ensure!(ffmpeg.is_file(), "FFmpeg 组件缺失，请完整解压发行包");
    let (plan, mut lease) = conversion_plan::from_file_with_lease(request)?;
    // This Windows read lease denies source writes/deletion through plan/encoding.
    let source_sha = digest(&mut lease)?;
    let tags = crate::conversion_metadata::read(ffmpeg, &plan.source_path, false)?;
    let name = crate::conversion_name::resolve(
        &plan
            .name_input
            .as_deref()
            .unwrap_or(&plan.source_path)
            .to_string_lossy(),
        &plan.source_path.to_string_lossy(),
        &tags,
        plan.output_name_override.as_deref(),
    );
    let reencoded = plan.effective_preset != Preset::Original;
    let mut output_guard = None;
    let audio = if reencoded {
        ensure!(
            out.parent().is_some_and(|p| p.is_dir()),
            "音频工作目录父级不存在"
        );
        fs::create_dir(out).context("音频工作目录已存在或不可创建；不会覆盖")?;
        let audio = out.join(format!("converted{}", plan.extension));
        output_guard = Some(OutputGuard {
            directory: out.to_path_buf(),
            audio: audio.clone(),
            committed: false,
        });
        encode(ffmpeg, &plan.source_path, &audio, &plan.audio_arguments)?;
        if plan.ensure_classic_pcm_wav {
            crate::conversion_wav::ensure_classic(&audio)?;
        }
        audio
    } else {
        plan.source_path.clone()
    };
    let output_sha = if reencoded {
        digest(&mut File::open(&audio)?)?
    } else {
        source_sha.clone()
    };
    ensure!(
        digest(&mut lease)? == source_sha,
        "转换期间源音频发生变化，拒绝发布"
    );
    let execution = Execution {
        schema: "mixtape.audio-execution.v1",
        source_path: plan.source_path.clone(),
        source_sha256: source_sha,
        audio_path: audio,
        audio_sha256: output_sha,
        reencoded,
        tags,
        name,
    };
    if let Some(guard) = &mut output_guard {
        guard.committed = true;
    }
    Ok((plan, execution))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn captured_stdout_drains_past_the_limit_and_reports_overflow() {
        let bytes = vec![b'x'; 100000];
        let mut reader = std::io::Cursor::new(&bytes);
        let (kept, overflow) = drain_bounded(&mut reader, 32768).unwrap();
        assert!(overflow);
        assert_eq!(kept.len(), 32768);
        assert_eq!(reader.position(), bytes.len() as u64);
        let (kept, overflow) = drain_bounded(std::io::Cursor::new(b"exact"), 5).unwrap();
        assert_eq!(kept, b"exact");
        assert!(!overflow);
    }
    #[test]
    fn noisy_diagnostics_are_fully_drained_but_bounded() {
        let bytes = vec![b'x'; 1024 * 1024];
        let mut reader = std::io::Cursor::new(&bytes);
        let kept = drain_diagnostics(&mut reader).unwrap();
        assert_eq!(kept.len(), 32768);
        assert_eq!(reader.position(), bytes.len() as u64);
    }
    #[test]
    fn original_borrows_source_and_never_creates_output() {
        let dir = std::env::temp_dir().join(format!("huaidj-execute-{}", crate::unique_id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("source.wma");
        fs::write(&source, b"read-only test bytes").unwrap();
        let request = dir.join("request.json");
        fs::write(&request,serde_json::to_vec(&serde_json::json!({"RequestId":"0".repeat(32),"SourcePath":source,"Preset":"Original","SampleRate":null,"Device":null})).unwrap()).unwrap();
        let out = dir.join("never-create");
        let ffmpeg = std::env::current_exe().unwrap();
        let (_, result) = run(&request, &out, &ffmpeg).unwrap();
        assert!(
            !result.reencoded
                && result.audio_path == source
                && result.source_sha256 == result.audio_sha256
                && !out.exists()
        );
        assert_eq!(fs::read(&source).unwrap(), b"read-only test bytes");
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn preexisting_workspace_refuses_without_touching_source_or_sentinel() {
        let dir = std::env::temp_dir().join(format!("huaidj-execute-{}", crate::unique_id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("source.wma");
        fs::write(&source, b"read-only test bytes").unwrap();
        let out = dir.join("existing");
        fs::create_dir(&out).unwrap();
        let sentinel = out.join("converted.wav");
        fs::write(&sentinel, b"keep me").unwrap();
        let request = dir.join("request.json");
        fs::write(&request,serde_json::to_vec(&serde_json::json!({"RequestId":"0".repeat(32),"SourcePath":source,"Preset":"Wav16","SampleRate":null,"Device":null})).unwrap()).unwrap();
        assert!(run(&request, &out, &std::env::current_exe().unwrap()).is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"keep me");
        assert_eq!(fs::read(&source).unwrap(), b"read-only test bytes");
        fs::remove_dir_all(dir).unwrap();
    }
}
