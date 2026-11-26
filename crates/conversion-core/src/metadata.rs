//! v15-compatible FFmetadata parsing and NCM field precedence. No artwork lookup.
//!
//! Tag bytes that are not valid UTF-8 are identified explicitly (GBK, Windows-1252,
//! ISO-8859-1) instead of being replaced by U+FFFD. FFmpeg passes through the bytes a
//! tag frame claims to hold, and old Chinese tools store GBK inside frames that claim
//! UTF-8, so a lossy decode turns a real title into replacement characters and writes
//! them back into the converted file. A field whose bytes no known encoding can turn
//! into text stays unknown and is dropped, which is visible in the evidence below.
use anyhow::{ensure, Result};
use std::{collections::BTreeMap, ffi::OsString, io::Read, path::Path};
pub type Tags = BTreeMap<String, String>;

/// Identified encoding of one tag field's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TagTextEncoding {
    Utf8,
    Gbk,
    Windows1252,
    Iso88591,
    Undecodable,
}
impl TagTextEncoding {
    fn as_str(self) -> &'static str {
        match self {
            TagTextEncoding::Utf8 => "utf8",
            TagTextEncoding::Gbk => "gbk",
            TagTextEncoding::Windows1252 | TagTextEncoding::Iso88591 => "latin1",
            TagTextEncoding::Undecodable => "unknown",
        }
    }
}

/// How one metadata read identified its tag bytes. Keys in `undecodable_fields`
/// are absent from the returned tags: unknown is reported, never written as a
/// replacement character or a question mark.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TagEncodingEvidence {
    pub schema: &'static str,
    pub read_status: &'static str,
    pub tag_encoding: String,
    pub policy: &'static str,
    pub fields_utf8: u64,
    pub fields_gbk: u64,
    pub fields_windows1252: u64,
    pub fields_iso88591: u64,
    /// `chardetng` candidates seen for the non-UTF-8 fields, in first-seen order.
    pub detected_encodings: Vec<String>,
    pub undecodable_fields: Vec<String>,
}
impl Default for TagEncodingEvidence {
    fn default() -> Self {
        Self {
            schema: "mixtape.tag-encoding-evidence.v1",
            read_status: "completed",
            tag_encoding: "utf-8".into(),
            policy: "non_utf8_tag_bytes_identified_by_codepage_gbk_then_windows1252_then_iso88591;\
undecodable_fields_dropped_and_reported_and_never_written_as_u_fffd",
            fields_utf8: 0,
            fields_gbk: 0,
            fields_windows1252: 0,
            fields_iso88591: 0,
            detected_encodings: Vec::new(),
            undecodable_fields: Vec::new(),
        }
    }
}
impl TagEncodingEvidence {
    fn count(&mut self, encoding: TagTextEncoding) {
        match encoding {
            TagTextEncoding::Utf8 => self.fields_utf8 += 1,
            TagTextEncoding::Gbk => self.fields_gbk += 1,
            TagTextEncoding::Windows1252 => self.fields_windows1252 += 1,
            TagTextEncoding::Iso88591 => self.fields_iso88591 += 1,
            TagTextEncoding::Undecodable => {}
        }
    }
    fn finish(&mut self) {
        let mut kinds: Vec<&'static str> = Vec::new();
        if self.fields_gbk > 0 {
            kinds.push(TagTextEncoding::Gbk.as_str());
        }
        if self.fields_windows1252 > 0 || self.fields_iso88591 > 0 {
            kinds.push("latin1");
        }
        if !self.undecodable_fields.is_empty() {
            kinds.push(TagTextEncoding::Undecodable.as_str());
        }
        if !kinds.is_empty() && self.fields_utf8 > 0 {
            kinds.insert(0, TagTextEncoding::Utf8.as_str());
        }
        self.tag_encoding = match kinds.as_slice() {
            [] => TagTextEncoding::Utf8.as_str().into(),
            [only] => (*only).into(),
            many => format!("mixed({})", many.join("+")),
        };
    }
}

