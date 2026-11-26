// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! Pure version and duration comparison: the part that must not let an original,
//! a Live take, a Remix, an Edit and a Remaster be confused for one another.
//! No I/O, no clock, no network: everything here is unit-testable.
use std::collections::BTreeSet;

/// Version-defining vocabulary. `stem` entries match any token that starts with
/// them (`Remastered`, `Remixes`), `word` entries match a whole token only, so
/// `dub` does not fire on `Dubstep` and `live` does not fire on `Deliver`.
const MARKERS: &[(&str, bool)] = &[
    // (name, stem): stem entries match any token starting with them
    ("live", false),
    ("unplugged", false),
    ("remix", true),
    ("rmx", false),
    ("rework", true),
    ("bootleg", true),
    ("mashup", false),
    ("flip", false),
    ("vip", false),
    ("edit", false),
    ("edits", false),
    ("remaster", true),
    ("reissue", false),
    ("instrumental", true),
    ("acapella", false),
    ("a cappella", false),
    ("acoustic", false),
    ("demo", false),
    ("karaoke", false),
    ("reprise", false),
    ("medley", false),
    ("extended", false),
    ("dub", false),
];

/// Lowercase, punctuation-flattened comparison key (same shape as the style
/// classifier's `normalize`, minus the taxonomy-specific rules).
pub fn fold(raw: &str) -> String {
    let mut mapped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        for c in ch.to_lowercase() {
            if ('\u{2010}'..='\u{2015}').contains(&c) {
                mapped.push('-')
            } else if c.is_ascii_alphanumeric() || matches!(c, '&' | '+' | '.' | '/' | '-') {
                mapped.push(c)
            } else {
                mapped.push(' ')
            }
        }
    }
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Every bracketed segment of a title, folded: `(Live Session)`, `[Remastered 2011]`.
pub fn bracketed(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for ch in text.chars() {
        match ch {
            '(' | '[' | '{' => {
                if depth == 0 {
                    current.clear();
                } else {
                    current.push(ch);
                }
                depth += 1;
            }
            ')' | ']' | '}' => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 && !current.trim().is_empty() {
                        out.push(fold(&current));
                    }
                } else {
                    current.push(ch);
                }
            }
            _ => {
                if depth > 0 {
                    current.push(ch)
                }
            }
        }
    }
    out
}

/// Decorations that name the *original* take: they carry no version difference,
/// so they are stripped from the comparison base and are not markers.
const NEUTRAL_TAILS: &[&str] = &["original mix", "original version", "original"];

/// Title with bracketed segments and trailing ` - <clause>` decorations removed.
pub fn base_title(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut depth = 0usize;
    for ch in title.chars() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    let folded = fold(&out);
    // `Artist - Title - Extended Mix` keeps the middle; `Title - Something` loses
    // the tail only when the tail itself carries a version marker.
    if let Some((head, tail)) = folded.rsplit_once(" - ") {
        if !marker_set(tail).is_empty() || NEUTRAL_TAILS.contains(&tail) {
            return head.to_string();
        }
    }
    folded
}

/// Version markers carried by a text (title, disambiguation, album or release).
pub fn marker_set(text: &str) -> BTreeSet<String> {
    let mut haystack = fold(text);
    if haystack.is_empty() {
        return BTreeSet::new();
    }
    for segment in bracketed(text) {
        haystack.push(' ');
        haystack.push_str(&segment);
    }
    let tokens: Vec<&str> = haystack.split_whitespace().collect();
    let mut out = BTreeSet::new();
    for (name, stem) in MARKERS {
        if *stem {
            if tokens.iter().any(|t| t.starts_with(name)) {
                out.insert((*name).to_string());
            }
        } else if name.contains(' ') {
            if haystack.contains(name) {
                out.insert((*name).to_string());
            }
        } else if tokens.contains(name) {
            out.insert((*name).to_string());
        }
    }
    if haystack.contains("radio") && tokens.contains(&"edit") {
        out.insert("edit".into());
    }
    out
}

/// Release-level secondary types that describe the *container*, used only when
/// the container itself implies another take: a live album holds live takes and
/// a DJ-mix holds mixed edits. `Compilation`, `Remix` and `Soundtrack` are
/// deliberately absent -- a remix compilation also carries the original mix, so
/// the container says nothing about one track's version; that verdict comes from
/// the recording title, its disambiguation and the release track title instead.
pub fn secondary_type_marker(kind: &str) -> Option<&'static str> {
    match fold(kind).as_str() {
        "live" => Some("live"),
        "dj-mix" | "dj mix" => Some("dj-mix"),
        "mixtape/street" | "mixtape street" => Some("mixtape"),
        "demo" => Some("demo"),
        "interview" => Some("interview"),
        "audiobook" => Some("audiobook"),
        "audio drama" => Some("audio drama"),
        "spokenword" => Some("spoken word"),
        _ => None,
    }
}

