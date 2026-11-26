//! 更新流程编排：检查 → 下载（本地文件源即复制）→ 签名/哈希/尺寸三重校验 → 暂存安装 → 回滚记录。
//!
//! 硬规则（E2/E3 + A6「决策权在用户」）：
//! - **不静默更新**：所有动作都必须由调用者显式发起（CLI 子命令 / UI 上用户点按钮）；
//! - **不跳过校验**：apply 必然做「清单签名 + 每个资产 SHA-256 + 每个资产尺寸」三项；
//! - **只写 `--out` 指定目录**：本模块的一切写入都落在调用者给的目录里；
//! - **绝不替换正在运行的程序**：apply 只把校验过的文件"暂存"到 `install/<version>/`，
//!   真正替换由安装器在用户确认后完成（本轮不实现安装器）。

use crate::keyring::{self, Keyring, SignatureCheck};
use crate::manifest::{self, Channel, Manifest};
use crate::sha256;
use crate::source::{LocalSource, SourceSpec};
use crate::version::Version;
use serde::Serialize;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// 退出码（安装器/脚本/UI 可按码分支）。
pub mod exit {
    /// 成功：检查到可用更新 / 安装包已备好 / 回滚完成
    pub const SUCCESS: i32 = 0;
    /// 用法错误（参数缺失或互相冲突）
    pub const USAGE: i32 = 1;
    /// 更新源不可用（未配置 / 路径不存在 / 清单文件缺失）
    pub const SOURCE_UNAVAILABLE: i32 = 2;
    /// 清单不合法（schema / 字段 / 类型 / 取值）
    pub const MANIFEST_INVALID: i32 = 3;
    /// 签名被拒（缺失 / 算法不支持 / 未知公钥 / 不匹配 / 无内置公钥）
    pub const SIGNATURE_REFUSED: i32 = 4;
    /// 资产获取失败（文件缺失 / 资产是网络地址但用了本地源 / IO 错误）
    pub const ASSET_FETCH_FAILED: i32 = 5;
    /// 资产校验失败（SHA-256 或尺寸不符）
    pub const ASSET_VERIFY_FAILED: i32 = 6;
    /// 版本策略拒绝（降级未授权 / 渠道不符 / 低于 min_supported_from）
    pub const VERSION_REFUSED: i32 = 7;
    /// 没有更新可做（已是最新版本）——不是错误
    pub const ALREADY_UP_TO_DATE: i32 = 10;
    /// 内部错误（IO / 序列化等）
    pub const INTERNAL: i32 = 20;
}

/// 清单文件大小上限（防呆 + 防滥用）。
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// 状态文件名（写在 `--out` 目录下）。
pub const STATE_FILE_NAME: &str = "state.json";

#[derive(Debug, Clone)]
pub struct Failure {
    pub exit_code: i32,
    pub kind: &'static str,
    pub message_zh: String,
}

impl Failure {
    fn new(exit_code: i32, kind: &'static str, message_zh: impl Into<String>) -> Failure {
        Failure {
            exit_code,
            kind,
            message_zh: message_zh.into(),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message_zh)
    }
}

/// 通用选项。
#[derive(Debug, Clone)]
pub struct Options {
    pub source: SourceSpec,
    pub current: Version,
    pub allow_downgrade: bool,
    /// Some(channel) = 只接受该渠道；None = 不限制。
    pub channel: Option<Channel>,
    /// None = 走正式密钥环（当前为占位 → 一律拒绝）；Some = 测试/开发密钥环。
    pub keyring: Option<Keyring>,
    /// check 时是否也做 SHA-256 全量校验（apply 永远做）。
    pub deep: bool,
}

