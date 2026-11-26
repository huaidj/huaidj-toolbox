//! 公钥表（钉在二进制里）与清单签名判定。
//!
//! 公钥管理方案（详见 `findings/E2-E3-about-and-ota.md`）：
//! - 正式公钥以**编译期常量**写死在 [`PINNED_PUBLIC_KEYS`]，运行期既不能改也不能加载外部文件；
//! - 当前为**占位状态**（`public_key_hex: None`）——即本预发布版本**没有内置任何可用公钥**，
//!   任何清单的签名都无法通过校验，这是刻意的安全默认值（离线安装不受影响）；
//! - 轮换：新增一条 `PinnedKey` 并随版本一起发布（旧 key 保留到所有客户端升级完），
//!   清单里的 `signature.key_id` 决定用哪把钥匙验签；
//! - 测试/开发可临时注入一把"一次性密钥"（[`Keyring::with_extra_key`]），CLI 侧有显式开关，
//!   且发布构建（release）默认禁止。

use crate::ed25519::hex_decode;
use crate::manifest::{canonical_payload, Manifest};

/// 编译期钉在二进制里的公钥条目。
#[derive(Debug, Clone, Copy)]
pub struct PinnedKey {
    pub key_id: &'static str,
    /// `Some(hex)` = 真公钥（64 位十六进制）；`None` = 占位（未启用）。
    pub public_key_hex: Option<&'static str>,
    pub note: &'static str,
}

/// 占位说明（会原样出现在 CLI 输出里，便于用户理解"为什么不能在线更新"）。
pub const PLACEHOLDER_NOTE: &str =
    "本版本内置的更新公钥是占位值（预发布，更新服务器尚未搭建）。签名校验因此无法通过——\
     请使用离线安装包更新；正式版本的二进制里会钉入正式公钥。";

/// 钉进二进制的公钥表。**发布前必须把占位条目替换成真公钥**。
pub const PINNED_PUBLIC_KEYS: &[PinnedKey] = &[PinnedKey {
    key_id: "placeholder-not-for-release",
    public_key_hex: None,
    note: PLACEHOLDER_NOTE,
}];

#[derive(Debug, Clone)]
pub struct ActiveKey {
    pub key_id: String,
    pub public_key: [u8; 32],
    pub source: &'static str,
}

#[derive(Debug, Clone)]
pub struct Keyring {
    keys: Vec<ActiveKey>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringError {
    /// 占位状态：没有任何可用公钥。
    NoActiveKeys,
    InvalidKeyMaterial(String),
}

impl std::fmt::Display for KeyringError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyringError::NoActiveKeys => write!(f, "{}", PLACEHOLDER_NOTE),
            KeyringError::InvalidKeyMaterial(d) => write!(f, "公钥材料无效：{}", d),
        }
    }
}

fn parse_key(key_id: &str, hex: &str, source: &'static str) -> Result<ActiveKey, KeyringError> {
    let bytes = hex_decode(hex.trim())
        .map_err(|e| KeyringError::InvalidKeyMaterial(format!("{}（{}）", e, key_id)))?;
    let public_key: [u8; 32] = bytes.as_slice().try_into().map_err(|_| {
        KeyringError::InvalidKeyMaterial(format!("公钥必须是 32 字节（{}）", key_id))
    })?;
    Ok(ActiveKey {
        key_id: key_id.to_string(),
        public_key,
        source,
    })
}

impl Keyring {
    /// 正式密钥环：只用编译期常量里的公钥。
    pub fn production() -> Result<Keyring, KeyringError> {
        let mut keys = Vec::new();
        for k in PINNED_PUBLIC_KEYS {
            if let Some(hex) = k.public_key_hex {
                keys.push(parse_key(k.key_id, hex, "pinned")?);
            }
        }
        if keys.is_empty() {
            return Err(KeyringError::NoActiveKeys);
        }
        Ok(Keyring { keys })
    }