/// Explicit encoding identification for tag bytes that are not valid UTF-8.
///
/// `chardetng` detects a candidate and `encoding_rs` decodes it, but neither is
/// trusted blindly: `decode_without_bom_handling_and_without_replacement` can only
/// return text or nothing, so a byte sequence that does not fit the candidate is
/// reported as unidentified instead of being filled with replacement characters.
/// GBK keeps priority because the tags this path exists for are old Chinese ones.
mod codepage {
    use encoding_rs::{Encoding, GBK, WINDOWS_1252};
    pub(super) fn decode(encoding: &'static Encoding, bytes: &[u8]) -> Option<String> {
        encoding
            .decode_without_bom_handling_and_without_replacement(bytes)
            .map(|text| text.into_owned())
    }
    /// `chardetng`'s candidate for these bytes (its own confidence is not exposed).
    /// This path only runs for bytes that already failed strict UTF-8, so a UTF-8
    /// guess is pointless, and ISO-2022-JP stays banned like a browser would.
    pub(super) fn detect(bytes: &[u8]) -> &'static Encoding {
        let mut detector =
            chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
        detector.feed(bytes, true);
        detector.guess(None, chardetng::Utf8Detection::Deny)
    }
    /// ISO-8859-1 maps every byte, including C0/C1 controls, so the caller checks
    /// the result before accepting it. WHATWG folds "iso-8859-1" into windows-1252,
    /// which is why this identity read is explicit here.
    pub(super) fn latin1(bytes: &[u8]) -> String {
        bytes.iter().map(|b| *b as char).collect()
    }
    pub(super) const GBK_ENCODING: &Encoding = GBK;
    pub(super) const WINDOWS_1252_ENCODING: &Encoding = WINDOWS_1252;
}

/// Encoding names `chardetng` reported for the fields that were not valid UTF-8,
/// in first-seen order. Recorded whether or not the candidate produced the value.
fn remember_detected(evidence: &mut TagEncodingEvidence, name: &str) {
    if !evidence.detected_encodings.iter().any(|n| n == name) {
        evidence.detected_encodings.push(name.to_owned());
    }
}

/// Identifies one field's bytes. `text: None` means no decoding was justified, so the
/// field must stay unknown instead of being written as replacement characters.
struct FieldText {
    text: Option<String>,
    encoding: TagTextEncoding,
    /// `chardetng`'s candidate name; recorded as evidence even when it did not produce
    /// the accepted text.
    detected: Option<&'static str>,
}

/// GBK is tried before the Latin-1 family, but a two-byte Latin sequence such as
/// "Ã©" is also valid GBK byte grammar. A text is only accepted as GBK when it is
/// mostly CJK ideographs, so Latin-1 text keeps its Latin-1 reading.
fn cjk_plausible(text: &str) -> bool {
    let (mut cjk, mut total) = (0usize, 0usize);
    for c in text.chars() {
        if c.is_whitespace() {
            continue;
        }
        total += 1;
        if matches!(c, '\u{3400}'..='\u{9fff}') {
            cjk += 1;
        }
    }
    cjk >= 2 && cjk * 2 >= total
}

/// ISO-8859-1 maps every byte, including C0/C1 controls, so it is only accepted
/// when the result is text a person could have written.
fn latin1_plausible(text: &str) -> bool {
    !text
        .chars()
        .any(|c| (c as u32) < 0x20 && c != '\t' || matches!(c, '\u{80}'..='\u{9f}'))
}

/// Single-byte Western encodings, whose text this pipeline reads as Latin-1. Other
/// candidates `chardetng` may propose (Japanese, Korean, Cyrillic, ...) are recorded
/// as evidence but are not used to decode, because their text is not Latin-1 and the
/// evidence vocabulary has no reading for them yet.
fn western_single_byte(name: &str) -> Option<TagTextEncoding> {
    if name.starts_with("windows-12") {
        Some(TagTextEncoding::Windows1252)
    } else if name.starts_with("iso-8859") {
        Some(TagTextEncoding::Iso88591)
    } else {
        None
    }
}

