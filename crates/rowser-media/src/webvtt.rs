//! The WebVTT caption parser v0 — the first pure layer of the captions
//! floor (plan §1 media floor's "captions" item; features.md M2's
//! `<track>`/WebVTT at the parse layer, pure layer first per the
//! D96–D100 layering precedent + the D168 decoder-leg shape).
//!
//! The parser is synchronous, offline, and zero-dependency: it takes the
//! WebVTT resource bytes and produces the cue list (timing + raw text +
//! the optional identifier). The NOTE/STYLE/REGION block vocabulary is
//! recognized and skipped; the cue text rides raw (the inline markup +
//! the cue settings + the region wiring ride the recorded refinements —
//! the renderer leg decides the display shape). Resource loading (the
//! `<track>` element surface + the host fetch) rides the later captions
//! legs.
//!
//! # Examples
//!
//! ```
//! use rowser_media::webvtt::WebVtt;
//!
//! let vtt = WebVtt::parse(b"WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHello captions\n")
//!     .expect("valid vtt");
//! assert_eq!(vtt.cue_count(), 1);
//! assert_eq!(vtt.cues()[0].text, "Hello captions");
//! ```

/// Fail-closed parse errors for the WebVTT parser (the D56/D57
/// fail-closed discipline — a malformed resource never parses into a
/// partial cue list).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebVttError {
    /// The input carries no content at all (empty or whitespace-only —
    /// after the BOM strip).
    Empty,
    /// The input is not valid UTF-8 (WebVTT is a text format).
    InvalidUtf8,
    /// A cue block carries no timing line (no whitespace-surrounded
    /// `-->` token in its first two lines).
    MissingTiming,
    /// A timing line's start/end timestamp is malformed (non-numeric,
    /// out-of-range, or missing).
    InvalidTimestamp,
    /// A cue's end time precedes its start time (the fail-closed
    /// posture — the browser's clamp shape rides the recorded
    /// refinement).
    InvertedRange,
}

impl std::fmt::Display for WebVttError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("the WebVTT resource is empty"),
            Self::InvalidUtf8 => f.write_str("the WebVTT resource is not valid UTF-8"),
            Self::MissingTiming => f.write_str("the WebVTT cue carries no timing line"),
            Self::InvalidTimestamp => f.write_str("the WebVTT timing line is malformed"),
            Self::InvertedRange => f.write_str("the WebVTT cue's end precedes its start"),
        }
    }
}

impl std::error::Error for WebVttError {}

/// A parsed WebVTT cue: the timing (seconds) + the raw text payload +
/// the optional identifier line.
///
/// The text rides raw — the inline markup (`<b>`/`<i>`/`<v>`/timestamp
/// tags) is not parsed in v0 (the renderer leg decides the display
/// shape — recorded refinement).
#[derive(Clone, Debug, PartialEq)]
pub struct WebVttCue {
    /// The optional identifier line above the timing line.
    pub id: Option<String>,
    /// The cue start time in seconds.
    pub start: f64,
    /// The cue end time in seconds.
    pub end: f64,
    /// The cue text payload — the lines after the timing line, joined
    /// with `\n` (the CRLF normalization rides; per-line trimming does
    /// not — recorded refinement).
    pub text: String,
}

/// A parsed WebVTT resource: the cue list in file order.
///
/// Constructed only via [`WebVtt::parse`] (the fail-closed gate — the
/// invariants the accessors rely on hold by construction).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WebVtt {
    cues: Vec<WebVttCue>,
}