    /// 测试/开发用：在正式表之外追加一把一次性公钥。
    pub fn with_extra_key(key_id: &str, hex: &str) -> Result<Keyring, KeyringError> {
        let mut ring = Keyring { keys: Vec::new() };
        ring.add_extra_key(key_id, hex)?;
        Ok(ring)
    }

    pub fn add_extra_key(&mut self, key_id: &str, hex: &str) -> Result<(), KeyringError> {
        if key_id.is_empty() {
            return Err(KeyringError::InvalidKeyMaterial("key_id 不能为空".into()));
        }
        if self.keys.iter().any(|k| k.key_id == key_id) {
            return Err(KeyringError::InvalidKeyMaterial(format!(
                "key_id「{}」重复",
                key_id
            )));
        }
        let key = parse_key(key_id, hex, "extra")?;
        self.keys.push(key);
        Ok(())
    }

    pub fn keys(&self) -> &[ActiveKey] {
        &self.keys
    }

    pub fn lookup(&self, key_id: &str) -> Option<&ActiveKey> {
        self.keys.iter().find(|k| k.key_id == key_id)
    }
}

/// 签名判定结果（每一项都有对应的白话解释）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureCheck {
    Ok { key_id: String },
    Missing,
    UnsupportedAlg { alg: String },
    UnknownKeyId { key_id: String, known: Vec<String> },
    Invalid { key_id: String },
}

impl SignatureCheck {
    pub fn is_ok(&self) -> bool {
        matches!(self, SignatureCheck::Ok { .. })
    }

    /// 面向用户的中文说明。
    pub fn reason_zh(&self) -> String {
        match self {
            SignatureCheck::Ok { key_id } => {
                format!("签名校验通过（公钥 {}）", key_id)
            }
            SignatureCheck::Missing => {
                "更新清单没有签名，出于安全考虑已拒绝。请从官方渠道重新获取更新包。".to_string()
            }
            SignatureCheck::UnsupportedAlg { alg } => format!(
                "更新清单用了本版本不认识的签名算法「{}」（只支持 ed25519），已拒绝。",
                alg
            ),
            SignatureCheck::UnknownKeyId { key_id, known } => format!(
                "更新清单由未知公钥「{}」签名（本版本认识：{}）。可能是更新包来自别的渠道或太新，已拒绝。",
                key_id,
                if known.is_empty() { "无".to_string() } else { known.join("、") }
            ),
            SignatureCheck::Invalid { key_id } => format!(
                "签名与清单内容对不上（公钥 {}）——文件可能被改动或损坏，已拒绝安装。",
                key_id
            ),
        }
    }
}

