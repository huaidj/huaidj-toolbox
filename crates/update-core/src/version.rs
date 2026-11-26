//! 语义化版本子集：`major.minor.patch` + 可选 pre-release（+ 可选 build 元数据，仅接受不参与比较）。
//!
//! 依据 SemVer 2.0.0 §9-§11 的比较规则手写实现（不引入新依赖）：
//! - 主版本/次版本/修订号：数字比较，禁止前导零；
//! - pre-release：按点分段，数字段按数字比较、字母数字段按 ASCII 字典序比较，
//!   数字段 < 字母数字段；段数少者（前缀相同时）更小；
//! - 有 pre-release 的版本 < 无 pre-release 的同版本号（1.0.0-rc.1 < 1.0.0）；
//! - build 元数据（`+...`）：本子集允许出现但**不参与比较**（SemVer §10）。

use std::cmp::Ordering;
use std::fmt;

/// 版本解析失败原因（面向人，可直接上屏）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionError {
    pub input: String,
    pub reason: String,
}

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "版本号「{}」无法识别：{}", self.input, self.reason)
    }
}

impl std::error::Error for VersionError {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreIdent {
    Num(u64),
    Text(String),
}

/// 解析后的版本号。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreIdent>,
    /// 原始 build 元数据（不参与比较，仅回显）。
    build: Option<String>,
}

fn parse_number(part: &str, what: &str, input: &str) -> Result<u64, VersionError> {
    let err = |reason: String| VersionError {
        input: input.to_string(),
        reason,
    };
    if part.is_empty() {
        return Err(err(format!("{}为空", what)));
    }
    if !part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(err(format!("{}「{}」包含非数字字符", what, part)));
    }
    if part.len() > 1 && part.starts_with('0') {
        return Err(err(format!(
            "{}「{}」有前导零（SemVer 不允许）",
            what, part
        )));
    }
    part.parse::<u64>()
        .map_err(|_| err(format!("{}「{}」数值过大", what, part)))
}

