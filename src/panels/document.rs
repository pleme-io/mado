use std::fmt;

use serde::Serialize;
use serde_json::Value;

pub const MAX_BYTES: usize = 64 * 1024;
const TEXT_MAX: usize = 512;
const LINK_MAX: usize = 4096;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[cfg_attr(test, derive(pleme_allvariants_derive::AllVariants))]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Bad,
    Warn,
    Good,
    Info,
    Dim,
    #[default]
    Plain,
}

impl Tone {
    fn read(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some("bad") => Self::Bad,
            Some("warn") => Self::Warn,
            Some("good") => Self::Good,
            Some("info") => Self::Info,
            Some("dim") => Self::Dim,
            _ => Self::Plain,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Line {
    pub glyph: String,
    pub tone: Tone,
    pub text: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Document {
    pub title: String,
    pub tone: Tone,
    #[serde(skip)]
    pub at_ms: Option<u64>,
    #[serde(skip)]
    pub stale_after_ms: Option<u64>,
    pub lines: Vec<Line>,
    pub footer: String,
    #[serde(rename = "dropped_lines")]
    pub dropped: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    TooLarge,
    NotJson,
    NotAnObject,
}

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLarge => "over 64 KiB",
            Self::NotJson => "not JSON",
            Self::NotAnObject => "not a JSON object",
        })
    }
}

impl Document {
    pub fn parse(bytes: &[u8]) -> Result<Self, Unreadable> {
        if bytes.len() > MAX_BYTES {
            return Err(Unreadable::TooLarge);
        }
        let value: Value = serde_json::from_slice(bytes).map_err(|_| Unreadable::NotJson)?;
        let object = value.as_object().ok_or(Unreadable::NotAnObject)?;
        let written = object
            .get("lines")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let lines: Vec<Line> = written.iter().filter_map(Line::read).collect();
        Ok(Self {
            title: text_of(object.get("title")),
            tone: Tone::read(object.get("tone")),
            at_ms: object
                .get("at")
                .and_then(Value::as_str)
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .and_then(|at| u64::try_from(at.timestamp_millis()).ok()),
            stale_after_ms: object
                .get("stale_after_s")
                .and_then(Value::as_f64)
                .filter(|s| s.is_finite() && *s >= 0.0)
                .map(|s| (s * 1000.0) as u64),
            dropped: written.len() - lines.len(),
            lines,
            footer: text_of(object.get("footer")),
        })
    }

    #[must_use]
    pub fn is_blank(&self) -> bool {
        self.lines.is_empty() && self.title.is_empty()
    }
}

impl Line {
    fn read(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let line = Self {
            glyph: glyph_of(&text_of(object.get("glyph"))),
            tone: Tone::read(object.get("tone")),
            text: text_of(object.get("text")),
            detail: text_of(object.get("detail")),
            link: object.get("link").and_then(Value::as_str).and_then(link_of),
        };
        (!line.text.is_empty()).then_some(line)
    }
}

fn text_of(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(clean).unwrap_or_default()
}

const fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{200e}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

#[must_use]
pub fn clean(raw: &str) -> String {
    let kept: String = raw
        .chars()
        .filter_map(|c| match c {
            '\t' | '\n' | '\r' | '\u{2028}' | '\u{2029}' => Some(' '),
            c if c.is_control() || is_unseen(c) => None,
            c => Some(c),
        })
        .take(TEXT_MAX)
        .collect();
    kept.trim().to_owned()
}

fn glyph_of(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let mut grown = out.clone();
        grown.push(c);
        if crate::picker::card::width(&grown) > 2 || c == ' ' {
            break;
        }
        out = grown;
    }
    out
}