/// Identifies one field's bytes. `None` means no decoding was justified, so the
/// field must stay unknown instead of being written as replacement characters.
fn decode_field(bytes: &[u8]) -> FieldText {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return FieldText {
            text: Some(text.to_owned()),
            encoding: TagTextEncoding::Utf8,
            detected: None,
        };
    }
    let guessed = codepage::detect(bytes);
    let name = guessed.name();
    let mut accepted: Option<(String, TagTextEncoding)> = None;
    if let Some(text) = codepage::decode(codepage::GBK_ENCODING, bytes) {
        if cjk_plausible(&text) {
            accepted = Some((text, TagTextEncoding::Gbk));
        }
    }
    if accepted.is_none() {
        if let Some(tag) = western_single_byte(name) {
            if let Some(text) = codepage::decode(guessed, bytes) {
                if latin1_plausible(&text) {
                    accepted = Some((text, tag));
                }
            }
        }
    }
    if accepted.is_none() {
        if let Some(text) = codepage::decode(codepage::WINDOWS_1252_ENCODING, bytes) {
            // Windows maps the undefined CP1252 bytes (0x81/0x8d/0x8f/0x90/0x9d) to C1
            // controls instead of failing, so the plausibility check decides here too.
            if latin1_plausible(&text) {
                accepted = Some((text, TagTextEncoding::Windows1252));
            }
        }
    }
    if accepted.is_none() {
        let text = codepage::latin1(bytes);
        if latin1_plausible(&text) {
            accepted = Some((text, TagTextEncoding::Iso88591));
        }
    }
    match accepted {
        Some((text, encoding)) => FieldText {
            text: Some(text),
            encoding,
            detected: Some(name),
        },
        None => FieldText {
            text: None,
            encoding: TagTextEncoding::Undecodable,
            detected: Some(name),
        },
    }
}

fn ascii_key(bytes: &[u8]) -> String {
    bytes
        .iter()
        .filter(|b| b.is_ascii_graphic())
        .map(|b| *b as char)
        .collect()
}

fn lines(data: &[u8]) -> Vec<Vec<u8>> {
    let mut result = Vec::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut escaped = false;
    for &byte in data {
        if escaped {
            pending.push(b'\\');
            pending.push(byte);
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'\n' {
            result.push(std::mem::take(&mut pending));
        } else {
            pending.push(byte);
        }
    }
    if escaped {
        pending.push(b'\\');
    }
    result.push(pending);
    result
}

fn unescape(value: &str) -> String {
    let mut result = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                result.push(if next == 'n' { '\n' } else { next });
            } else {
                result.push(c);
            }
        } else {
            result.push(c);
        }
    }
    result
}

/// Byte-level FFmetadata parser: the same grammar as [`parse`], but non-UTF-8
/// fields are identified per field instead of being lossily replaced.
pub fn parse_bytes(data: &[u8]) -> (Tags, TagEncodingEvidence) {
    let mut tags = Tags::new();
    let mut evidence = TagEncodingEvidence::default();
    for line in lines(data) {
        let mut line: &[u8] = &line;
        while line.last() == Some(&0x0d) {
            line = &line[..line.len() - 1];
        }
        if line.is_empty() || matches!(line[0], b';' | b'#') {
            continue;
        }
        // FFmetadata has global tags followed by stream/chapter sections.
        // Their title/START/END keys are not audio tags: flattening them can
        // replace the song title with a chapter title during a cover rewrite.
        // A real global tag named "end" remains valid above the first section.
        if line[0] == b'[' && line.ends_with(b"]") {
            break;
        }
        let mut escaped = false;
        let mut split = None;
        for (i, &byte) in line.iter().enumerate() {
            if !escaped && byte == b'=' {
                split = Some(i);
                break;
            }
            escaped = !escaped && byte == b'\\';
        }
        if let Some(i) = split.filter(|&i| i > 0) {
            let (raw_key, raw_value) = (&line[..i], &line[i + 1..]);
            let key_field = decode_field(raw_key);
            let key = key_field.text.unwrap_or_else(|| ascii_key(raw_key));
            let key = unescape(&key).to_lowercase();
            let value_field = decode_field(raw_value);
            if let Some(name) = value_field.detected {
                remember_detected(&mut evidence, name);
            }
            match value_field.text {
                Some(value) => {
                    evidence.count(value_field.encoding);
                    tags.insert(key, unescape(&value));
                }
                None => evidence.undecodable_fields.push(key),
            }
        }
    }
    evidence.finish();
    (tags, evidence)
}