impl WebVtt {
    /// Parses a WebVTT resource from its bytes — the fail-closed gate:
    /// the UTF-8 decode, the BOM strip, the CRLF normalization, the
    /// optional `WEBVTT` header (the lenient shape — a missing header
    /// rides the browser posture, recorded), and the block walk (the
    /// NOTE/STYLE/REGION vocabulary skips; the cue blocks carry the
    /// timing gate). The cue settings ride unapplied (recorded).
    pub fn parse(bytes: &[u8]) -> Result<Self, WebVttError> {
        let text = std::str::from_utf8(bytes).map_err(|_| WebVttError::InvalidUtf8)?;
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.trim().is_empty() {
            return Err(WebVttError::Empty);
        }
        let lines: Vec<&str> = normalized.lines().collect();

        // The optional header: the first non-blank line, when it is
        // `WEBVTT` exactly or `WEBVTT` + whitespace + a description.
        let mut start = 0;
        while start < lines.len() && lines[start].trim().is_empty() {
            start += 1;
        }
        if start < lines.len() && is_header_line(lines[start]) {
            start += 1;
        }

        // The block walk: blank lines separate blocks; each block is a
        // run of non-blank lines.
        let mut cues = Vec::new();
        let mut block: Vec<&str> = Vec::new();
        for &line in &lines[start..] {
            if line.trim().is_empty() {
                if let Some(cue) = parse_block(&block)? {
                    cues.push(cue);
                }
                block.clear();
            } else {
                block.push(line);
            }
        }
        if let Some(cue) = parse_block(&block)? {
            cues.push(cue);
        }
        Ok(Self { cues })
    }

    /// The cue list in file order.
    pub fn cues(&self) -> &[WebVttCue] {
        &self.cues
    }

    /// The number of cues in the resource.
    pub fn cue_count(&self) -> usize {
        self.cues.len()
    }
}

/// Whether a line is the WebVTT header: `WEBVTT` exactly, or `WEBVTT`
/// followed by whitespace (the header-description shape — the
/// description rides unapplied in v0).
fn is_header_line(line: &str) -> bool {
    if line == "WEBVTT" {
        return true;
    }
    match line.as_bytes().get(6) {
        Some(&b) => b.is_ascii_whitespace() && line.starts_with("WEBVTT"),
        None => false,
    }
}

/// Parses one block: `None` for the NOTE/STYLE/REGION vocabulary (the
/// v0 skip — the block's content never becomes a cue), `Some(cue)` for
/// a cue block, an error for a malformed block.
fn parse_block(block: &[&str]) -> Result<Option<WebVttCue>, WebVttError> {
    let Some(&first) = block.first() else {
        return Ok(None);
    };
    // The block vocabulary: the first word of the first line.
    let first_word = first.split_whitespace().next().unwrap_or("");
    if matches!(first_word, "NOTE" | "STYLE" | "REGION") {
        return Ok(None);
    }
    // The timing line: the first line, or the second (the first rides
    // as the cue identifier — the spec shape).
    let (timing_idx, id) = if has_arrow_token(first) {
        (0, None)
    } else if block.len() > 1 && has_arrow_token(block[1]) {
        (1, Some(first.to_string()))
    } else {
        return Err(WebVttError::MissingTiming);
    };
    let tokens: Vec<&str> = block[timing_idx].split_whitespace().collect();
    let Some(arrow_pos) = tokens.iter().position(|t| *t == "-->") else {
        return Err(WebVttError::MissingTiming);
    };
    if arrow_pos == 0 || arrow_pos + 1 >= tokens.len() {
        return Err(WebVttError::InvalidTimestamp);
    }
    let start = parse_timestamp(tokens[arrow_pos - 1]).ok_or(WebVttError::InvalidTimestamp)?;
    let end = parse_timestamp(tokens[arrow_pos + 1]).ok_or(WebVttError::InvalidTimestamp)?;
    if end < start {
        return Err(WebVttError::InvertedRange);
    }
    let text = block[timing_idx + 1..].join("\n");
    Ok(Some(WebVttCue {
        id,
        start,
        end,
        text,
    }))
}

/// Whether a line carries `-->` as a whitespace-separated token (the
/// spec grammar surrounds the arrow with whitespace — an embedded
/// arrow like `00:00:00.000-->00:00:02.000` is not a timing line).
fn has_arrow_token(line: &str) -> bool {
    line.split_whitespace().any(|t| t == "-->")
}