/// 对清单做签名校验：缺失/算法不符/未知钥匙/不匹配 → 一律拒绝。
pub fn check_manifest_signature(m: &Manifest, ring: &Keyring) -> SignatureCheck {
    let sig = match &m.signature {
        None => return SignatureCheck::Missing,
        Some(s) => s,
    };
    if sig.alg != "ed25519" {
        return SignatureCheck::UnsupportedAlg {
            alg: sig.alg.clone(),
        };
    }
    let key = match ring.lookup(&sig.key_id) {
        Some(k) => k,
        None => {
            return SignatureCheck::UnknownKeyId {
                key_id: sig.key_id.clone(),
                known: ring.keys().iter().map(|k| k.key_id.clone()).collect(),
            }
        }
    };
    let payload = canonical_payload(m);
    if crate::ed25519::verify(&sig.value, &payload, &key.public_key) {
        SignatureCheck::Ok {
            key_id: sig.key_id.clone(),
        }
    } else {
        SignatureCheck::Invalid {
            key_id: sig.key_id.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{parse, Manifest};

    fn signed_manifest(
        seed: &[u8; 32],
        key_id: &str,
        mutate: impl FnOnce(&mut serde_json::Value),
    ) -> Manifest {
        let mut v = serde_json::json!({
            "schema": "mixtape.update-manifest.v1",
            "channel": "stable",
            "version": "0.2.0",
            "min_supported_from": "0.1.0",
            "published_at": "2026-11-01T00:00:00Z",
            "assets": [
                { "kind": "full", "name": "HuaiDJToolbox.exe", "size": 3,
                  "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                  "url": "HuaiDJToolbox-0.2.0.exe" }
            ]
        });
        mutate(&mut v);
        // 先用不带 signature 的载荷签名，再填入
        let unsigned: Manifest = parse(v.to_string().as_bytes()).unwrap();
        let payload = canonical_payload(&unsigned);
        let sig = crate::ed25519::sign(&payload, seed);
        v["signature"] = serde_json::json!({
            "alg": "ed25519",
            "key_id": key_id,
            "value": crate::hex_encode(&sig),
        });
        parse(v.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn accepts_signature_from_pinned_extra_key() {
        let seed = [21u8; 32];
        let pk = crate::ed25519::public_key_from_seed(&seed);
        let ring = Keyring::with_extra_key("test-key", &crate::hex_encode(&pk)).unwrap();
        let m = signed_manifest(&seed, "test-key", |_| {});
        assert_eq!(
            check_manifest_signature(&m, &ring),
            SignatureCheck::Ok {
                key_id: "test-key".to_string()
            }
        );
    }

    #[test]
    fn rejects_missing_unknown_and_invalid() {
        let seed = [22u8; 32];
        let pk = crate::ed25519::public_key_from_seed(&seed);
        let ring = Keyring::with_extra_key("test-key", &crate::hex_encode(&pk)).unwrap();

        // 缺失签名
        let mut v = serde_json::json!({
            "schema": "mixtape.update-manifest.v1", "channel": "stable", "version": "0.2.0",
            "published_at": "2026-11-01T00:00:00Z",
            "assets": [{ "kind": "asset", "name": "a.bin", "size": 0,
                "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "url": "a.bin" }]
        });
        let m = parse(v.to_string().as_bytes()).unwrap();
        assert_eq!(check_manifest_signature(&m, &ring), SignatureCheck::Missing);

        // 未知 key_id
        let m = signed_manifest(&seed, "other-key", |_| {});
        match check_manifest_signature(&m, &ring) {
            SignatureCheck::UnknownKeyId { key_id, .. } => assert_eq!(key_id, "other-key"),
            other => panic!("应当拒绝未知钥匙，实际 {:?}", other),
        }

        // 签名后改动清单内容 → 不匹配
        let seed2 = [23u8; 32];
        let pk2 = crate::ed25519::public_key_from_seed(&seed2);
        let ring2 = Keyring::with_extra_key("test-key", &crate::hex_encode(&pk2)).unwrap();
        let m = signed_manifest(&seed2, "test-key", |_| {});
        v = serde_json::to_value(serde_json::json!({
            "schema": "mixtape.update-manifest.v1", "channel": "stable", "version": "0.3.0",
            "published_at": "2026-11-01T00:00:00Z",
            "assets": [{ "kind": "asset", "name": "a.bin", "size": 0,
                "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "url": "a.bin" }]
        }))
        .unwrap();
        // 把原签名搬到改动过版本的清单上
        v["signature"] = serde_json::json!({
            "alg": "ed25519", "key_id": "test-key",
            "value": crate::hex_encode(&m.signature.as_ref().unwrap().value),
        });
        let tampered = parse(v.to_string().as_bytes()).unwrap();
        match check_manifest_signature(&tampered, &ring2) {
            SignatureCheck::Invalid { .. } => {}
            other => panic!("篡改清单应当验签失败，实际 {:?}", other),
        }
    }

    #[test]
    fn production_keyring_is_placeholder_until_release() {
        match Keyring::production() {
            Err(KeyringError::NoActiveKeys) => {}
            other => panic!("默认应为占位（无可用公钥），实际 {:?}", other),
        }
        assert!(PLACEHOLDER_NOTE.contains("占位"));
    }
}