/// Never fails on tag bytes: non-UTF-8 fields are decoded or dropped (see
/// [`parse_bytes`]), so callers that only want the tags cannot receive U+FFFD.
pub fn parse(data: &str) -> Tags {
    parse_bytes(data.as_bytes()).0
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn chapters_do_not_replace_song_title_or_create_global_time_tags() {
        let tags = parse(";FFMETADATA1\ntrack=2\nalbum=十万小时\ntitle=电线杆上的鸟\nartist=LÜCY\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=234288\ntitle=ch0\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=234288\nEND=234288\ntitle=ch1\n");
        assert_eq!(tags["title"], "电线杆上的鸟");
        assert_eq!(tags["artist"], "LÜCY");
        assert_eq!(tags["album"], "十万小时");
        assert_eq!(tags["track"], "2");
        for field in ["timebase", "start", "end"] {
            assert!(!tags.contains_key(field));
        }
    }

    #[test]
    fn stream_sections_are_scoped_but_real_global_end_tags_are_preserved() {
        let tags = parse("title=Song\nend=literal custom tag\n[STREAM]\ntitle=Cover\nend=stream value\n");
        assert_eq!(tags["title"], "Song");
        assert_eq!(tags["end"], "literal custom tag");
    }

    #[test]
    fn escaped_section_text_and_key_are_not_section_boundaries() {
        let tags = parse("comment=first\\\n[CHAPTER]\\\nEND\\=42\n\\[custom\\]=value\ntitle=Song\n[CHAPTER]\ntitle=Chapter\n");
        assert_eq!(tags["comment"], "first\n[CHAPTER]\nEND=42");
        assert_eq!(tags["[custom]"], "value");
        assert_eq!(tags["title"], "Song");
    }
}

#[cfg(test)]
mod non_utf8_tag_tests {
    use super::*;

    /// "周杰伦 - 七里香" as GBK: the bytes an old Chinese tool leaves in a frame
    /// whose encoding marker claims UTF-8, and what the pinned FFmpeg hands back
    /// verbatim in `-f ffmetadata` (see the audit reproduction in the report).
    const GBK_TITLE: &[u8] = &[
        0xd6, 0xdc, 0xbd, 0xdc, 0xc2, 0xd7, 0x20, 0x2d, 0x20, 0xc6, 0xdf, 0xc0, 0xef, 0xcf, 0xe3,
    ];
    const GBK_ARTIST: &[u8] = &[0xd6, 0xdc, 0xbd, 0xdc, 0xc2, 0xd7];
    /// Invalid in UTF-8, GBK and CP1252 alike: 0x8d/0x8f/0x90/0x9d are undefined
    /// CP1252 bytes and the trailing 0x9d cannot complete a GBK pair.
    const UNDECODABLE: &[u8] = &[0x81, 0x8d, 0x8f, 0x90, 0x9d];

    fn field(key: &str, value: &[u8]) -> Vec<u8> {
        let mut line = key.as_bytes().to_vec();
        line.push(b'=');
        line.extend_from_slice(value);
        line.push(b'\n');
        line
    }

    fn no_replacement_characters(tags: &Tags) {
        for (key, value) in tags {
            assert!(
                !value.contains('\u{fffd}'),
                "{key} carries a replacement character: {value:?}"
            );
        }
    }

