//! `mixtape.update-manifest.v1` 清单：严格解析、字段级校验、规范化签名载荷。
//!
//! 严格性约定（对应 E2/E3 规格「未知字段/缺字段/类型错 → 明确报错」）：
//! - 未知字段一律拒绝（`deny_unknown_fields`）；
//! - 缺必需字段、字段类型不符 → 拒绝，并把原因翻译成可上屏的中文；
//! - 资产 `name` 只允许 `[A-Za-z0-9._-]`（同时防路径穿越）；
//! - 资产 `url` 只允许「相对路径」或 `http(s)://` 绝对地址；
//! - 清单内所有会影响校验的文本字段都不允许换行或 `|`（签名载荷安全）。

use crate::ed25519::hex_decode;
use crate::sha256::is_sha256_hex;
use crate::version::Version;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use serde::Deserialize;

/// 清单解析/校验失败（detail 为可直接上屏的中文）。
#[derive(Debug, Clone)]
pub struct ManifestError {
    pub detail: String,
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.detail)
    }
}

impl std::error::Error for ManifestError {}

fn err<T>(detail: impl Into<String>) -> Result<T, ManifestError> {
    Err(ManifestError {
        detail: detail.into(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Beta,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Beta => "beta",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetKind {
    Full,
    Patch,
    Asset,
}

impl AssetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AssetKind::Full => "full",
            AssetKind::Patch => "patch",
            AssetKind::Asset => "asset",
        }
    }
}

/// Ed25519 签名块（`value` 已解码为 64 字节）。
#[derive(Debug, Clone)]
pub struct Signature {
    pub alg: String,
    pub key_id: String,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Asset {
    pub kind: AssetKind,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub version: Option<String>,
    pub url: String,
}

impl Asset {
    /// 是否为网络地址（本轮网络源未配置，遇到即拒绝）。
    pub fn is_network_url(&self) -> bool {
        self.url.starts_with("https://") || self.url.starts_with("http://")
    }

    /// 相对路径形式的资产地址（本地文件源用）。
    pub fn relative_path(&self) -> Option<&str> {
        if self.is_network_url() {
            None
        } else {
            Some(self.url.as_str())
        }
    }
}

#[derive(Debug, Clone)]
pub struct Manifest {
    pub schema: String,
    pub channel: Channel,
    pub version: Version,
    pub min_supported_from: Option<Version>,
    pub published_at: String,
    pub notes_url: Option<String>,
    pub assets: Vec<Asset>,
    /// None = 清单里没有签名（校验阶段拒绝）。
    pub signature: Option<Signature>,
}

// --------------------------------------------------------------------------
// 反序列化的原始形状（deny_unknown_fields 提供"未知字段拒绝"）
// --------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    schema: String,
    channel: String,
    version: String,
    #[serde(default)]
    min_supported_from: Option<String>,
    published_at: String,
    #[serde(default)]
    notes_url: Option<String>,
    assets: Vec<RawAsset>,
    #[serde(default)]
    signature: Option<RawSignature>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAsset {
    kind: String,
    name: String,
    size: u64,
    sha256: String,
    #[serde(default)]
    version: Option<String>,
    url: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSignature {
    alg: String,
    key_id: String,
    value: String,
}

/// 把 serde 的英文报错翻译成可上屏的中文（尽力而为，无法翻译时原样附上）。
fn translate_serde_error(e: &serde_json::Error) -> String {
    let msg = e.to_string();
    if let Some(rest) = msg.split("missing field `").nth(1) {
        if let Some(field) = rest.split('`').next() {
            return format!("清单缺少必需字段「{}」", field);
        }
    }
    if let Some(rest) = msg.split("unknown field `").nth(1) {
        if let Some(field) = rest.split('`').next() {
            return format!(
                "清单含未知字段「{}」——本版本只认识 mixtape.update-manifest.v1 定义的字段，请勿手改或升级工具",
                field
            );
        }
    }
    if msg.starts_with("invalid type:") {
        return format!("清单字段类型不对（{}）", msg);
    }
    if msg.starts_with("expected") || msg.starts_with("trailing") {
        return format!("清单不是合法的 JSON（{}）", msg);
    }
    format!("清单解析失败：{}", msg)
}

fn check_no_pipe_or_newline(field: &str, value: &str) -> Result<(), ManifestError> {
    if value.contains('|') || value.contains('\n') || value.contains('\r') {
        return err(format!("字段「{}」不允许包含竖线或换行", field));
    }
    Ok(())
}

fn parse_published_at(raw: &str) -> Result<String, ManifestError> {
    // 严格 RFC3339 UTC：YYYY-MM-DDTHH:MM:SSZ
    let bytes = raw.as_bytes();
    let ok_shape = raw.len() == 20
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes[19] == b'Z'
        && [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18]
            .iter()
            .all(|&i| bytes[i].is_ascii_digit());
    if !ok_shape {
        return err(format!(
            "字段「published_at」需要 RFC3339 UTC 形式（如 2026-11-01T00:00:00Z），实际是「{}」",
            raw
        ));
    }
    let num = |a: usize, b: usize| raw[a..b].parse::<u32>().unwrap_or(u32::MAX);
    let (year, month, day) = (num(0, 4), num(5, 7), num(8, 10));
    let (hour, min, sec) = (num(11, 13), num(14, 16), num(17, 19));
    if month == 0
        || month > 12
        || day == 0
        || day > 31
        || hour > 23
        || min > 59
        || sec > 60
        || year < 2000
    {
        return err(format!(
            "字段「published_at」的日期/时间数值超出范围：「{}」",
            raw
        ));
    }
    Ok(raw.to_string())
}

fn parse_asset_name(name: &str) -> Result<(), ManifestError> {
    if name.is_empty() {
        return err("资产 name 不能为空");
    }
    if name.len() > 120 {
        return err("资产 name 过长（上限 120 字符）");
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
    {
        return err(format!(
            "资产 name「{}」含不允许的字符（只允许字母数字与 . _ -，且不能含路径分隔符）",
            name
        ));
    }
    if name == "." || name == ".." {
        return err("资产 name 不能是「.」或「..」");
    }
    Ok(())
}

fn parse_asset_url(url: &str) -> Result<(), ManifestError> {
    if url.is_empty() {
        return err("资产 url 不能为空");
    }
    if url.len() > 400 {
        return err("资产 url 过长（上限 400 字符）");
    }
    if url.bytes().any(|b| b.is_ascii_whitespace() || b < 0x20) {
        return err(format!("资产 url「{}」含空白或控制字符", url));
    }
    if url.contains('|') || url.contains('\\') {
        return err(format!("资产 url「{}」不允许包含「|」或反斜杠", url));
    }
    if url.starts_with("https://") || url.starts_with("http://") {
        return Ok(());
    }
    if url.contains("://") {
        return err(format!(
            "资产 url「{}」用了不支持的协议（本版本只支持 https:// 或本地文件源的相对路径）",
            url
        ));
    }
    if url.starts_with('/') {
        return err(format!(
            "资产 url「{}」是绝对路径；本地文件源只接受相对路径",
            url
        ));
    }
    if url.contains(':') {
        return err(format!(
            "资产 url「{}」不允许包含「:」（避免盘符/协议歧义）",
            url
        ));
    }
    let segments: Vec<&str> = url.split('/').collect();
    for seg in &segments {
        if seg.is_empty() {
            return err(format!("资产 url「{}」存在空的路径段", url));
        }
        if *seg == "." || *seg == ".." {
            return err(format!("资产 url「{}」不允许「.」或「..」路径段", url));
        }
    }
    Ok(())
}

fn parse_signature_value(raw: &str) -> Result<Vec<u8>, ManifestError> {
    let trimmed = raw.trim();
    if trimmed.len() == 128 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return hex_decode(trimmed).map_err(|e| ManifestError {
            detail: format!("签名值不是合法十六进制：{}", e),
        });
    }
    match BASE64.decode(trimmed) {
        Ok(bytes) if bytes.len() == 64 => Ok(bytes),
        Ok(bytes) => err(format!(
            "签名解出来是 {} 字节，Ed25519 签名必须是 64 字节",
            bytes.len()
        )),
        Err(_) => err("签名值既不是 128 位十六进制、也不是合法的 base64".to_string()),
    }
}

/// 解析并校验清单字节。`bytes` 为清单文件原始内容。
pub fn parse(bytes: &[u8]) -> Result<Manifest, ManifestError> {
    let raw: RawManifest = serde_json::from_slice(bytes).map_err(|e| ManifestError {
        detail: translate_serde_error(&e),
    })?;

    if raw.schema != crate::SCHEMA_ID {
        return err(format!(
            "清单 schema 是「{}」，本版本只支持「{}」",
            raw.schema,
            crate::SCHEMA_ID
        ));
    }
    let channel = match raw.channel.as_str() {
        "stable" => Channel::Stable,
        "beta" => Channel::Beta,
        other => {
            return err(format!(
                "字段「channel」只能是 stable 或 beta，实际是「{}」",
                other
            ))
        }
    };
    let version = Version::parse(&raw.version).map_err(|e| ManifestError {
        detail: format!("字段「version」无效：{}", e),
    })?;
    let min_supported_from = match &raw.min_supported_from {
        Some(v) => Some(Version::parse(v).map_err(|e| ManifestError {
            detail: format!("字段「min_supported_from」无效：{}", e),
        })?),
        None => None,
    };
    let published_at = parse_published_at(&raw.published_at)?;
    let notes_url = match raw.notes_url {
        Some(u) => {
            if !(u.starts_with("https://") || u.starts_with("http://")) {
                return err(format!(
                    "字段「notes_url」必须是 http(s) 地址，实际是「{}」",
                    u
                ));
            }
            check_no_pipe_or_newline("notes_url", &u)?;
            Some(u)
        }
        None => None,
    };

    if raw.assets.is_empty() {
        return err("清单 assets 为空：没有任何可下载的文件");
    }
    if raw.assets.len() > 64 {
        return err("清单 assets 过多（上限 64 个）");
    }
    let mut assets = Vec::with_capacity(raw.assets.len());
    let mut seen = std::collections::BTreeSet::new();
    for (i, a) in raw.assets.iter().enumerate() {
        let kind = match a.kind.as_str() {
            "full" => AssetKind::Full,
            "patch" => AssetKind::Patch,
            "asset" => AssetKind::Asset,
            other => {
                return err(format!(
                    "第 {} 个资产的 kind 是「{}」，只能是 full / patch / asset",
                    i + 1,
                    other
                ))
            }
        };
        parse_asset_name(&a.name)?;
        if !seen.insert(a.name.clone()) {
            return err(format!("资产名「{}」重复出现", a.name));
        }
        if kind != AssetKind::Asset && a.size == 0 {
            return err(format!(
                "资产「{}」是 {} 类（程序本体），size 不能为 0",
                a.name,
                kind.as_str()
            ));
        }
        if !is_sha256_hex(&a.sha256) {
            return err(format!(
                "资产「{}」的 sha256 不是 64 位小写十六进制（实际：{}）",
                a.name, a.sha256
            ));
        }
        parse_asset_url(&a.url)?;
        check_no_pipe_or_newline("url", &a.url)?;
        if let Some(v) = &a.version {
            if v.is_empty() || v.len() > 64 {
                return err(format!("资产「{}」的 version 长度不合法（1..=64）", a.name));
            }
            if !v
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
            {
                return err(format!("资产「{}」的 version 含不允许的字符", a.name));
            }
        }
        assets.push(Asset {
            kind,
            name: a.name.clone(),
            size: a.size,
            sha256: a.sha256.to_ascii_lowercase(),
            version: a.version.clone(),
            url: a.url.clone(),
        });
    }

    let signature = match &raw.signature {
        None => None,
        Some(s) => {
            if s.alg != "ed25519" {
                return err(format!("签名 alg 是「{}」，本版本只支持 ed25519", s.alg));
            }
            if s.key_id.is_empty()
                || s.key_id.len() > 64
                || !s
                    .key_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
            {
                return err(format!(
                    "签名 key_id「{}」不合法（只允许字母数字与 . _ -，上限 64）",
                    s.key_id
                ));
            }
            let value = parse_signature_value(&s.value)?;
            Some(Signature {
                alg: s.alg.clone(),
                key_id: s.key_id.clone(),
                value,
            })
        }
    };

    Ok(Manifest {
        schema: raw.schema,
        channel,
        version,
        min_supported_from,
        published_at,
        notes_url,
        assets,
        signature,
    })
}

/// 规范化签名载荷（**这是发布方与客户端都必须遵守的签名文本**）。
///
/// 规则（字节级确定，UTF-8，`\n` 换行，末行也带 `\n`）：
/// ```text
/// mixtape.update-manifest.v1
/// channel: stable
/// version: 0.2.0
/// min_supported_from: 0.1.0        （没有则空）
/// published_at: 2026-11-01T00:00:00Z
/// notes_url: https://…             （没有则空）
/// asset: full|HuaiDJToolbox.exe|23800000|<sha256>||https://…
/// asset: asset|discogs400-vectors|0|<sha256>|2026-10-14|https://…
/// ```
/// 注意：**不包含 signature 字段本身**；资产顺序与清单中一致；字段值已按解析规则规范化
/// （sha256 小写、版本号规范化打印）。
pub fn canonical_payload(m: &Manifest) -> Vec<u8> {
    let mut s = String::new();
    s.push_str(crate::SCHEMA_ID);
    s.push('\n');
    s.push_str(&format!("channel: {}\n", m.channel.as_str()));
    s.push_str(&format!("version: {}\n", m.version));
    s.push_str(&format!(
        "min_supported_from: {}\n",
        m.min_supported_from
            .as_ref()
            .map(|v| v.to_string())
            .unwrap_or_default()
    ));
    s.push_str(&format!("published_at: {}\n", m.published_at));
    s.push_str(&format!(
        "notes_url: {}\n",
        m.notes_url.as_deref().unwrap_or("")
    ));
    for a in &m.assets {
        s.push_str(&format!(
            "asset: {}|{}|{}|{}|{}|{}\n",
            a.kind.as_str(),
            a.name,
            a.size,
            a.sha256,
            a.version.as_deref().unwrap_or(""),
            a.url
        ));
    }
    s.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good_json() -> serde_json::Value {
        serde_json::json!({
            "schema": "mixtape.update-manifest.v1",
            "channel": "stable",
            "version": "0.2.0",
            "min_supported_from": "0.1.0",
            "published_at": "2026-11-01T00:00:00Z",
            "notes_url": "https://example.invalid/notes/0.2.0.html",
            "assets": [
                { "kind": "full", "name": "HuaiDJToolbox.exe", "size": 23800000,
                  "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                  "url": "HuaiDJToolbox-0.2.0.exe" },
                { "kind": "asset", "name": "discogs400-vectors", "size": 0,
                  "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                  "version": "2026-10-14", "url": "vectors.json" }
            ]
        })
    }

    fn with_signature(mut v: serde_json::Value) -> serde_json::Value {
        v["signature"] = serde_json::json!({
            "alg": "ed25519",
            "key_id": "test-key-1",
            "value": "00".repeat(64)
        });
        v
    }

    #[test]
    fn parses_valid_manifest_without_signature() {
        let m = parse(good_json().to_string().as_bytes()).unwrap();
        assert_eq!(m.version.to_string(), "0.2.0");
        assert_eq!(m.channel, Channel::Stable);
        assert_eq!(m.assets.len(), 2);
        assert!(m.signature.is_none());
        assert_eq!(m.assets[0].kind, AssetKind::Full);
        assert_eq!(m.assets[1].kind, AssetKind::Asset);
    }

    #[test]
    fn parses_valid_manifest_with_signature() {
        let m = parse(with_signature(good_json()).to_string().as_bytes()).unwrap();
        let sig = m.signature.unwrap();
        assert_eq!(sig.alg, "ed25519");
        assert_eq!(sig.value.len(), 64);
    }

    #[test]
    fn rejects_unknown_field() {
        let mut v = good_json();
        v["extra_field"] = serde_json::json!(1);
        let e = parse(v.to_string().as_bytes()).unwrap_err();
        assert!(e.detail.contains("未知字段"), "{}", e.detail);
    }

    #[test]
    fn rejects_missing_required_field() {
        let mut v = good_json();
        v.as_object_mut().unwrap().remove("channel");
        let e = parse(v.to_string().as_bytes()).unwrap_err();
        assert!(e.detail.contains("缺少必需字段"), "{}", e.detail);
        assert!(e.detail.contains("channel"), "{}", e.detail);
    }

    #[test]
    fn rejects_type_error() {
        let mut v = good_json();
        v["assets"][0]["size"] = serde_json::json!("23800000");
        let e = parse(v.to_string().as_bytes()).unwrap_err();
        assert!(e.detail.contains("类型"), "{}", e.detail);
    }

    #[test]
    fn rejects_bad_schema_channel_version() {
        for (path, value) in [
            ("schema", "mixtape.update-manifest.v2"),
            ("channel", "nightly"),
            ("version", "0.2"),
            ("published_at", "2026/11/01 00:00:00"),
        ] {
            let mut v = good_json();
            v[path] = serde_json::json!(value);
            assert!(
                parse(v.to_string().as_bytes()).is_err(),
                "字段 {} 的值 {} 应当被拒绝",
                path,
                value
            );
        }
    }

    #[test]
    fn rejects_path_traversal_and_bad_urls() {
        for url in [
            "../evil.exe",
            "sub/../../evil.exe",
            "C:/evil.exe",
            "/abs/evil.exe",
            "ftp://x/y",
            "a//b",
        ] {
            let mut v = good_json();
            v["assets"][0]["url"] = serde_json::json!(url);
            assert!(
                parse(v.to_string().as_bytes()).is_err(),
                "url {} 应当被拒绝",
                url
            );
        }
        let mut v = good_json();
        v["assets"][0]["name"] = serde_json::json!("../evil.exe");
        assert!(parse(v.to_string().as_bytes()).is_err());
    }

    #[test]
    fn rejects_bad_sha_size_and_duplicates() {
        let mut v = good_json();
        v["assets"][0]["sha256"] = serde_json::json!("ABCDEF");
        assert!(parse(v.to_string().as_bytes()).is_err());

        let mut v = good_json();
        v["assets"][0]["size"] = serde_json::json!(0); // full 类不允许 0
        assert!(parse(v.to_string().as_bytes()).is_err());

        let mut v = good_json();
        v["assets"][1]["name"] = serde_json::json!("HuaiDJToolbox.exe"); // 重名
        assert!(parse(v.to_string().as_bytes()).is_err());
    }

    #[test]
    fn canonical_payload_is_stable_and_signature_free() {
        let m = parse(with_signature(good_json()).to_string().as_bytes()).unwrap();
        let p1 = canonical_payload(&m);
        let p2 =
            canonical_payload(&parse(with_signature(good_json()).to_string().as_bytes()).unwrap());
        assert_eq!(p1, p2);
        let text = String::from_utf8(p1.clone()).unwrap();
        assert!(
            !text.contains("signature"),
            "签名载荷不得包含 signature 字段"
        );
        assert!(!text.contains("test-key-1"), "签名载荷不得包含 key_id");
        assert!(text.ends_with('\n'));
        assert!(text.starts_with("mixtape.update-manifest.v1\n"));
        // 少一个可选字段（notes_url）必须改变载荷（不能让攻击者靠删字段绕过）
        let mut v = good_json();
        v.as_object_mut().unwrap().remove("notes_url");
        let m2 = parse(with_signature(v).to_string().as_bytes()).unwrap();
        assert_ne!(canonical_payload(&m2), p1);
    }
}
