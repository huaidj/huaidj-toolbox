//! 更新源：本地文件源（U 盘 / 局域网目录）与"未配置"的网络源。
//!
//! 硬规则：**本轮任何 http(s) 源都返回「未配置」，绝不发起网络请求**。
//! 离线安装（本地文件源）永远是一条合法路径，与联网更新走同一条校验流程。

use std::path::{Path, PathBuf};

/// 调用者给出的更新源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceSpec {
    /// 未配置（默认）：不检查、不联网，给出白话提示。
    NotConfigured,
    /// 本地目录：入口文件固定为 `mixtape.update-manifest.json`。
    LocalDir(PathBuf),
    /// 本地清单文件：资产路径相对该文件所在目录解析。
    ManifestFile(PathBuf),
    /// 网络地址（本轮固定拒绝：未配置）。
    Network(String),
}

/// 解析 `--source` 参数。
///
/// - 省略或 `not_configured` → [`SourceSpec::NotConfigured`]
/// - `http(s)://…` → [`SourceSpec::Network`]（本轮等价于未配置）
/// - 已存在的目录 → [`SourceSpec::LocalDir`]
/// - 其它路径 → [`SourceSpec::ManifestFile`]（是否为有效清单在打开时再判断，
///   这样"文件不存在"能给出更准确的提示）
pub fn parse_source(spec: Option<&str>) -> SourceSpec {
    match spec {
        None => SourceSpec::NotConfigured,
        Some(s) => {
            let t = s.trim();
            if t.is_empty() || t.eq_ignore_ascii_case("not_configured") {
                return SourceSpec::NotConfigured;
            }
            if t.starts_with("https://") || t.starts_with("http://") {
                return SourceSpec::Network(t.to_string());
            }
            let p = PathBuf::from(t);
            if p.is_dir() {
                SourceSpec::LocalDir(p)
            } else {
                SourceSpec::ManifestFile(p)
            }
        }
    }
}

/// 解析后的本地源（已确定清单文件与资产目录）。
#[derive(Debug, Clone)]
pub struct LocalSource {
    pub manifest_file: PathBuf,
    pub asset_dir: PathBuf,
}

impl LocalSource {
    /// 把清单里的相对路径资产解析到本地绝对路径。
    ///
    /// 安全约束：清单解析阶段已禁止 `..` / 绝对路径 / 盘符，这里再做一次
    /// 防御性检查，确保结果仍在 `asset_dir` 内部。
    pub fn resolve_asset(&self, relative: &str) -> Result<PathBuf, String> {
        if relative.is_empty() {
            return Err("资产路径为空".to_string());
        }
        if relative.contains("..") || relative.starts_with('/') || relative.contains('\\') {
            return Err(format!("资产路径「{}」不安全，已拒绝", relative));
        }
        let mut out = self.asset_dir.clone();
        for seg in relative.split('/') {
            if seg.is_empty() || seg == "." || seg == ".." {
                return Err(format!("资产路径「{}」不安全，已拒绝", relative));
            }
            out.push(seg);
        }
        if !path_starts_with(&out, &self.asset_dir) {
            return Err(format!("资产路径「{}」越出了更新源目录，已拒绝", relative));
        }
        Ok(out)
    }
}

fn path_starts_with(path: &Path, base: &Path) -> bool {
    // 文本级前缀比较：两侧都不做符号链接解析（本地源是我们自己的目录，不做花哨处理）
    let p = path.to_string_lossy().replace('\\', "/").to_lowercase();
    let b = base.to_string_lossy().replace('\\', "/").to_lowercase();
    p == b || p.starts_with(&(format!("{}/", b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_specs() {
        assert_eq!(parse_source(None), SourceSpec::NotConfigured);
        assert_eq!(
            parse_source(Some("not_configured")),
            SourceSpec::NotConfigured
        );
        assert_eq!(parse_source(Some("")), SourceSpec::NotConfigured);
        match parse_source(Some("https://example.invalid/m.json")) {
            SourceSpec::Network(u) => assert!(u.starts_with("https://")),
            other => panic!("应为网络源，实际 {:?}", other),
        }
        match parse_source(Some("D:/some/missing/mixtape.update-manifest.json")) {
            SourceSpec::ManifestFile(p) => assert!(p.to_string_lossy().contains("mixtape")),
            other => panic!("应为清单文件，实际 {:?}", other),
        }
    }

    #[test]
    fn resolve_asset_stays_inside() {
        let src = LocalSource {
            manifest_file: PathBuf::from("X:/upd/mixtape.update-manifest.json"),
            asset_dir: PathBuf::from("X:/upd"),
        };
        let p = src.resolve_asset("sub/a.bin").unwrap();
        assert!(
            p.to_string_lossy().ends_with("sub/a.bin")
                || p.to_string_lossy().ends_with("sub\\a.bin")
        );
        assert!(src.resolve_asset("../evil").is_err());
        assert!(src.resolve_asset("a/../../evil").is_err());
        assert!(src.resolve_asset("C:/evil").is_err());
        assert!(src.resolve_asset("/evil").is_err());
    }
}