    #[test]
    fn gbk_tag_bytes_decode_instead_of_becoming_replacement_characters() {
        let mut data = field("title", GBK_TITLE);
        data.extend_from_slice(&field("artist", GBK_ARTIST));
        let (tags, evidence) = parse_bytes(&data);
        assert_eq!(tags["title"], "周杰伦 - 七里香");
        assert_eq!(tags["artist"], "周杰伦");
        assert_eq!(evidence.tag_encoding, "gbk");
        assert_eq!(evidence.fields_gbk, 2);
        assert!(evidence.undecodable_fields.is_empty());
        assert!(
            evidence
                .detected_encodings
                .iter()
                .any(|n| n.eq_ignore_ascii_case("gbk") || n.eq_ignore_ascii_case("gb18030")),
            "chardetng must report a GBK-family candidate: {:?}",
            evidence.detected_encodings
        );
        no_replacement_characters(&tags);
        // Negative control: the removed `String::from_utf8_lossy` decode of the same
        // bytes produced replacement characters, and every one of them used to be
        // written back into the converted file.
        assert!(String::from_utf8_lossy(GBK_TITLE).contains('\u{fffd}'));
    }

    #[test]
    fn latin1_tag_bytes_decode_as_latin1_and_never_as_replacement_characters() {
        let mut data = field("title", b"Caf\xe9 del Mar");
        data.extend_from_slice(&field("comment", b"na\xefve"));
        let (tags, evidence) = parse_bytes(&data);
        assert_eq!(tags["title"], "Café del Mar");
        assert_eq!(tags["comment"], "naïve");
        assert_eq!(evidence.tag_encoding, "latin1");
        assert_eq!(evidence.fields_windows1252 + evidence.fields_iso88591, 2);
        no_replacement_characters(&tags);
    }

    #[test]
    fn undecodable_tag_bytes_stay_unknown_and_are_reported() {
        let mut data = field("title", UNDECODABLE);
        data.extend_from_slice(&field("artist", b"ASCII stays"));
        let (tags, evidence) = parse_bytes(&data);
        assert!(
            !tags.contains_key("title"),
            "an undecodable field must stay unknown instead of being guessed"
        );
        assert_eq!(tags["artist"], "ASCII stays");
        assert_eq!(evidence.undecodable_fields, vec!["title".to_string()]);
        assert_eq!(evidence.tag_encoding, "mixed(utf8+unknown)");
        no_replacement_characters(&tags);
    }

    #[test]
    fn one_non_utf8_field_does_not_lose_the_utf8_fields() {
        let mut data = field("title", "夜曲".as_bytes());
        data.extend_from_slice(&field("album", GBK_ARTIST));
        let (tags, evidence) = parse_bytes(&data);
        assert_eq!(tags["title"], "夜曲");
        assert_eq!(tags["album"], "周杰伦");
        assert_eq!(evidence.fields_utf8, 1);
        assert_eq!(evidence.fields_gbk, 1);
        assert_eq!(evidence.tag_encoding, "mixed(utf8+gbk)");
        no_replacement_characters(&tags);
    }

    #[test]
    fn utf8_field_grammar_is_unchanged_by_the_byte_level_parser() {
        let data = b";FFMETADATA1\ntitle=Song\nartist=L\xc3\x9cCY\n[custom]=value\n[CHAPTER]\ntitle=Chapter\n";
        let (tags, evidence) = parse_bytes(data);
        assert_eq!(tags["title"], "Song");
        assert_eq!(tags["artist"], "LÜCY");
        assert_eq!(tags["[custom]"], "value");
        assert_eq!(evidence.tag_encoding, "utf8");
        assert_eq!(evidence.fields_utf8, 3);
    }
}

/// Real-file write-back check: a WAV whose INFO title holds GBK bytes must survive
/// a conversion with the title decoded and without one replacement character in the
/// converted file. Needs a pinned FFmpeg/FFprobe pair; prints a skip otherwise.
#[cfg(test)]
mod non_utf8_write_back_tests {
    use super::*;
    use std::path::PathBuf;

