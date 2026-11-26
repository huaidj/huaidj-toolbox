//! The archived v16 naming policy, including Windows filenames and strict reversal.
use crate::conversion_metadata::Tags;
use serde::{Deserialize, Serialize};
use unicode_general_category::{get_general_category, GeneralCategory as Category};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct NameDecision {
    pub original_name: String,
    pub output_name: String,
    pub status: String,
    pub source: String,
    pub title: Option<String>,
    pub artist: Option<String>,
}
fn filename_stem(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or("");
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}
fn ordinal_ignore_case(a: &str, b: &str) -> bool {
    // Ordinal comparison cannot expand one character into several (e.g. ß -> SS).
    fn upper(c: char) -> char {
        let mut values = c.to_uppercase();
        let first = values.next().unwrap();
        if values.next().is_some() {
            c
        } else {
            first
        }
    }
    a.chars().map(upper).eq(b.chars().map(upper))
}
fn looks_broken(value: &str) -> bool {
    value.chars().any(|c| c == '\u{fffd}' || c.is_control())
        || ["Ã", "Â", "ä¸", "äº", "å¤", "å¹", "æ–", "æ—"]
            .iter()
            .any(|s| value.contains(s))
}
fn letter_or_digit(c: char) -> bool {
    // v16 uses char.IsLetterOrDigit over UTF-16 chars, not Rune.IsLetterOrDigit.
    u32::from(c) <= 0xffff
        && matches!(
            get_general_category(c),
            Category::UppercaseLetter
                | Category::LowercaseLetter
                | Category::TitlecaseLetter
                | Category::ModifierLetter
                | Category::OtherLetter
                | Category::DecimalNumber
        )
}
fn readable(value: Option<&str>) -> bool {
    value
        .is_some_and(|s| !s.trim().is_empty() && !looks_broken(s) && s.chars().any(letter_or_digit))
}
const CP1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];
fn cp_decode(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| {
            if (0x80..0xa0).contains(&b) {
                CP1252[(b - 0x80) as usize]
            } else {
                char::from(b)
            }
        })
        .collect()
}
fn cp_encode(value: &str) -> Option<Vec<u8>> {
    value
        .chars()
        .map(|c| match u32::from(c) {
            0..=0x7f | 0xa0..=0xff => Some(c as u8),
            _ => CP1252.iter().position(|&v| v == c).map(|i| i as u8 + 0x80),
        })
        .collect()
}
fn reverse_mojibake(value: &str) -> Option<String> {
    let bytes = cp_encode(value)?;
    let candidate = String::from_utf8(bytes).ok()?;
    if candidate == value
        || looks_broken(&candidate)
        || !candidate.chars().any(|c| c > '\u{7f}')
        || cp_decode(candidate.as_bytes()) != value
    {
        return None;
    }
    Some(candidate)
}
pub fn safe_filename(value: &str) -> String {
    let normalized: String = value
        .nfc()
        .map(|c| {
            if c < ' ' || ['/', '\\', ':', '*', '?', '"', '<', '>', '|'].contains(&c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let trimmed = normalized.trim().trim_end_matches('.').trim();
    let mut text = if trimmed.is_empty() {
        "未命名音频".to_owned()
    } else {
        trimmed.to_owned()
    };
    let reserved = text.split('.').next().unwrap_or("").to_ascii_uppercase();
    if matches!(
        reserved.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        text.insert(0, '_');
    }
    if let Some((offset, _)) = text.grapheme_indices(true).nth(160) {
        text.truncate(offset);
        text.truncate(text.trim_end_matches([' ', '.']).len());
    }
    text
}
pub fn resolve(
    input: &str,
    decoded: &str,
    tags: &Tags,
    override_name: Option<&str>,
) -> NameDecision {
    let original = filename_stem(input);
    let title = tags.get("title").cloned();
    let artist = tags.get("artist").cloned();
    let mut chosen = original.to_owned();
    let mut source = "source-filename";
    let mut status = "preserved";
    if looks_broken(original) {
        if readable(title.as_deref()) {
            chosen = if readable(artist.as_deref()) {
                format!("{} - {}", title.as_ref().unwrap(), artist.as_ref().unwrap())
            } else {
                title.as_ref().unwrap().clone()
            };
            source = "audio-tags";
            status = "repaired-from-tags";
        } else if !ordinal_ignore_case(input, decoded) && readable(Some(filename_stem(decoded))) {
            chosen = filename_stem(decoded).into();
            source = "decoded-filename";
            status = "repaired-from-decoder";
        } else if let Some(reversed) = reverse_mojibake(original) {
            chosen = reversed;
            source = "verified-cp1252-utf8-reversal";
            status = "repaired-encoding";
        } else {
            status = "needs-review";
        }
    }
    if let Some(value) = override_name.filter(|s| !s.trim().is_empty()) {
        chosen = value.into();
        source = "user";
        status = "manual";
    }
    let safe = safe_filename(&chosen);
    if safe != chosen && status == "preserved" {
        status = "filename-sanitized";
    }
    NameDecision {
        original_name: original.into(),
        output_name: safe,
        status: status.into(),
        source: source.into(),
        title,
        artist,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_reversal_requires_reversible_and_readable_utf8() {
        assert_eq!(
            resolve(
                "F:/ä¸\u{ad}æ–‡.wav",
                "F:/ä¸\u{ad}æ–‡.wav",
                &Tags::new(),
                None
            )
            .output_name,
            "中文"
        );
        for s in ["Ã", "ÂA", "Ã©�", "Ã你好"] {
            assert_eq!(resolve(s, s, &Tags::new(), None).status, "needs-review");
        }
    }
    #[test]
    fn truncation_preserves_graphemes_and_nfc() {
        for cluster in ["👨‍👩‍👧‍👦", "🇨🇳", "✈️", "e\u{301}"] {
            let safe = safe_filename(&cluster.repeat(161));
            assert_eq!(safe.graphemes(true).count(), 160);
            assert_eq!(safe, cluster.nfc().collect::<String>().repeat(160));
        }
        // StringInfo's Rev.35 rules do not use the newer Indic GB9c rule.
        assert_eq!(safe_filename(&"क्ष".repeat(161)), "क्ष".repeat(80));
        assert_eq!(safe_filename(" CON.mp3 . "), "_CON.mp3");
        assert_eq!(safe_filename(" /\\:*?\"<>|\n "), "未命名音频");
    }
    #[test]
    fn override_and_tags_do_not_mutate_source() {
        let tags = Tags::from([
            ("title".into(), "长夜".into()),
            ("artist".into(), "DJ".into()),
        ]);
        assert_eq!(
            resolve("F:/�.ncm", "F:/decoded.flac", &tags, None).output_name,
            "长夜 - DJ"
        );
        assert_eq!(
            resolve("F:/�.ncm", "F:/decoded.flac", &tags, Some("手动?名字")).output_name,
            "手动 名字"
        );
        assert_eq!(
            resolve("F:/normal.wav", "F:/normal.wav", &tags, None).status,
            "preserved"
        );
        assert_eq!(tags["title"], "长夜");
    }
    #[test]
    #[ignore = "requires an independently generated archived v16 C# naming oracle"]
    fn archived_csharp_naming_oracle() {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Case {
            input: String,
            decoded: String,
            tags: Tags,
            override_name: Option<String>,
            expected: NameDecision,
        }
        let path = std::env::var("MIXTAPE_NAME_ORACLE").expect("explicit archived oracle required");
        let cases: Vec<Case> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for (i, c) in cases.iter().enumerate() {
            assert_eq!(
                resolve(&c.input, &c.decoded, &c.tags, c.override_name.as_deref()),
                c.expected,
                "name case {i}: {}",
                c.input
            );
        }
        println!("NAME_ORACLE_CASES={}", cases.len());
    }
}
