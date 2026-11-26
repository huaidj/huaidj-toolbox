//! 坏DJ工具箱 OTA 更新地基（`mixtape.update-manifest.v1`）。
//!
//! 本轮范围（只做地基，不搭服务器、不接 UI）：
//! - [`version`]：SemVer 子集解析与比较（手写，无新依赖）；
//! - [`manifest`]：清单严格解析（未知字段/缺字段/类型错误 → 明确报错）；
//! - [`ed25519`]：Ed25519 验签（零第三方依赖，RFC 8032 测试向量自检）；
//! - [`keyring`]：公钥钉在二进制里的密钥表（当前为占位 + 轮换设计）；
//! - [`source`]：更新源解析（本地文件源；网络源本轮固定 `not_configured`，绝不联网）；
//! - [`pipeline`]：检查/下载/三重校验/暂存安装/回滚记录的端到端流程。
//!
//! 设计原则（继承 A6「决策权在用户」）：不静默更新、不跳过校验、不夹带遥测、
//! 所有输出只写调用者显式指定的目录、离线安装永远是合法路径。

pub mod ed25519;
pub mod keyring;
pub mod manifest;
pub mod pipeline;
pub mod sha256;
pub mod source;
pub mod version;

/// 更新清单的固定文件名（本地文件源目录约定的入口）。
pub const MANIFEST_FILE_NAME: &str = "mixtape.update-manifest.json";

/// 清单 schema 标识。
pub const SCHEMA_ID: &str = "mixtape.update-manifest.v1";

/// 本工具自身版本（CLI `version` 用）。
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 十六进制编码（小写）。
pub fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        let data = [0u8, 1, 15, 16, 255, 128];
        assert_eq!(hex_encode(&data), "00010f10ff80");
        assert_eq!(ed25519::hex_decode("00010F10ff80").unwrap(), data.to_vec());
        assert!(ed25519::hex_decode("abc").is_err());
        assert!(ed25519::hex_decode("zz").is_err());
    }
}