impl Version {
    /// 严格解析。接受：`1.2.3`、`1.2.3-rc.1`、`1.2.3-rc.1+build.5`。
    pub fn parse(input: &str) -> Result<Version, VersionError> {
        let err = |reason: String| VersionError {
            input: input.to_string(),
            reason,
        };
        if input.is_empty() {
            return Err(err("内容为空".to_string()));
        }
        if input.trim() != input {
            return Err(err("首尾有多余空白".to_string()));
        }
        // 先切 build 元数据（+），再切 pre-release（-）
        let (core_and_pre, build) = match input.split_once('+') {
            Some((a, b)) => {
                if b.is_empty() {
                    return Err(err("build 元数据为空".to_string()));
                }
                if b.contains('+') {
                    return Err(err("build 元数据中出现多余的「+」".to_string()));
                }
                if !b.split('.').all(|id| {
                    !id.is_empty() && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                }) {
                    return Err(err(format!("build 元数据「{}」含非法字符", b)));
                }
                (a, Some(b.to_string()))
            }
            None => (input, None),
        };
        let (core, pre_raw) = match core_and_pre.split_once('-') {
            Some((a, b)) => (a, Some(b)),
            None => (core_and_pre, None),
        };
        let mut parts = core.split('.');
        let (major, minor, patch) = match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(a), Some(b), Some(c), None) => (
                parse_number(a, "主版本号", input)?,
                parse_number(b, "次版本号", input)?,
                parse_number(c, "修订号", input)?,
            ),
            (Some(_), Some(_), None, None) => {
                return Err(err("只给了两段，需要 major.minor.patch".to_string()))
            }
            (Some(_), _, _, Some(_)) => return Err(err("多于三段数字".to_string())),
            _ => return Err(err("缺少 major.minor.patch 三段".to_string())),
        };
        let mut pre = Vec::new();
        if let Some(raw) = pre_raw {
            if raw.is_empty() {
                return Err(err("pre-release 为空（「-」后没有内容）".to_string()));
            }
            for id in raw.split('.') {
                if id.is_empty() {
                    return Err(err("pre-release 里有点分隔的空段".to_string()));
                }
                if !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
                    return Err(err(format!("pre-release 段「{}」含非法字符", id)));
                }
                if id.bytes().all(|c| c.is_ascii_digit()) {
                    if id.len() > 1 && id.starts_with('0') {
                        return Err(err(format!("pre-release 数字段「{}」有前导零", id)));
                    }
                    let value = id
                        .parse::<u64>()
                        .map_err(|_| err(format!("pre-release 数字段「{}」数值过大", id)))?;
                    pre.push(PreIdent::Num(value));
                } else {
                    pre.push(PreIdent::Text(id.to_string()));
                }
            }
        }
        Ok(Version {
            major,
            minor,
            patch,
            pre,
            build,
        })
    }

    pub fn major(&self) -> u64 {
        self.major
    }
    pub fn minor(&self) -> u64 {
        self.minor
    }
    pub fn patch(&self) -> u64 {
        self.patch
    }
    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
    pub fn build_metadata(&self) -> Option<&str> {
        self.build.as_deref()
    }

    /// 是否为正式发布版（无 pre-release）且主版本/次版本/修订号相同。
    pub fn same_release_line(&self, other: &Version) -> bool {
        (self.major, self.minor, self.patch) == (other.major, other.minor, other.patch)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.pre.is_empty() {
            write!(f, "-")?;
            for (i, id) in self.pre.iter().enumerate() {
                if i > 0 {
                    write!(f, ".")?;
                }
                match id {
                    PreIdent::Num(n) => write!(f, "{}", n)?,
                    PreIdent::Text(t) => write!(f, "{}", t)?,
                }
            }
        }
        if let Some(b) = &self.build {
            write!(f, "+{}", b)?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| compare_pre(&self.pre, &other.pre))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_pre(a: &[PreIdent], b: &[PreIdent]) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => return Ordering::Equal,
        // 无 pre-release > 有 pre-release（1.0.0 > 1.0.0-rc.1）
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        (false, false) => {}
    }
    for (x, y) in a.iter().zip(b.iter()) {
        let ord = match (x, y) {
            (PreIdent::Num(n1), PreIdent::Num(n2)) => n1.cmp(n2),
            (PreIdent::Num(_), PreIdent::Text(_)) => Ordering::Less,
            (PreIdent::Text(_), PreIdent::Num(_)) => Ordering::Greater,
            (PreIdent::Text(s1), PreIdent::Text(s2)) => s1.cmp(s2),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn parses_basic_and_prerelease() {
        assert_eq!(v("0.2.0").to_string(), "0.2.0");
        assert_eq!(v("1.2.3-rc.1").to_string(), "1.2.3-rc.1");
        assert_eq!(v("1.2.3-rc.1+build.5").to_string(), "1.2.3-rc.1+build.5");
        assert!(!v("1.2.3").is_prerelease());
        assert!(v("1.2.3-rc.1").is_prerelease());
    }

    #[test]
    fn rejects_malformed() {
        for bad in [
            "",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "01.2.3",
            "1.02.3",
            "1.2.03",
            "1.2.3-",
            "1.2.3-rc..1",
            "1.2.3-rc.01",
            "1.2.3+",
            " 1.2.3",
            "1.2.3 ",
            "1.2.3-bad_underscore",
            "1.2.3-rc.1+",
            "v1.2.3",
        ] {
            assert!(Version::parse(bad).is_err(), "应当拒绝：{:?}", bad);
        }
    }

    #[test]
    fn semver_precedence_chain() {
        // SemVer 2.0.0 §11 规范链
        let chain = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "1.1.0",
            "2.0.0",
        ];
        for pair in chain.windows(2) {
            let a = v(pair[0]);
            let b = v(pair[1]);
            assert!(a < b, "{} 应小于 {}", pair[0], pair[1]);
            assert!(b > a, "{} 应大于 {}", pair[1], pair[0]);
        }
    }

    #[test]
    fn numeric_pre_release_is_lower_than_text() {
        assert!(v("1.0.0-1") < v("1.0.0-alpha"));
        assert!(v("1.0.0-2") > v("1.0.0-1"));
        assert!(v("1.0.0-10") > v("1.0.0-9"));
    }

    #[test]
    fn build_metadata_ignored_in_ordering() {
        assert_eq!(v("1.2.3+a").cmp(&v("1.2.3+b")), Ordering::Equal);
        assert_eq!(v("1.2.3+a").cmp(&v("1.2.3")), Ordering::Equal);
    }

    #[test]
    fn same_release_line_check() {
        assert!(v("0.2.0").same_release_line(&v("0.2.0-rc.1")));
        assert!(!v("0.2.0").same_release_line(&v("0.2.1")));
    }
}