/// Parses a WebVTT timestamp token (`[hh:]mm:ss[.fraction]`) into
/// seconds — the fail-closed shape: numeric parts only, minutes and
/// seconds confined to `< 60`, the fraction (when present) digits
/// only.
fn parse_timestamp(token: &str) -> Option<f64> {
    let parts: Vec<&str> = token.split(':').collect();
    let (hours, minutes, seconds) = match parts.len() {
        2 => ("0", parts[0], parts[1]),
        3 => (parts[0], parts[1], parts[2]),
        _ => return None,
    };
    let hours = parse_uint(hours)?;
    let minutes = parse_uint(minutes)?;
    if minutes >= 60 {
        return None;
    }
    let (secs_digits, fraction) = match seconds.split_once('.') {
        Some((digits, frac)) => (digits, Some(frac)),
        None => (seconds, None),
    };
    let seconds = parse_uint(secs_digits)?;
    if seconds >= 60 {
        return None;
    }
    let mut total = hours as f64 * 3600.0 + minutes as f64 * 60.0 + seconds as f64;
    if let Some(frac) = fraction {
        if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        // The digit-walk accumulation keeps the shape overflow-free for
        // any fraction length (the `10^len` power shape would not).
        let mut value = 0.0;
        let mut scale = 1.0;
        for byte in frac.bytes() {
            value = value * 10.0 + f64::from(byte - b'0');
            scale *= 10.0;
        }
        total += value / scale;
    }
    Some(total)
}