/// Duration tolerance: the larger of two seconds and 1.5 % of the file length.
/// Two seconds absorbs re-encode/round-trip padding; 1.5 % scales for long sets.
pub fn tolerance_ms(file_ms: i64) -> i64 {
    let scaled = (file_ms as f64 * 0.015).round() as i64;
    scaled.max(2_000)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurationVerdict {
    WithinTolerance,
    OutsideTolerance,
    UnknownLength,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionVerdict {
    SameVersion,
    DifferentVersion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleMatch {
    Exact,
    Base,
    None,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Comparison {
    pub title_match: TitleMatch,
    pub artist_match: bool,
    pub file_ms: i64,
    pub candidate_ms: Option<i64>,
    pub delta_ms: Option<i64>,
    pub tolerance_ms: i64,
    pub duration_verdict: DurationVerdict,
    pub version_verdict: VersionVerdict,
    pub file_markers: Vec<String>,
    pub candidate_markers: Vec<String>,
    pub only_in_candidate: Vec<String>,
    pub only_in_file: Vec<String>,
}

/// Artist tokens: folded, then split on whitespace and on the separators that
/// survive folding (`/`, `,`, `&`, `+`). Real credits arrive as
/// `LONOWN / riserayss`, `doctor jeep,Sim` or `温蒂漫步/CINEMAPHONIC`; the artist
/// MusicBrainz credits is only one of those names.
fn artist_tokens(raw: &str) -> Vec<String> {
    fold(raw).split(|c: char| c.is_whitespace() || matches!(c, '/' | ',' | '&' | '+')).filter(|token| !token.is_empty()).map(str::to_string).collect()
}

/// Artist agreement at **word** level: equal token sequences, or one sequence
/// appearing contiguously inside the other. That covers the real library shapes
/// (`doctor jeep,Sim` vs `doctor jeep`, `ARTISOMA / MUADEEP` vs `ARTISOMA`,
/// `Batu (4)` vs `Batu`) without letting mid-word noise match (`cat` vs
/// `concatenate`). Deliberately lenient: the MusicBrainz query already ANDs the
/// artist phrase, so this step only confirms a candidate MusicBrainz returned.
pub fn artists_match(file_artist: &str, candidate_artist: &str) -> bool {
    let a = artist_tokens(file_artist);
    let b = artist_tokens(candidate_artist);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    long.windows(short.len()).any(|window| window == short.as_slice())
}

/// Title agreement: exact folded equality, base-title equality, or containment
/// of the base titles (guards against `Title - Live at X` style decorations).
pub fn titles_match(file_title: &str, candidate_title: &str) -> TitleMatch {
    let (f, c) = (fold(file_title), fold(candidate_title));
    if f.is_empty() || c.is_empty() {
        return TitleMatch::None;
    }
    if f == c {
        return TitleMatch::Exact;
    }
    let (fb, cb) = (base_title(file_title), base_title(candidate_title));
    if fb == cb {
        return TitleMatch::Base;
    }
    if !fb.is_empty() && !cb.is_empty() && (fb.contains(&cb) || cb.contains(&fb)) {
        return TitleMatch::Base;
    }
    TitleMatch::None
}

/// The comparison used by the collector for one MusicBrainz candidate. The
/// file-side markers come from the file's own title/album text, the candidate
/// markers from its MB title, disambiguation and release-group type.
pub fn compare(file_title: &str, file_artist: &str, file_album: Option<&str>, file_ms: i64, cand_title: &str, cand_artist: &str, cand_ms: Option<i64>, cand_extra: &[&str]) -> Comparison {
    let mut file_markers = marker_set(file_title);
    if let Some(album) = file_album {
        file_markers.extend(marker_set(album));
    }
    let mut candidate_markers = marker_set(cand_title);
    for extra in cand_extra {
        candidate_markers.extend(marker_set(extra));
    }
    let title_match = titles_match(file_title, cand_title);
    let artist_match = artists_match(file_artist, cand_artist);
    let tolerance = tolerance_ms(file_ms);
    let (delta, duration_verdict) = match cand_ms {
        Some(ms) => {
            let delta = ms - file_ms;
            (Some(delta), if delta.abs() <= tolerance { DurationVerdict::WithinTolerance } else { DurationVerdict::OutsideTolerance })
        }
        None => (None, DurationVerdict::UnknownLength),
    };
    // Version equality is the *reason* two entities are the same take. Markers
    // of the release container (album title) count for both sides equally, so a
    // file stored inside "(Live at X)" folder is not flagged against a live
    // recording that simply lacks the suffix in its own title.
    let only_in_candidate: Vec<String> = candidate_markers.difference(&file_markers).cloned().collect();
    let only_in_file: Vec<String> = file_markers.difference(&candidate_markers).cloned().collect();
    let version_verdict = if only_in_candidate.is_empty() && only_in_file.is_empty() { VersionVerdict::SameVersion } else { VersionVerdict::DifferentVersion };
    Comparison { title_match, artist_match, file_ms, candidate_ms: cand_ms, delta_ms: delta, tolerance_ms: tolerance, duration_verdict, version_verdict, file_markers: file_markers.into_iter().collect(), candidate_markers: candidate_markers.into_iter().collect(), only_in_candidate, only_in_file }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn markers_are_word_level_and_stem_aware() {
        assert_eq!(marker_set("Strobe (Live Session)").into_iter().collect::<Vec<_>>(), vec!["live"]);
        assert_eq!(marker_set("Calibre (Jasmín Remix)").into_iter().collect::<Vec<_>>(), vec!["remix"]);
        assert_eq!(marker_set("Track [Remastered 2011]").into_iter().collect::<Vec<_>>(), vec!["remaster"]);
        assert_eq!(marker_set("Big Tune (Extended Mix)").into_iter().collect::<Vec<_>>(), vec!["extended"]);
        assert_eq!(marker_set("Dubstep Anthem").into_iter().collect::<Vec<_>>(), Vec::<String>::new());
        assert_eq!(marker_set("Deliverance").into_iter().collect::<Vec<_>>(), Vec::<String>::new());
        assert_eq!(marker_set("Tune (Radio Edit)").into_iter().collect::<Vec<_>>(), vec!["edit"]);
        assert!(marker_set("V.I.P. Mix").is_empty());
        assert_eq!(marker_set("Tune (VIP)").into_iter().collect::<Vec<_>>(), vec!["vip"]);
        assert!(marker_set("").is_empty());
    }
    #[test]
    fn base_title_strips_brackets_and_version_tails_only() {
        assert_eq!(base_title("Strobe (Live Session)"), "strobe");
        assert_eq!(base_title("Beatrice M. - Calibre (Jasmín Remix)"), "beatrice m. - calibre");
        assert_eq!(base_title("Oil Drum (ft. SIM)"), "oil drum");
        // a decorated tail that carries no version marker stays part of the name
        assert_eq!(base_title("Track - Original Mix"), "track");
        assert_eq!(base_title("Track - Part Two"), "track - part two");
    }
    #[test]
    fn titles_and_artists_match_without_confusing_versions() {
        assert_eq!(titles_match("Strobe", "Strobe"), TitleMatch::Exact);
        assert_eq!(titles_match("Strobe", "Strobe (Live Session)"), TitleMatch::Base);
        assert_eq!(titles_match("Clump", "Meridian"), TitleMatch::None);
        assert!(artists_match("Batu", "Batu"));
        assert!(artists_match("doctor jeep,Sim", "doctor jeep"));
        assert!(artists_match("Batu (4)", "Batu"));
        assert!(artists_match("ARTISOMA / MUADEEP", "ARTISOMA"));
        assert!(artists_match("LONOWN/riserayss", "LONOWN"));
        assert!(artists_match("温蒂漫步/CINEMAPHONIC", "CINEMAPHONIC"));
        // word-level containment is intentional (featured artists, suffixes);
        // mid-word noise is refused.
        assert!(artists_match("Batu", "Batu Flu"), "candidate carries extra words");
        assert!(!artists_match("Batu", "Batuhan"));
        assert!(!artists_match("cat", "concatenate"));
        assert!(!artists_match("", "Batu"));
        // Known limitation, measured on real data: MusicBrainz credits the
        // traditional form `溫蒂漫步` while the library tag is the simplified
        // `温蒂漫步`. Without a CJK variant table the two do not match and the
        // track honestly ends up `not_found` instead of attaching a wrong release.
        assert!(!artists_match("温蒂漫步/CINEMAPHONIC", "溫蒂漫步"));
    }
    #[test]
    fn duration_tolerance_is_two_seconds_or_one_and_a_half_percent() {
        assert_eq!(tolerance_ms(233_698), 3_505);
        assert_eq!(tolerance_ms(60_000), 2_000);
        assert_eq!(tolerance_ms(600_000), 9_000);
        let under = compare("Clump", "Batu", None, 285_800, "Clump", "Batu", Some(285_800), &[]);
        assert_eq!(under.duration_verdict, DurationVerdict::WithinTolerance);
        assert_eq!(under.delta_ms, Some(0));
        let boundary = tolerance_ms(285_800);
        assert_eq!(boundary, 4_287, "1.5% of 285.8 s wins over the 2 s floor");
        let edge = compare("Clump", "Batu", None, 285_800, "Clump", "Batu", Some(285_800 + boundary), &[]);
        assert_eq!(edge.duration_verdict, DurationVerdict::WithinTolerance, "tolerance boundary is inclusive");
        let past = compare("Clump", "Batu", None, 285_800, "Clump", "Batu", Some(285_800 + boundary + 1), &[]);
        assert_eq!(past.duration_verdict, DurationVerdict::OutsideTolerance);
        let negative = compare("Clump", "Batu", None, 285_800, "Clump", "Batu", Some(285_800 - boundary - 1), &[]);
        assert_eq!(negative.duration_verdict, DurationVerdict::OutsideTolerance);
        assert_eq!(negative.delta_ms, Some(-boundary - 1));
        let unknown = compare("Clump", "Batu", None, 285_800, "Clump", "Batu", None, &[]);
        assert_eq!(unknown.duration_verdict, DurationVerdict::UnknownLength);
        assert_eq!(unknown.delta_ms, None);
    }
    #[test]
    fn live_remix_edit_remaster_are_not_the_same_version() {
        let original = compare("Strobe", "deadmau5", Some("for lack of a better name"), 634_467, "Strobe", "deadmau5", Some(634_467), &[]);
        assert_eq!(original.version_verdict, VersionVerdict::SameVersion);
        let live = compare("Strobe", "deadmau5", None, 634_467, "Strobe", "deadmau5", Some(809_000), &["Live"]);
        assert_eq!(live.version_verdict, VersionVerdict::DifferentVersion);
        assert!(live.only_in_candidate.contains(&"live".to_string()));
        let remix = compare("Calibre", "Beatrice M.", None, 300_000, "Calibre (Jasmín Remix)", "Beatrice M.", Some(300_000), &[]);
        assert_eq!(remix.version_verdict, VersionVerdict::DifferentVersion);
        let file_side = compare("Calibre (Extended Mix)", "Beatrice M.", None, 300_000, "Calibre", "Beatrice M.", Some(300_000), &[]);
        assert_eq!(file_side.version_verdict, VersionVerdict::DifferentVersion);
        assert!(file_side.only_in_file.contains(&"extended".to_string()));
        let remaster = compare("Track", "X", None, 200_000, "Track", "X", Some(200_000), &["Remastered 2011"]);
        assert_eq!(remaster.version_verdict, VersionVerdict::DifferentVersion);
        // Real case: `Deft - Grip (Instrumental)` from the album `RMXS-2
        // (Instrumentals)`. The release is a remix compilation (a container), the
        // track really is the instrumental the file says it is, and the lengths
        // agree: same version. Container wording alone must not fake a mismatch.
        let container = compare("Grip (Instrumental)", "Deft", Some("RMXS-2 (Instrumentals)"), 187_205, "Grip", "Deft", Some(187_182), &["RMXS-2 (instrumentals)", "Grip"]);
        assert_eq!(container.version_verdict, VersionVerdict::SameVersion);
        assert_eq!(container.duration_verdict, DurationVerdict::WithinTolerance);
    }
    #[test]
    fn compilation_container_is_not_a_version_marker_but_live_is() {
        assert_eq!(secondary_type_marker("Live"), Some("live"));
        assert_eq!(secondary_type_marker("DJ-mix"), Some("dj-mix"));
        // Container types never decide a single track's version.
        assert_eq!(secondary_type_marker("Remix"), None);
        assert_eq!(secondary_type_marker("Compilation"), None);
        assert_eq!(secondary_type_marker("Soundtrack"), None);
        assert_eq!(secondary_type_marker("Album"), None);
    }
}