    const GBK_TITLE: &[u8] = &[
        0xd6, 0xdc, 0xbd, 0xdc, 0xc2, 0xd7, 0x20, 0x2d, 0x20, 0xc6, 0xdf, 0xc0, 0xef, 0xcf, 0xe3,
    ];

    /// Locator for the external pinned `ffmpeg.exe`/`ffprobe.exe` pair, using the
    /// same convention as `crates/audio-check-native/tests/support/scan_tools.rs`:
    /// `HUAIDJ_SCAN_TOOLS_DIR` (legacy alias: `HUAIDJ_PINNED_SCAN_TOOLS`), then the
    /// repository-local `tools/scanner` and `tools/scan` directories.
    ///
    /// A tools directory below a reparse point (junction) cannot be used: the
    /// conversion guard rejects every path whose ancestors contain one.
    fn tools() -> Option<PathBuf> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        for name in ["HUAIDJ_SCAN_TOOLS_DIR", "HUAIDJ_PINNED_SCAN_TOOLS"] {
            if let Some(dir) = std::env::var_os(name) {
                candidates.push(PathBuf::from(dir));
            }
        }
        if let Some(root) = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
        {
            candidates.push(root.join("tools").join("scanner"));
            candidates.push(root.join("tools").join("scan"));
        }
        candidates.into_iter().find(|p| {
            p.join("ffmpeg.exe").is_file()
                && p.join("ffprobe.exe").is_file()
                && !below_reparse_point(p)
        })
    }

    /// Tools directory for the calling case, or a loud skip (`None`). Mirrors the
    /// `audio-check-native` support module: the skip names the variable and an
    /// example value, and `HUAIDJ_SCAN_TOOLS_REQUIRED=1` turns a missing directory
    /// into a hard failure instead of a skip.
    fn or_skip(case: &str) -> Option<PathBuf> {
        if let Some(tools) = tools() {
            return Some(tools);
        }
        if std::env::var_os("HUAIDJ_SCAN_TOOLS_REQUIRED").as_deref()
            == Some(std::ffi::OsStr::new("1"))
        {
            panic!(
                "missing pinned scan tools for {case}: set HUAIDJ_SCAN_TOOLS_DIR (or the legacy \
                 HUAIDJ_PINNED_SCAN_TOOLS) to a directory containing ffmpeg.exe and ffprobe.exe; \
                 unset HUAIDJ_SCAN_TOOLS_REQUIRED to allow a skip instead."
            );
        }
        eprintln!(
            "SKIPPED {case}: pinned ffmpeg/ffprobe scan tools not found.\n  \
             Set HUAIDJ_SCAN_TOOLS_DIR to a directory that contains ffmpeg.exe and ffprobe.exe, e.g.\n    \
             cmd.exe:    set \"HUAIDJ_SCAN_TOOLS_DIR=D:\\media-tools\\scan\"\n    \
             PowerShell: $env:HUAIDJ_SCAN_TOOLS_DIR = 'D:\\media-tools\\scan'\n  \
             or place the pair in the repository at tools/scanner or tools/scan.\n  \
             HUAIDJ_PINNED_SCAN_TOOLS is still accepted as an alias; with the tools absent this\n  \
             test skips by design, and HUAIDJ_SCAN_TOOLS_REQUIRED=1 makes it fail instead."
        );
        None
    }

    fn below_reparse_point(path: &Path) -> bool {
        use std::os::windows::fs::MetadataExt;
        path.ancestors().filter(|p| p.exists()).any(|p| {
            std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & 0x400 != 0)
        })
    }

    /// 0.2 s of 44100 Hz mono 16-bit silence plus an optional LIST/INFO/INAM field.
    fn pcm_wav(title: &[u8]) -> Vec<u8> {
        let mut body = b"WAVE".to_vec();
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&16u32.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&44100u32.to_le_bytes());
        body.extend_from_slice(&88200u32.to_le_bytes());
        body.extend_from_slice(&2u16.to_le_bytes());
        body.extend_from_slice(&16u16.to_le_bytes());
        let mut value = title.to_vec();
        value.push(0);
        let mut inam = b"INAM".to_vec();
        inam.extend_from_slice(&(value.len() as u32).to_le_bytes());
        inam.extend_from_slice(&value);
        if value.len() % 2 != 0 {
            inam.push(0);
        }
        let mut list = b"INFO".to_vec();
        list.extend_from_slice(&inam);
        body.extend_from_slice(b"LIST");
        body.extend_from_slice(&(list.len() as u32).to_le_bytes());
        body.extend_from_slice(&list);
        let data = vec![0u8; 4410 * 2];
        body.extend_from_slice(b"data");
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(&data);
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&(body.len() as u32).to_le_bytes());
        wav.extend_from_slice(&body);
        wav
    }

    fn options() -> crate::native::Options {
        crate::native::Options {
            backend: "native_shared".into(),
            preset: crate::Preset::Wav16,
            sample_rate: None,
            cover_policy: "preserve".into(),
            analyze_quality: false,
            device: None,
            key_file: None,
            key_database: None,
        }
    }

    fn convert_and_check(name: &str, info_title: &[u8], expected: &str) {
        let Some(tools) = or_skip(name) else {
            return;
        };
        let root = std::env::temp_dir().join(format!("tag-encoding-{name}-{}", crate::unique_id()));
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join(format!("{name}-source.wav"));
        let bytes = pcm_wav(info_title);
        std::fs::write(&source, &bytes).unwrap();
        let outcome = crate::native::run(
            &source,
            &root.join("out"),
            &tools.join("ffmpeg.exe"),
            &tools.join("ffprobe.exe"),
            &options(),
            None,
        );
        assert_eq!(outcome.status, "success", "{name} conversion: {outcome:?}");
        let metadata = outcome.metadata.as_ref().expect("metadata evidence");
        assert_eq!(metadata["source_raw"]["title"], expected);
        assert!(
            !serde_json::to_string(metadata).unwrap().contains('\u{fffd}'),
            "{name}: replacement character in the evidence"
        );
        assert_eq!(
            metadata["unexpected_loss"],
            serde_json::json!([]),
            "{name}: a decodable title must not be reported as a lost tag"
        );
        let published = outcome.output.as_ref().unwrap()["path"].as_str().unwrap();
        let written = std::fs::read(published).unwrap();
        eprintln!(
            "{name}: status={} source_title={:?} output_title={:?} output_bytes={} \
             output_has_u_fffd={} unexpected_loss={} output={published}",
            outcome.status,
            metadata["source_raw"]["title"],
            metadata["output_raw"]["title"],
            written.len(),
            written.windows(3).any(|w| w == [0xef, 0xbf, 0xbd]),
            metadata["unexpected_loss"],
        );
        assert!(
            !written.windows(3).any(|w| w == [0xef, 0xbf, 0xbd]),
            "{name}: U+FFFD was written into the converted file"
        );
        let want = expected.as_bytes();
        assert!(
            written.windows(want.len()).any(|w| w == want),
            "{name}: the decoded title is missing from the converted file"
        );
        assert_eq!(std::fs::read(&source).unwrap(), bytes, "{name}: source changed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn gbk_wav_info_title_is_written_as_decoded_utf8_without_replacement_characters() {
        convert_and_check("gbk", GBK_TITLE, "周杰伦 - 七里香");
    }

    #[test]
    fn utf8_wav_info_title_is_unchanged() {
        convert_and_check("utf8", "夜曲".as_bytes(), "夜曲");
    }
}
pub fn read(ffmpeg: &Path, source: &Path, strict: bool) -> Result<Tags> {
    Ok(read_with_encoding(ffmpeg, source, strict)?.0)
}
/// Reads FFmetadata tags and reports how every field's bytes were identified.
/// Fields that no known encoding can turn into text stay unknown: they are absent
/// from the returned tags and listed in the evidence, never written as U+FFFD.
/// The AAC front tag reader decodes its own declared encodings and is unchanged.
pub fn read_with_encoding(
    ffmpeg: &Path,
    source: &Path,
    strict: bool,
) -> Result<(Tags, TagEncodingEvidence)> {
    let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-i"]
        .map(Into::into)
        .into();
    args.push(source.as_os_str().into());
    // Vorbis/Opus comments belong to the audio stream, not global metadata.
    // Sniff the container so a misnamed Ogg file keeps its Unicode tags too.
    let mut signature = [0; 4];
    if std::fs::File::open(source)?
        .read_exact(&mut signature)
        .is_ok()
        && signature == *b"OggS"
    {
        args.extend(["-map_metadata", "0:s:a:0"].map(Into::into));
    }
    args.extend(["-f", "ffmetadata", "-"].map(Into::into));
    let result = crate::conversion_execute::capture(ffmpeg, &args)?;
    if !result.success {
        ensure!(
            !strict,
            "NCM 音频标签读取失败：{}",
            String::from_utf8_lossy(&result.stderr).trim()
        );
        let evidence = TagEncodingEvidence {
            read_status: "ffmetadata_read_failed",
            tag_encoding: "unknown".into(),
            ..TagEncodingEvidence::default()
        };
        return Ok((Tags::new(), evidence));
    }
    // Read AAC text natively too: tag-level ID3v2.3 unsynchronisation can make
    // FFmpeg truncate fields while it still reports success.
    // Never decode stdout lossily: FFmpeg hands back the bytes a tag carried, and
    // old tools put GBK or Latin-1 there, so every field is identified explicitly
    // instead of turning into U+FFFD that the writer would copy into the output.
    let (mut tags, evidence) = parse_bytes(&result.stdout);
    if crate::conversion_probe::container(&mut std::fs::File::open(source)?, "")? == "AAC" {
        tags.extend(crate::conversion_aac::read_tags(source)?);
    }
    Ok((tags, evidence))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Inspection {
    pub schema: &'static str,
    pub source_path: std::path::PathBuf,
    pub source_sha256: String,
    pub tags: Tags,
    /// How each tag field's bytes were identified. A field listed as undecodable
    /// is absent from `tags` on purpose: it stays unknown instead of being
    /// written as a replacement character.
    pub tag_encoding: TagEncodingEvidence,
    pub name_input: std::path::PathBuf,
    pub output_name_override: Option<String>,
    pub name: crate::conversion_name::NameDecision,
}
pub fn inspect(ffmpeg: &Path, source: &Path) -> Result<Inspection> {
    inspect_named(ffmpeg, source, source, None)
}
pub fn inspect_named(
    ffmpeg: &Path,
    source: &Path,
    name_input: &Path,
    override_name: Option<&str>,
) -> Result<Inspection> {
    crate::cover_sync::no_links(ffmpeg)?;
    ensure!(ffmpeg.is_file(), "FFmpeg 组件缺失，请完整解压发行包");
    ensure!(source.is_absolute(), "标签源音频需要完整路径");
    let source = source.to_path_buf();
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let _lease = options.open(&source)?;
    let hash = crate::cover_sync::sha256(&source)?;
    let (tags, tag_encoding) = read_with_encoding(ffmpeg, &source, false)?;
    let name = crate::conversion_name::resolve(
        &name_input.to_string_lossy(),
        &source.to_string_lossy(),
        &tags,
        override_name,
    );
    ensure!(
        crate::cover_sync::sha256(&source)? == hash,
        "标签读取期间源音频变化"
    );
    Ok(Inspection {
        schema: "mixtape.audio-metadata.v1",
        source_path: source,
        source_sha256: hash,
        tags,
        tag_encoding,
        name_input: name_input.to_path_buf(),
        output_name_override: override_name.map(Into::into),
        name,
    })
}