impl Options {
    pub fn new(current: Version) -> Options {
        Options {
            source: SourceSpec::NotConfigured,
            current,
            allow_downgrade: false,
            channel: None,
            keyring: None,
            deep: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AssetLine {
    pub kind: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub version: Option<String>,
    pub url: String,
    pub local_path: Option<String>,
    pub present: bool,
    pub size_on_disk: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256_on_disk: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckReport {
    pub command: &'static str,
    pub status: String,
    pub exit_code: i32,
    pub summary_zh: String,
    pub update_source: String,
    pub source_path: String,
    pub current_version: String,
    pub available_version: String,
    pub channel: String,
    pub published_at: String,
    pub min_supported_from: Option<String>,
    pub notes_url: Option<String>,
    pub signature_key_id: String,
    pub assets: Vec<AssetLine>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StagedFile {
    pub name: String,
    pub kind: String,
    pub size: u64,
    pub sha256: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyReport {
    pub command: &'static str,
    pub status: String,
    pub exit_code: i32,
    pub summary_zh: String,
    pub update_source: String,
    pub source_path: String,
    pub current_version: String,
    pub available_version: String,
    pub channel: String,
    pub signature_key_id: String,
    pub out_dir: String,
    pub downloads_dir: String,
    pub staged_dir: String,
    pub staged: Vec<StagedFile>,
    pub state_path: String,
    pub verification_zh: Vec<String>,
    pub next_steps_zh: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RollbackReport {
    pub command: &'static str,
    pub status: String,
    pub exit_code: i32,
    pub summary_zh: String,
    pub out_dir: String,
    pub rolled_back_to: String,
    pub previous_version: String,
    pub verified_files: Vec<String>,
    pub state_path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusReport {
    pub command: &'static str,
    pub status: String,
    pub exit_code: i32,
    pub summary_zh: String,
    pub out_dir: String,
    pub state: Option<serde_json::Value>,
    pub staged_versions: Vec<String>,
}

// --------------------------------------------------------------------------
// RFC3339（UTC）时间戳：不引入 chrono，用民用历算法自己算
// --------------------------------------------------------------------------

pub fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    rfc3339_from_unix(secs)
}

/// Unix 秒 → `YYYY-MM-DDTHH:MM:SSZ`（UTC）。
fn rfc3339_from_unix(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant 的 civil_from_days（历元 1970-01-01 = 第 0 天）。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as i64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// --------------------------------------------------------------------------
// 前置：密钥环 + 更新源 + 清单 + 签名 + 版本策略
// --------------------------------------------------------------------------

fn effective_keyring(opts: &Options) -> Result<Keyring, Failure> {
    match &opts.keyring {
        Some(ring) => Ok(ring.clone()),
        None => keyring::Keyring::production().map_err(|e| {
            Failure::new(
                exit::SIGNATURE_REFUSED,
                "signature_placeholder",
                e.to_string(),
            )
        }),
    }
}

fn resolve_local_source(spec: &SourceSpec) -> Result<(LocalSource, &'static str), Failure> {
    match spec {
        SourceSpec::NotConfigured => Err(Failure::new(
            exit::SOURCE_UNAVAILABLE,
            "source_not_configured",
            "当前版本为离线安装，更新源未配置：没有设置任何在线更新地址，本机不会联网。\
             如需更新，请改用本地文件源（U 盘或局域网目录）里的更新包。",
        )),
        SourceSpec::Network(url) => Err(Failure::new(
            exit::SOURCE_UNAVAILABLE,
            "network_source_not_configured",
            format!(
                "更新源是一个网络地址（{}），但更新服务器尚未搭建、本版本也不会联网，故本次没有发起任何网络请求。\
                 离线安装是合法路径：把更新包拷到本地目录后用本地文件源检查即可。",
                url
            ),
        )),
        SourceSpec::LocalDir(dir) => {
            if !dir.is_dir() {
                return Err(Failure::new(
                    exit::SOURCE_UNAVAILABLE,
                    "source_dir_missing",
                    format!("更新源目录不存在：{}", dir.display()),
                ));
            }
            Ok((
                LocalSource {
                    manifest_file: dir.join(crate::MANIFEST_FILE_NAME),
                    asset_dir: dir.clone(),
                },
                "local_dir",
            ))
        }
        SourceSpec::ManifestFile(file) => {
            let dir = file
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));
            Ok((
                LocalSource { manifest_file: file.clone(), asset_dir: dir },
                "local_file",
            ))
        }
    }
}

fn read_manifest_file(path: &Path) -> Result<Vec<u8>, Failure> {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return Err(Failure::new(
            exit::SOURCE_UNAVAILABLE,
            "manifest_missing",
            format!(
                "没有找到更新清单文件：{}。请确认更新包（U 盘/目录）里包含 {}，或换一个更新源。",
                path.display(),
                crate::MANIFEST_FILE_NAME
            ),
        )),
    };
    if !meta.is_file() {
        return Err(Failure::new(
            exit::SOURCE_UNAVAILABLE,
            "manifest_not_a_file",
            format!("更新清单路径不是文件：{}", path.display()),
        ));
    }
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err(Failure::new(
            exit::MANIFEST_INVALID,
            "manifest_too_large",
            format!(
                "更新清单异常地大（{} 字节，上限 {}），已拒绝解析。",
                meta.len(),
                MAX_MANIFEST_BYTES
            ),
        ));
    }
    fs::read(path).map_err(|e| {
        Failure::new(
            exit::SOURCE_UNAVAILABLE,
            "manifest_unreadable",
            format!("更新清单读不出来（{}）：{}", path.display(), e),
        )
    })
}

/// 加载 + 验证到"可以做决定"的程度：源 → 清单 → 公钥表 → 签名 → 版本策略 → 资产在位检查。
///
/// 顺序刻意如此：**先给"更新源未配置"的白话提示**（离线安装是合法路径，不该报成签名错误），
/// 再报清单问题，最后才是公钥/签名。任何一步不过都不会继续。
fn load_and_verify(opts: &Options) -> Result<(Manifest, LocalSource, &'static str), Failure> {
    let (local, source_kind) = resolve_local_source(&opts.source)?;
    let bytes = read_manifest_file(&local.manifest_file)?;
    let manifest = manifest::parse(&bytes)
        .map_err(|e| Failure::new(exit::MANIFEST_INVALID, "manifest_invalid", e.detail))?;
    let ring = effective_keyring(opts)?;

    let verdict = keyring::check_manifest_signature(&manifest, &ring);
    if !verdict.is_ok() {
        return Err(Failure::new(
            exit::SIGNATURE_REFUSED,
            match verdict {
                SignatureCheck::Missing => "signature_missing",
                SignatureCheck::UnsupportedAlg { .. } => "signature_alg_unsupported",
                SignatureCheck::UnknownKeyId { .. } => "signature_unknown_key",
                SignatureCheck::Invalid { .. } => "signature_mismatch",
                SignatureCheck::Ok { .. } => unreachable!(),
            },
            verdict.reason_zh(),
        ));
    }

    if let Some(channel) = opts.channel {
        if manifest.channel != channel {
            return Err(Failure::new(
                exit::VERSION_REFUSED,
                "channel_mismatch",
                format!(
                    "更新包的渠道是「{}」，但当前只接受「{}」渠道的更新，已拒绝。",
                    manifest.channel.as_str(),
                    channel.as_str()
                ),
            ));
        }
    }
    if let Some(min) = &manifest.min_supported_from {
        if opts.current < *min {
            return Err(Failure::new(
                exit::VERSION_REFUSED,
                "below_min_supported_from",
                format!(
                    "当前版本 {} 太旧（新版本要求至少从 {} 升级），不能直接升级到 {}。\
                     请先安装一个中间版本，或使用完整离线安装包。",
                    opts.current, min, manifest.version
                ),
            ));
        }
    }
    if manifest.version < opts.current {
        if !opts.allow_downgrade {
            return Err(Failure::new(
                exit::VERSION_REFUSED,
                "downgrade_not_allowed",
                format!(
                    "更新包版本 {} 低于当前版本 {}。为避免误装旧版本，默认拒绝降级；\
                     如确实要降级，请显式允许（CLI：--allow-downgrade；界面上需要用户明确确认）。",
                    manifest.version, opts.current
                ),
            ));
        }
    }

    // 资产在位检查（本地文件源：逐个查存在与尺寸）
    for asset in &manifest.assets {
        if asset.is_network_url() {
            return Err(Failure::new(
                exit::ASSET_FETCH_FAILED,
                "asset_network_url",
                format!(
                    "更新清单里的「{}」指向网络地址（{}），但本次使用的是本地文件源，无法获取。\
                     请换用包含全部文件的完整离线更新包。",
                    asset.name, asset.url
                ),
            ));
        }
        let path = local
            .resolve_asset(asset.relative_path().unwrap_or_default())
            .map_err(|e| Failure::new(exit::ASSET_FETCH_FAILED, "asset_path_unsafe", e))?;
        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => {
                return Err(Failure::new(
                    exit::ASSET_FETCH_FAILED,
                    "asset_missing",
                    format!(
                        "更新包里缺少文件「{}」（应在 {}）。请重新拷贝完整的更新包。",
                        asset.name,
                        path.display()
                    ),
                ))
            }
        };
        if meta.len() != asset.size {
            return Err(Failure::new(
                exit::ASSET_VERIFY_FAILED,
                "asset_size_mismatch",
                format!(
                    "文件「{}」大小不对：清单写的是 {} 字节，磁盘上实际是 {} 字节。\
                     可能拷贝不完整或文件被改动，已拒绝安装。",
                    asset.name,
                    asset.size,
                    meta.len()
                ),
            ));
        }
        if opts.deep {
            let (digest, _) = sha256::hash_file_with_size(&path).map_err(|e| {
                Failure::new(
                    exit::ASSET_FETCH_FAILED,
                    "asset_unreadable",
                    format!("文件「{}」读不出来：{}", asset.name, e),
                )
            })?;
            if digest != asset.sha256 {
                return Err(Failure::new(
                    exit::ASSET_VERIFY_FAILED,
                    "asset_hash_mismatch",
                    format!(
                        "文件「{}」内容校验失败（SHA-256 不一致）：清单写的是 {}…，实际是 {}…。\
                         文件可能损坏或被篡改，已拒绝安装。",
                        asset.name,
                        &asset.sha256[..12],
                        &digest[..12]
                    ),
                ));
            }
        }
    }

    Ok((manifest, local, source_kind))
}

fn asset_lines(manifest: &Manifest, local: &LocalSource, deep: bool) -> Vec<AssetLine> {
    manifest
        .assets
        .iter()
        .map(|a| {
            let path = local
                .resolve_asset(a.relative_path().unwrap_or_default())
                .ok();
            let meta = path.as_ref().and_then(|p| fs::metadata(p).ok());
            let (present, size_on_disk) = match &meta {
                Some(m) if m.is_file() => (true, Some(m.len())),
                _ => (false, None),
            };
            let sha_on_disk = if deep && present {
                path.as_ref()
                    .and_then(|p| sha256::hash_file_with_size(p).ok())
                    .map(|(h, _)| h)
            } else {
                None
            };
            AssetLine {
                kind: a.kind.as_str().to_string(),
                name: a.name.clone(),
                size: a.size,
                sha256: a.sha256.clone(),
                version: a.version.clone(),
                url: a.url.clone(),
                local_path: path.map(|p| p.display().to_string()),
                present,
                size_on_disk,
                sha256_on_disk: sha_on_disk,
            }
        })
        .collect()
}

// --------------------------------------------------------------------------
// check
// --------------------------------------------------------------------------

pub fn check(opts: &Options) -> Result<CheckReport, Failure> {
    let (manifest, local, source_kind) = load_and_verify(opts)?;
    let key_id = manifest
        .signature
        .as_ref()
        .map(|s| s.key_id.clone())
        .unwrap_or_default();
    let assets = asset_lines(&manifest, &local, opts.deep);

    let up_to_date = manifest.version == opts.current;
    let summary = if up_to_date {
        format!("已是最新版本（{}），无需更新。", opts.current)
    } else {
        format!(
            "发现新版本 {}（当前 {}，渠道 {}），共 {} 个文件已在本机就位。",
            manifest.version,
            opts.current,
            manifest.channel.as_str(),
            assets.len()
        )
    };

    Ok(CheckReport {
        command: "check",
        status: if up_to_date {
            "already_up_to_date"
        } else {
            "update_available"
        }
        .to_string(),
        exit_code: if up_to_date {
            exit::ALREADY_UP_TO_DATE
        } else {
            exit::SUCCESS
        },
        summary_zh: summary,
        update_source: "configured_local".to_string(),
        source_path: format!("{}（{}）", local.manifest_file.display(), source_kind),
        current_version: opts.current.to_string(),
        available_version: manifest.version.to_string(),
        channel: manifest.channel.as_str().to_string(),
        published_at: manifest.published_at.clone(),
        min_supported_from: manifest.min_supported_from.as_ref().map(|v| v.to_string()),
        notes_url: manifest.notes_url.clone(),
        signature_key_id: key_id,
        assets,
    })
}

// --------------------------------------------------------------------------
// apply：下载 → 三重校验 → 暂存
// --------------------------------------------------------------------------

pub struct ApplyOptions {
    pub common: Options,
    pub out_dir: PathBuf,
}

fn ensure_dir(path: &Path) -> Result<(), Failure> {
    fs::create_dir_all(path).map_err(|e| {
        Failure::new(
            exit::INTERNAL,
            "out_dir_unwritable",
            format!("创建输出目录失败（{}）：{}", path.display(), e),
        )
    })
}

fn copy_file(src: &Path, dst: &Path) -> io::Result<u64> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(src, dst)
}

pub fn apply(opts: &ApplyOptions) -> Result<ApplyReport, Failure> {
    let (manifest, local, source_kind) = load_and_verify(&opts.common)?;
    let key_id = manifest
        .signature
        .as_ref()
        .map(|s| s.key_id.clone())
        .unwrap_or_default();

    let out_dir = &opts.out_dir;
    ensure_dir(out_dir)?;
    let downloads_dir = out_dir.join("downloads").join(manifest.version.to_string());
    let staged_dir = out_dir.join("install").join(manifest.version.to_string());
    ensure_dir(&downloads_dir)?;
    ensure_dir(&staged_dir)?;

    let mut staged = Vec::new();
    let mut verification_zh = Vec::new();
    for asset in &manifest.assets {
        let rel = asset.relative_path().unwrap_or_default();
        let src = local
            .resolve_asset(rel)
            .map_err(|e| Failure::new(exit::ASSET_FETCH_FAILED, "asset_path_unsafe", e))?;
        let downloaded = downloads_dir.join(&asset.name);

        copy_file(&src, &downloaded).map_err(|e| {
            Failure::new(
                exit::ASSET_FETCH_FAILED,
                "asset_copy_failed",
                format!("下载/复制文件「{}」失败：{}", asset.name, e),
            )
        })?;

        // 三重校验的后两项：尺寸 + SHA-256（签名已在前一步验过）
        let (digest, size_on_disk) = sha256::hash_file_with_size(&downloaded).map_err(|e| {
            Failure::new(
                exit::ASSET_FETCH_FAILED,
                "asset_unreadable",
                format!("校验文件「{}」时读取失败：{}", asset.name, e),
            )
        })?;
        let mut problems = Vec::new();
        if size_on_disk != asset.size {
            problems.push(format!(
                "大小不符（清单 {} 字节，实际 {} 字节）",
                asset.size, size_on_disk
            ));
        }
        if digest != asset.sha256 {
            problems.push(format!(
                "内容不符（清单 SHA-256 {}…，实际 {}…）",
                &asset.sha256[..12.min(asset.sha256.len())],
                &digest[..12]
            ));
        }
        if !problems.is_empty() {
            // 不合格的副本立刻删除，绝不留在输出目录里
            let _ = fs::remove_file(&downloaded);
            return Err(Failure::new(
                exit::ASSET_VERIFY_FAILED,
                "asset_verify_failed",
                format!(
                    "文件「{}」校验失败：{}。已删除不合格副本，未做任何安装动作。",
                    asset.name,
                    problems.join("；")
                ),
            ));
        }
        verification_zh.push(format!(
            "「{}」：签名（清单级）✓ · 尺寸 {} 字节 ✓ · SHA-256 {}… ✓",
            asset.name,
            asset.size,
            &digest[..12]
        ));

        let staged_path = staged_dir.join(&asset.name);
        copy_file(&downloaded, &staged_path).map_err(|e| {
            Failure::new(
                exit::INTERNAL,
                "stage_failed",
                format!("暂存文件「{}」失败：{}", asset.name, e),
            )
        })?;

        staged.push(StagedFile {
            name: asset.name.clone(),
            kind: asset.kind.as_str().to_string(),
            size: asset.size,
            sha256: digest,
            verified: true,
        });
    }

    // 记录被验证过的清单原文（便于日后审计"当初装的是哪份清单"）
    let manifest_copy = staged_dir.join(crate::MANIFEST_FILE_NAME);
    let manifest_bytes = fs::read(&local.manifest_file).unwrap_or_default();
    fs::write(&manifest_copy, &manifest_bytes).map_err(|e| {
        Failure::new(
            exit::INTERNAL,
            "stage_manifest_failed",
            format!("保存清单副本失败：{}", e),
        )
    })?;

    let install_info = serde_json::json!({
        "schema": "mixtape.update-install-info.v1",
        "version": manifest.version.to_string(),
        "channel": manifest.channel.as_str(),
        "signature_key_id": key_id,
        "manifest_sha256": sha256::hash_bytes(&manifest_bytes),
        "prepared_at": now_rfc3339(),
        "tool": format!("{} {}", crate::TOOL_VERSION, "HuaiDJUpdate"),
        "files": staged,
    });
    let install_info_path = staged_dir.join("install-info.json");
    fs::write(
        &install_info_path,
        serde_json::to_vec_pretty(&install_info).unwrap_or_default(),
    )
    .map_err(|e| {
        Failure::new(
            exit::INTERNAL,
            "install_info_failed",
            format!("写入安装信息失败：{}", e),
        )
    })?;

    let state_path = out_dir.join(STATE_FILE_NAME);
    let old_state = read_state(&state_path).ok().flatten();
    let previous_version = old_state
        .as_ref()
        .and_then(|v| v.get("current_version"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| opts.common.current.to_string());
    let mut history = old_state
        .as_ref()
        .and_then(|v| v.get("history"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    history.push(serde_json::json!({
        "at": now_rfc3339(),
        "event": "staged",
        "version": manifest.version.to_string(),
        "previous_version": previous_version,
        "key_id": key_id,
    }));
    while history.len() > 20 {
        history.remove(0);
    }
    let state = serde_json::json!({
        "schema": "mixtape.update-state.v1",
        "current_version": manifest.version.to_string(),
        "previous_version": previous_version,
        "staged_dir": staged_dir.display().to_string(),
        "updated_at": now_rfc3339(),
        "update_source": "local",
        "history": history,
    });
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&state).unwrap_or_default(),
    )
    .map_err(|e| {
        Failure::new(
            exit::INTERNAL,
            "state_write_failed",
            format!("写入状态记录失败：{}", e),
        )
    })?;

    let up_to_date = manifest.version == opts.common.current;
    let summary = if up_to_date {
        format!(
            "当前已是 {}，更新包内容与现状一致；已校验并暂存到 {}。",
            opts.common.current,
            staged_dir.display()
        )
    } else {
        format!(
            "{} 已校验通过并暂存到 {}：签名 + 尺寸 + SHA-256 三项全部通过，尚未替换任何正在运行的程序。",
            manifest.version,
            staged_dir.display()
        )
    };

    Ok(ApplyReport {
        command: "apply",
        status: if up_to_date {
            "already_up_to_date_staged"
        } else {
            "staged_ready"
        }
        .to_string(),
        exit_code: if up_to_date {
            exit::ALREADY_UP_TO_DATE
        } else {
            exit::SUCCESS
        },
        summary_zh: summary,
        update_source: "configured_local".to_string(),
        source_path: format!("{}（{}）", local.manifest_file.display(), source_kind),
        current_version: opts.common.current.to_string(),
        available_version: manifest.version.to_string(),
        channel: manifest.channel.as_str().to_string(),
        signature_key_id: key_id,
        out_dir: out_dir.display().to_string(),
        downloads_dir: downloads_dir.display().to_string(),
        staged_dir: staged_dir.display().to_string(),
        staged,
        state_path: state_path.display().to_string(),
        verification_zh,
        next_steps_zh: vec![
            "确认无误后再由安装器替换旧版本文件（本工具不会自动替换正在运行的程序）。".to_string(),
            format!(
                "若要退回旧版本，可用：HuaiDJUpdate rollback --out \"{}\"",
                out_dir.display()
            ),
        ],
    })
}

fn read_state(state_path: &Path) -> Result<Option<serde_json::Value>, Failure> {
    if !state_path.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(state_path).map_err(|e| {
        Failure::new(
            exit::INTERNAL,
            "state_unreadable",
            format!("状态文件读不出来：{}", e),
        )
    })?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| {
        Failure::new(
            exit::INTERNAL,
            "state_invalid",
            format!("状态文件（{}）不是合法 JSON：{}", state_path.display(), e),
        )
    })?;
    Ok(Some(v))
}

// --------------------------------------------------------------------------
// rollback：切换到之前已准备（且复验通过）的版本
// --------------------------------------------------------------------------

pub struct RollbackOptions {
    pub out_dir: PathBuf,
    pub to_version: Option<Version>,
}

pub fn rollback(opts: &RollbackOptions) -> Result<RollbackReport, Failure> {
    let out_dir = &opts.out_dir;
    let state_path = out_dir.join(STATE_FILE_NAME);
    let state = read_state(&state_path)?.ok_or_else(|| {
        Failure::new(
            exit::SOURCE_UNAVAILABLE,
            "state_missing",
            format!(
                "这个目录里没有找到更新记录（{}），没有可回滚的版本。",
                state_path.display()
            ),
        )
    })?;
    let current = state
        .get("current_version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let target = match &opts.to_version {
        Some(v) => v.to_string(),
        None => state
            .get("previous_version")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| {
                Failure::new(
                    exit::VERSION_REFUSED,
                    "no_previous_version",
                    "更新记录里没有上一版本（可能从未安装过更新），无法回滚。",
                )
            })?,
    };
    if target == current {
        return Err(Failure::new(
            exit::VERSION_REFUSED,
            "rollback_noop",
            format!("已经处于版本 {}，无需回滚。", target),
        ));
    }

    let staged_dir = out_dir.join("install").join(&target);
    let info_path = staged_dir.join("install-info.json");
    if !info_path.is_file() {
        return Err(Failure::new(
            exit::SOURCE_UNAVAILABLE,
            "rollback_target_missing",
            format!(
                "没有找到版本 {} 已准备好的文件（{}）。无法回滚。",
                target,
                staged_dir.display()
            ),
        ));
    }
    let info: serde_json::Value = serde_json::from_slice(&fs::read(&info_path).map_err(|e| {
        Failure::new(
            exit::INTERNAL,
            "install_info_unreadable",
            format!("安装信息读不出来：{}", e),
        )
    })?)
    .map_err(|e| {
        Failure::new(
            exit::INTERNAL,
            "install_info_invalid",
            format!("安装信息不是合法 JSON：{}", e),
        )
    })?;

    let files = info
        .get("files")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut verified_files = Vec::new();
    for f in &files {
        let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let expect_sha = f.get("sha256").and_then(|v| v.as_str()).unwrap_or("");
        let expect_size = f.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        let path = staged_dir.join(name);
        let (digest, size) = sha256::hash_file_with_size(&path).map_err(|e| {
            Failure::new(
                exit::ASSET_VERIFY_FAILED,
                "rollback_missing_file",
                format!(
                    "回滚目标缺少文件「{}」（{}）：{}。为安全起见已中止回滚。",
                    name,
                    path.display(),
                    e
                ),
            )
        })?;
        if size != expect_size || digest != expect_sha {
            return Err(Failure::new(
                exit::ASSET_VERIFY_FAILED,
                "rollback_verify_failed",
                format!(
                    "回滚目标里的「{}」与当初校验通过的记录不一致（尺寸 {} vs {}，SHA-256 {}… vs {}…），\
                     为安全起见已中止回滚。",
                    name,
                    size,
                    expect_size,
                    &digest[..12.min(digest.len())],
                    &expect_sha[..12.min(expect_sha.len())]
                ),
            ));
        }
        verified_files.push(name.to_string());
    }

    let mut history = state
        .get("history")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    history.push(serde_json::json!({
        "at": now_rfc3339(),
        "event": "rolled_back",
        "to": target,
        "from": current,
    }));
    while history.len() > 20 {
        history.remove(0);
    }
    let new_state = serde_json::json!({
        "schema": "mixtape.update-state.v1",
        "current_version": target,
        "previous_version": current,
        "staged_dir": staged_dir.display().to_string(),
        "updated_at": now_rfc3339(),
        "update_source": "local",
        "history": history,
    });
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&new_state).unwrap_or_default(),
    )
    .map_err(|e| {
        Failure::new(
            exit::INTERNAL,
            "state_write_failed",
            format!("写入状态记录失败：{}", e),
        )
    })?;

    Ok(RollbackReport {
        command: "rollback",
        status: "rolled_back".to_string(),
        exit_code: exit::SUCCESS,
        summary_zh: format!(
            "已回滚到 {}（原 {}）；回滚前复验了 {} 个文件，全部与当初校验结果一致。",
            target,
            current,
            verified_files.len()
        ),
        out_dir: out_dir.display().to_string(),
        rolled_back_to: target,
        previous_version: current,
        verified_files,
        state_path: state_path.display().to_string(),
    })
}

