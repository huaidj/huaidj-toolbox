//! rekordbox 配置解析（`rekordbox3.settings`）。
//!
//! 真机事实（只读核对，见 `findings/D14-source-discovery.md`）：rekordbox 6 的设置文件是
//! `%APPDATA%\Pioneer\rekordbox6\rekordbox3.settings`，内容为
//! `<?xml version="1.0" encoding="UTF-8"?><PROPERTIES><VALUE name="K" val="V"/>...</PROPERTIES>`。
//! 其中 `name="masterDbDirectory"` 就是**曲库位置**（本机为 `C:/Users/example/AppData/Roaming/Pioneer/rekordbox`）。
//!
//! 这里刻意不引入 XML 依赖：只需要「按顺序取出所有 `<VALUE name=... val=...>`」，
//! 属性顺序、自闭合与注释都要能容忍；解析结果只用作路径线索，绝不回写文件。

/// 设置文件读取上限（真机文件约 51 KiB；上限只用于拒绝异常文件）。
pub const SETTINGS_MAX_BYTES: usize = 1024 * 1024;

/// 本模块认识的文件名（rkordbox 6 与旧版目录各一份）。
pub const SETTINGS_FILE_NAMES: [&str; 1] = ["rekordbox3.settings"];

/// 一台机器上可能存在的设置文件相对 `%APPDATA%` 的位置（按新→旧顺序）。
pub const SETTINGS_RELATIVE_DIRS: [&str; 2] = ["Pioneer/rekordbox6", "Pioneer/rekordbox"];

/// 解出 `masterDbDirectory`：曲库位置。
pub fn master_db_directory(text: &str) -> Option<String> {
    value(text, "masterDbDirectory")
}

/// 解出 `pioneerDirectory`：Pioneer 自有目录（配置目录线索）。
pub fn pioneer_directory(text: &str) -> Option<String> {
    value(text, "pioneerDirectory")
}

/// 解出任意 `<VALUE name=..>`。
pub fn value(text: &str, name: &str) -> Option<String> {
    values(text)
        .into_iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v)
        .filter(|v| !v.trim().is_empty())
}

/// 取出全部键值对（保持文件顺序）。
pub fn values(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let stripped = strip_comments(text);
    let mut rest: &str = &stripped;
    while let Some(pos) = rest.find("<VALUE") {
        let after = &rest[pos + "<VALUE".len()..];
        let end_rel = after.find('>').unwrap_or(after.len());
        let tag = &after[..end_rel];
        let name = attr(tag, "name");
        let val = attr(tag, "val");
        if let (Some(n), Some(v)) = (name, val) {
            out.push((n, v));
        }
        rest = &after[end_rel.min(after.len())..];
        if rest.is_empty() {
            break;
        }
    }
    out
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn attr(tag: &str, key: &str) -> Option<String> {
    let needle_a = format!("{key}=\"");
    let needle_b = format!("{key}='");
    let (pos, quote) = match tag.find(&needle_a) {
        Some(p) => (p + needle_a.len(), '"'),
        None => {
            let p = tag.find(&needle_b)?;
            (p + needle_b.len(), '\'')
        }
    };
    let tail = &tag[pos..];
    let end = tail.find(quote)?;
    Some(unescape(&tail[..end]))
}

/// 最小的 XML 实体还原（配置里出现 `&amp;` 等时不能把路径弄坏）。
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        if let Some(semi) = tail.find(';') {
            let entity = &tail[1..semi];
            let replacement = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => entity
                    .strip_prefix('#')
                    .and_then(|num| num.parse::<u32>().ok())
                    .and_then(char::from_u32),
            };
            match replacement {
                Some(c) => {
                    out.push(c);
                    rest = &tail[semi + 1..];
                    continue;
                }
                None => {
                    out.push('&');
                    rest = &tail[1..];
                    continue;
                }
            }
        }
        out.push('&');
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 与真机文件同形的最小片段（键名与属性顺序都取自真机）。
    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>

<PROPERTIES>
  <VALUE name="DeviceLogEnable" val="0"/>
  <VALUE name="pioneerDirectory" val="C:/Users/example/AppData/Roaming/Pioneer/rekordbox"/>
  <VALUE name="masterDbDirectory" val="C:/Users/example/AppData/Roaming/Pioneer/rekordbox"/>
  <!-- <VALUE name="ShouldBeIgnored" val="X"/> -->
  <VALUE val="D:/CloudMusic" name="DownloadFolder"/>
  <VALUE name='SingleQuoted' val='1'/>
</PROPERTIES>
"#;

    #[test]
    fn reads_master_db_directory_from_real_shape() {
        assert_eq!(
            master_db_directory(SAMPLE).as_deref(),
            Some("C:/Users/example/AppData/Roaming/Pioneer/rekordbox")
        );
    }

    #[test]
    fn tolerates_attribute_order_and_single_quotes() {
        assert_eq!(
            value(SAMPLE, "DownloadFolder").as_deref(),
            Some("D:/CloudMusic")
        );
        assert_eq!(value(SAMPLE, "SingleQuoted").as_deref(), Some("1"));
    }

    #[test]
    fn ignores_commented_out_values() {
        assert_eq!(value(SAMPLE, "ShouldBeIgnored"), None);
    }

    #[test]
    fn missing_key_is_none_and_blank_is_none() {
        assert_eq!(value(SAMPLE, "NoSuchKey"), None);
        assert_eq!(
            value(
                "<PROPERTIES><VALUE name=\"x\" val=\"  \"/></PROPERTIES>",
                "x"
            ),
            None
        );
    }

    #[test]
    fn entity_unescape_keeps_paths_intact() {
        let text = r#"<PROPERTIES><VALUE name="masterDbDirectory" val="D:/A &amp; B/&#26085;&#26412;"/></PROPERTIES>"#;
        assert_eq!(master_db_directory(text).as_deref(), Some("D:/A & B/日本"));
    }

    #[test]
    fn truncated_file_does_not_panic() {
        assert_eq!(value("<VALUE name=\"a\"", "a"), None);
        assert_eq!(value("<!-- unterminated", "a"), None);
        assert_eq!(value("", "a"), None);
    }
}