/// Parses an all-ASCII-digit token into a `u64` (the overflow shape
/// fails closed — the parse gate confines the timestamp ranges).
fn parse_uint(token: &str) -> Option<u64> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    token.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::{WebVtt, WebVttError};

    /// A minimal valid WebVTT file: the header + one cue.
    fn minimal_vtt() -> Vec<u8> {
        b"WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHello captions\n".to_vec()
    }

    #[test]
    fn should_parse_a_simple_cue_with_header() {
        let vtt = WebVtt::parse(&minimal_vtt()).expect("valid vtt");
        assert_eq!(vtt.cue_count(), 1);
        let cue = &vtt.cues()[0];
        assert_eq!(cue.id, None);
        assert_eq!(cue.start, 0.0);
        assert_eq!(cue.end, 2.0);
        assert_eq!(cue.text, "Hello captions");
    }

    #[test]
    fn should_parse_timestamps_with_and_without_hours() {
        // The two-part form (mm:ss.mmm) — hours optional per the spec.
        let vtt = WebVtt::parse(b"WEBVTT\n\n01:02.500 --> 01:04.000\ntext\n").expect("valid vtt");
        let cue = &vtt.cues()[0];
        assert_eq!(cue.start, 62.5);
        assert_eq!(cue.end, 64.0);
        // The three-part form (hh:mm:ss.mmm).
        let vtt =
            WebVtt::parse(b"WEBVTT\n\n00:01:30.000 --> 00:01:32.000\ntext\n").expect("valid vtt");
        let cue = &vtt.cues()[0];
        assert_eq!(cue.start, 90.0);
        assert_eq!(cue.end, 92.0);
    }

    #[test]
    fn should_accept_timestamps_without_milliseconds() {
        let vtt = WebVtt::parse(b"WEBVTT\n\n00:01 --> 00:03\ntext\n").expect("valid vtt");
        let cue = &vtt.cues()[0];
        assert_eq!(cue.start, 1.0);
        assert_eq!(cue.end, 3.0);
    }

    #[test]
    fn should_strip_a_leading_bom() {
        let mut bytes = b"\xEF\xBB\xBF".to_vec();
        bytes.extend_from_slice(&minimal_vtt());
        let vtt = WebVtt::parse(&bytes).expect("valid vtt");
        assert_eq!(vtt.cue_count(), 1);
        assert_eq!(vtt.cues()[0].text, "Hello captions");
    }

    #[test]
    fn should_normalize_crlf_line_endings() {
        let vtt = WebVtt::parse(
            b"WEBVTT\r\n\r\n00:00:00.000 --> 00:00:02.000\r\nline one\r\nline two\r\n",
        )
        .expect("valid vtt");
        assert_eq!(vtt.cues()[0].text, "line one\nline two");
    }

    #[test]
    fn should_treat_a_missing_header_as_lenient() {
        // The browser shape: a file without the WEBVTT header still
        // parses (the recorded lenient posture).
        let vtt = WebVtt::parse(b"00:00:00.000 --> 00:00:02.000\nHello\n").expect("valid vtt");
        assert_eq!(vtt.cue_count(), 1);
        assert_eq!(vtt.cues()[0].text, "Hello");
    }

    #[test]
    fn should_skip_note_blocks() {
        let vtt = WebVtt::parse(
            b"WEBVTT\n\nNOTE this is a comment\nwith lines\n\n00:00:00.000 --> 00:00:01.000\ncue\n",
        )
        .expect("valid vtt");
        assert_eq!(vtt.cue_count(), 1);
        assert_eq!(vtt.cues()[0].text, "cue");
    }

    #[test]
    fn should_skip_style_and_region_blocks() {
        let vtt = WebVtt::parse(
            b"WEBVTT\n\nSTYLE\n::cue { color: white }\n\nREGION\nid: x\n\n00:00:00.000 --> 00:00:01.000\ncue\n",
        )
        .expect("valid vtt");
        assert_eq!(vtt.cue_count(), 1);
        assert_eq!(vtt.cues()[0].text, "cue");
    }

    #[test]
    fn should_capture_a_cue_identifier() {
        let vtt = WebVtt::parse(b"WEBVTT\n\nintro\n00:00:00.000 --> 00:00:01.000\ncue\n")
            .expect("valid vtt");
        let cue = &vtt.cues()[0];
        assert_eq!(cue.id.as_deref(), Some("intro"));
        assert_eq!(cue.text, "cue");
    }

    #[test]
    fn should_ignore_cue_settings() {
        // The settings tokens after the end time ride unapplied (v0).
        let vtt = WebVtt::parse(
            b"WEBVTT\n\n00:00:00.000 --> 00:00:05.000 line:0 position:50% align:middle\ncue\n",
        )
        .expect("valid vtt");
        let cue = &vtt.cues()[0];
        assert_eq!(cue.start, 0.0);
        assert_eq!(cue.end, 5.0);
        assert_eq!(cue.text, "cue");
    }

    #[test]
    fn should_join_payload_lines_with_newlines() {
        let vtt = WebVtt::parse(
            b"WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nline one\nline two\nline three\n",
        )
        .expect("valid vtt");
        assert_eq!(vtt.cues()[0].text, "line one\nline two\nline three");
    }

    #[test]
    fn should_keep_inline_markup_verbatim() {
        // The v0 surface is raw text: the inline tags ride as given (the
        // renderer leg decides the display shape).
        let vtt =
            WebVtt::parse(b"WEBVTT\n\n00:00:00.000 --> 00:00:02.000\n<b>bold</b> and <v Agent>\n")
                .expect("valid vtt");
        assert_eq!(vtt.cues()[0].text, "<b>bold</b> and <v Agent>");
    }

    #[test]
    fn should_accept_a_header_with_trailing_description() {
        let vtt =
            WebVtt::parse(b"WEBVTT - My captions file\n\n00:00:00.000 --> 00:00:01.000\ncue\n")
                .expect("valid vtt");
        assert_eq!(vtt.cue_count(), 1);
    }

    #[test]
    fn should_parse_a_cue_without_trailing_newline() {
        let vtt = WebVtt::parse(b"WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nlast line")
            .expect("valid vtt");
        assert_eq!(vtt.cues()[0].text, "last line");
    }

    #[test]
    fn should_allow_a_header_only_file() {
        // A valid file with zero cues (the spec shape — not an error).
        let vtt = WebVtt::parse(b"WEBVTT\n").expect("valid vtt");
        assert_eq!(vtt.cue_count(), 0);
        assert!(vtt.cues().is_empty());
    }

    #[test]
    fn should_reject_empty_input() {
        assert_eq!(WebVtt::parse(b"").unwrap_err(), WebVttError::Empty);
        assert_eq!(WebVtt::parse(b"\n\n   \n").unwrap_err(), WebVttError::Empty);
        assert_eq!(
            WebVtt::parse(b"\xEF\xBB\xBF").unwrap_err(),
            WebVttError::Empty
        );
    }

    #[test]
    fn should_reject_invalid_utf8() {
        assert_eq!(
            WebVtt::parse(b"WEBVTT\n\n\xFF\xFE not utf8").unwrap_err(),
            WebVttError::InvalidUtf8
        );
    }

    #[test]
    fn should_reject_a_block_without_a_timing_line() {
        // An identifier + payload but no `-->` line.
        assert_eq!(
            WebVtt::parse(b"WEBVTT\n\njust some text\nmore text\n").unwrap_err(),
            WebVttError::MissingTiming
        );
    }

    #[test]
    fn should_reject_an_unspaced_arrow() {
        // The arrow must be a whitespace-surrounded token (the spec
        // grammar) — `00:00:00.000-->00:00:02.000` is not a timing line.
        assert_eq!(
            WebVtt::parse(b"WEBVTT\n\n00:00:00.000-->00:00:02.000\ncue\n").unwrap_err(),
            WebVttError::MissingTiming
        );
    }

    #[test]
    fn should_reject_a_malformed_timestamp() {
        // Non-numeric start.
        assert_eq!(
            WebVtt::parse(b"WEBVTT\n\nabc --> 00:00:05.000\ncue\n").unwrap_err(),
            WebVttError::InvalidTimestamp
        );
        // Minutes out of range (>= 60).
        assert_eq!(
            WebVtt::parse(b"WEBVTT\n\n00:75.000 --> 00:80.000\ncue\n").unwrap_err(),
            WebVttError::InvalidTimestamp
        );
        // Seconds out of range (>= 60).
        assert_eq!(
            WebVtt::parse(b"WEBVTT\n\n00:00:99 --> 00:01:00\ncue\n").unwrap_err(),
            WebVttError::InvalidTimestamp
        );
        // A missing end token.
        assert_eq!(
            WebVtt::parse(b"WEBVTT\n\n00:00:00.000 -->\ncue\n").unwrap_err(),
            WebVttError::InvalidTimestamp
        );
        // An empty fraction after the dot.
        assert_eq!(
            WebVtt::parse(b"WEBVTT\n\n00:00:00. --> 00:00:02.000\ncue\n").unwrap_err(),
            WebVttError::InvalidTimestamp
        );
    }

    #[test]
    fn should_reject_an_inverted_range() {
        // The end time precedes the start time (the fail-closed posture —
        // the browser's clamp shape rides the recorded refinement).
        assert_eq!(
            WebVtt::parse(b"WEBVTT\n\n00:00:05.000 --> 00:00:02.000\ncue\n").unwrap_err(),
            WebVttError::InvertedRange
        );
    }

    #[test]
    fn should_report_cue_count_and_order() {
        let vtt = WebVtt::parse(
            b"WEBVTT\n\n\
              one\n00:00:00.000 --> 00:00:01.000\nfirst\n\n\
              two\n00:00:01.000 --> 00:00:02.000\nsecond\n\n\
              three\n00:00:02.000 --> 00:00:03.000\nthird\n",
        )
        .expect("valid vtt");
        assert_eq!(vtt.cue_count(), 3);
        let texts: Vec<&str> = vtt.cues().iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["first", "second", "third"]);
        let ids: Vec<Option<&str>> = vtt.cues().iter().map(|c| c.id.as_deref()).collect();
        assert_eq!(ids, vec![Some("one"), Some("two"), Some("three")]);
    }
}