// --------------------------------------------------------------------------
// status
// --------------------------------------------------------------------------

pub fn status(out_dir: &Path) -> Result<StatusReport, Failure> {
    if !out_dir.exists() {
        return Err(Failure::new(
            exit::SOURCE_UNAVAILABLE,
            "out_dir_missing",
            format!("目录不存在：{}", out_dir.display()),
        ));
    }
    let state = read_state(&out_dir.join(STATE_FILE_NAME))?;
    let mut staged_versions = Vec::new();
    if let Ok(entries) = fs::read_dir(out_dir.join("install")) {
        for e in entries.flatten() {
            if e.path().is_dir() {
                staged_versions.push(e.file_name().to_string_lossy().to_string());
            }
        }
    }
    staged_versions.sort();
    let summary = match &state {
        Some(v) => format!(
            "当前记录版本 {}；本机已暂存的版本：{}。",
            v.get("current_version")
                .and_then(|x| x.as_str())
                .unwrap_or("未知"),
            if staged_versions.is_empty() {
                "无".to_string()
            } else {
                staged_versions.join("、")
            }
        ),
        None => format!(
            "该目录还没有更新记录；已暂存的版本：{}。",
            if staged_versions.is_empty() {
                "无".to_string()
            } else {
                staged_versions.join("、")
            }
        ),
    };
    Ok(StatusReport {
        command: "status",
        status: if state.is_some() {
            "has_state"
        } else {
            "no_state"
        }
        .to_string(),
        exit_code: exit::SUCCESS,
        summary_zh: summary,
        out_dir: out_dir.display().to_string(),
        state,
        staged_versions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_conversion_known_values() {
        assert_eq!(rfc3339_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_from_unix(1_000_000_000), "2001-09-09T01:46:40Z");
        assert_eq!(rfc3339_from_unix(1_793_491_200), "2026-11-01T00:00:00Z");
        assert_eq!(rfc3339_from_unix(86400), "1970-01-02T00:00:00Z");
        // 闰日
        assert_eq!(rfc3339_from_unix(1_582_934_400), "2020-02-29T00:00:00Z");
    }

    #[test]
    fn asset_kind_strings() {
        use crate::manifest::AssetKind;
        assert_eq!(AssetKind::Full.as_str(), "full");
        assert_eq!(AssetKind::Patch.as_str(), "patch");
        assert_eq!(AssetKind::Asset.as_str(), "asset");
    }
}