fn link_of(raw: &str) -> Option<String> {
    let hostile = raw.len() > LINK_MAX || raw.chars().any(|c| c.is_control() || is_unseen(c));
    let url = (!hostile).then(|| url::Url::parse(raw).ok()).flatten()?;
    match url.scheme() {
        "http" | "https" if url.has_host() => Some(url.into()),
        "file" if url.to_file_path().is_ok() => Some(raw.to_owned()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(json: &str) -> Document {
        Document::parse(json.as_bytes()).expect(json)
    }

    #[test]
    fn the_documented_shape_reads_field_by_field() {
        let d = doc(
            r#"{"title":"builds","tone":"warn","at":"2026-12-31T10:00:00Z",
            "stale_after_s":120,"lines":[{"glyph":"●","tone":"bad","text":"api: tests red",
            "detail":"12m","link":"https://example.com/1"}],"footer":"2 open"}"#,
        );
        assert_eq!(
            d,
            Document {
                title: "builds".into(),
                tone: Tone::Warn,
                at_ms: Some(1_798_711_200_000),
                stale_after_ms: Some(120_000),
                lines: vec![Line {
                    glyph: "●".into(),
                    tone: Tone::Bad,
                    text: "api: tests red".into(),
                    detail: "12m".into(),
                    link: Some("https://example.com/1".into()),
                }],
                footer: "2 open".into(),
                dropped: 0,
            }
        );
    }

    #[test]
    fn every_field_is_optional_and_an_unknown_or_mistyped_one_is_ignored() {
        assert_eq!(doc("{}"), Document::default());
        let mistyped = r#"{"title":5,"tone":[],"at":"yesterday","stale_after_s":-1,
            "lines":"none","footer":null,"theme":"x"}"#;
        assert_eq!(doc(mistyped), Document::default());
    }

    #[test]
    fn what_is_no_document_is_named() {
        let big = [b"{\"title\":\"".as_slice(), &vec![b'a'; MAX_BYTES], b"\"}"].concat();
        let cases: [(&[u8], Unreadable); 6] = [
            (b"", Unreadable::NotJson),
            (b"{\"title\":", Unreadable::NotJson),
            (b"\xff\xfe", Unreadable::NotJson),
            (b"[]", Unreadable::NotAnObject),
            (b"\"builds\"", Unreadable::NotAnObject),
            (&big, Unreadable::TooLarge),
        ];
        for (bytes, why) in cases {
            assert_eq!(Document::parse(bytes), Err(why));
        }
        let mut full = b"{}".to_vec();
        full.resize(MAX_BYTES, b' ');
        assert!(Document::parse(&full).is_ok(), "the cap itself is allowed");
    }

    #[test]
    fn a_bad_line_is_dropped_alone() {
        for bad in [
            "7",
            "null",
            "\"text\"",
            "{}",
            r#"{"text":4}"#,
            r#"{"text":"\u0007"}"#,
        ] {
            let json = [r#"{"lines":[{"text":"a"},"#, bad, r#",{"text":"b"}]}"#].concat();
            let d = doc(&json);
            let texts: Vec<&str> = d.lines.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(texts, ["a", "b"], "{bad}");
            assert_eq!(d.dropped, 1, "{bad}");
        }
    }

    #[test]
    fn tones_read_by_name_and_an_unknown_one_is_plain() {
        for tone in Tone::ALL {
            let name = serde_json::to_value(tone).unwrap();
            assert_eq!(Tone::read(Some(&name)), *tone);
        }
        assert_eq!(Tone::read(Some(&Value::from("loud"))), Tone::Plain);
    }

    #[test]
    fn hostile_text_loses_what_could_steer_the_reader() {
        assert_eq!(clean("a\u{1b}[31mb"), "a[31mb");
        assert_eq!(clean("a\u{202e}b\u{2066}c\u{200f}d"), "abcd");
        assert_eq!(clean("one\ntwo\tthree"), "one two three");
        assert_eq!(clean("\u{feff}\u{e0041}x\u{9b}"), "x");
        assert_eq!(clean("👩\u{200d}💻"), "👩\u{200d}💻");
        assert_eq!(clean(&"y".repeat(9_000)).len(), TEXT_MAX);
    }

    #[test]
    fn a_glyph_is_at_most_two_cells() {
        for (raw, kept) in [
            ("●", "●"),
            ("🔥🔥", "🔥"),
            ("abc", "ab"),
            ("! x", "!"),
            ("", ""),
        ] {
            assert_eq!(glyph_of(raw), kept);
        }
    }

    #[test]
    fn only_web_and_file_links_survive() {
        for (raw, kept) in [
            (
                "https://example.com/a?b=1",
                Some("https://example.com/a?b=1"),
            ),
            ("http://example.com/", Some("http://example.com/")),
            ("file:///tmp/notes.md#L4", Some("file:///tmp/notes.md#L4")),
            ("javascript:alert(1)", None),
            ("ssh://example.com", None),
            ("cursor://file/x", None),
            ("file://elsewhere/tmp/x", None),
            ("/tmp/x", None),
            ("https://", None),
            ("https://example.com/\u{202e}x", None),
            ("https://exa\nmple.com/", None),
            ("", None),
        ] {
            assert_eq!(link_of(raw).as_deref(), kept, "{raw:?}");
        }
        let d = doc(r#"{"lines":[{"text":"a","link":"javascript:x"}]}"#);
        assert_eq!(d.lines.len(), 1, "the line stays without its link");
        assert_eq!(d.lines[0].link, None);
    }
}
