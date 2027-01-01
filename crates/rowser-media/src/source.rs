//! The media resource source seam v0 — the pure resource-classification
//! layer of the Phase 5 decoder/output leg (the D168 recorded remainder's
//! first seat: resource loading, fetch/file).
//!
//! A media element's `src` is a URL reference, not yet a resource. This
//! module classifies that reference and decodes the one inline resource
//! shape the browser floor needs immediately — the `data:` URL — into the
//! bytes the decoder legs consume. Absolute `http:`/`https:`/`file:` and
//! relative references ride verbatim: their fetch/resolve shape depends on
//! the document base URL and the host's network stack, so the engine-side
//! loader owns them in a later leg.
//!
//! The data-url decoder follows the RFC 2397 shape
//! `data:[<mediatype>][;base64],<data>`: the mediatype is kept verbatim
//! (an absent mediatype stays `None` — the consumer applies the default),
//! `;base64` selects the from-scratch standard-alphabet decoder, and the
//! plain shape percent-decodes then UTF-8-decodes. Every failure is
//! fail-closed (the D56/D57 posture): a malformed resource never becomes a
//! partial decoder.
//!
//! # Examples
//!
//! ```
//! use rowser_media::source::MediaSource;
//!
//! let source = MediaSource::parse("data:audio/wav;base64,AAECAw==")
//!     .expect("valid data url");
//! assert_eq!(
//!     source,
//!     MediaSource::Data {
//!         media_type: Some("audio/wav".to_owned()),
//!         bytes: vec![0, 1, 2, 3],
//!     }
//! );
//! ```

use std::fmt;

/// Why a media resource source could not be parsed (the fail-closed D56/D57
/// posture — a malformed source never becomes a partial resource).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaSourceError {
    /// A `data:` URL carries no comma separating its header from its payload.
    MissingComma,
    /// A `;base64` payload is not canonical standard-alphabet base64.
    InvalidBase64,
    /// A plain `data:` payload carries a malformed `%XX` escape.
    InvalidPercentEscape,
    /// A plain `data:` payload's percent-decoded bytes are not valid UTF-8.
    InvalidUtf8,
}

impl fmt::Display for MediaSourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MediaSourceError::MissingComma => {
                f.write_str("data URL is missing the comma before its payload")
            }
            MediaSourceError::InvalidBase64 => f.write_str("data URL base64 payload is malformed"),
            MediaSourceError::InvalidPercentEscape => {
                f.write_str("data URL payload has a malformed percent escape")
            }
            MediaSourceError::InvalidUtf8 => f.write_str("data URL payload is not valid UTF-8"),
        }
    }
}

impl std::error::Error for MediaSourceError {}

/// A media element's parsed `src` reference (the resource-classification
/// v0 shape — the decoder/output leg's resource seam).
///
/// The variants separate the shapes the loader legs treat differently:
/// an inline [`MediaSource::Data`] resource is already decoded; an
/// absolute URL (including `file:`) needs the host's fetch/file loader; a
/// relative reference needs the document's base URL before it can be
/// resolved. Classification never normalizes an absolute URL — that is the
/// URL model's job, not this seam's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaSource {
    /// An empty (or whitespace-only) source — no resource to load.
    Empty,
    /// An inline `data:` resource, already decoded.
    Data {
        /// The mediatype exactly as written, when present (the consumer
        /// applies the data-url default when absent).
        media_type: Option<String>,
        /// The decoded resource bytes.
        bytes: Vec<u8>,
    },
    /// An absolute URL reference, verbatim (the scheme detection is the
    /// WHATWG scheme production's first-character rule; normalization and
    /// fetching ride the host loader).
    Absolute {
        /// The source with surrounding ASCII whitespace trimmed.
        url: String,
    },
    /// A relative reference, verbatim (no scheme prefix).
    Relative {
        /// The source with surrounding ASCII whitespace trimmed.
        reference: String,
    },
}

impl MediaSource {
    /// Parses a media `src` attribute value — the resource-classification
    /// gate. Surrounding ASCII whitespace is trimmed (the URL-parser
    /// posture); an empty source is [`MediaSource::Empty`]; a `data:` URL
    /// is decoded fail-closed; any other scheme-carrying source is
    /// [`MediaSource::Absolute`]; everything else is
    /// [`MediaSource::Relative`].
    pub fn parse(source: &str) -> Result<Self, MediaSourceError> {
        let source = source.trim_matches(|c: char| c.is_ascii_whitespace());
        if source.is_empty() {
            return Ok(Self::Empty);
        }
        if source.len() >= 5
            && source
                .get(..5)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
        {
            return Ok(Self::Data {
                media_type: data_media_type(source),
                bytes: data_payload(source)?,
            });
        }
        if has_scheme(source) {
            return Ok(Self::Absolute {
                url: source.to_owned(),
            });
        }
        Ok(Self::Relative {
            reference: source.to_owned(),
        })
    }

    /// The inline resource's bytes, when this source is a decoded `data:`
    /// URL. Absolute and relative references carry no inline bytes; the
    /// host loader produces them.
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Data { bytes, .. } => Some(bytes),
            Self::Empty | Self::Absolute { .. } | Self::Relative { .. } => None,
        }
    }

    /// The `data:` URL's mediatype exactly as written, when this source is
    /// a `data:` URL and the header carried one.
    pub fn media_type(&self) -> Option<&str> {
        match self {
            Self::Data { media_type, .. } => media_type.as_deref(),
            Self::Empty | Self::Absolute { .. } | Self::Relative { .. } => None,
        }
    }
}

/// Does `input` begin with a WHATWG-style scheme (an ASCII letter followed
/// by scheme characters, then `:`)? The check is deliberately syntactic —
/// this seam classifies, it does not validate the whole URL.
fn has_scheme(input: &str) -> bool {
    let mut chars = input.chars().peekable();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    while matches!(chars.peek(), Some(c) if c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        chars.next();
    }
    chars.peek() == Some(&':')
}

/// The mediatype portion of a `data:` URL (the header before the first
/// comma, minus a trailing `;base64`). An absent or stripped-empty
/// mediatype is `None` — the consumer applies the data-url default.
fn data_media_type(source: &str) -> Option<String> {
    let header = data_header(source)?;
    let (media_type, _) = split_base64_flag(header);
    if media_type.is_empty() {
        None
    } else {
        Some(media_type.to_owned())
    }
}

/// The decoded payload of a `data:` URL — base64 when the header carries
/// `;base64`, otherwise percent-decode + UTF-8 decode (the RFC 2397
/// shape). Fail-closed on every malformed shape.
fn data_payload(source: &str) -> Result<Vec<u8>, MediaSourceError> {
    let header = data_header(source).ok_or(MediaSourceError::MissingComma)?;
    let (media_type, base64) = split_base64_flag(header);
    let payload = &source[5 + header.len() + 1..];
    let _ = media_type;
    if base64 {
        decode_base64(payload)
    } else {
        percent_decode(payload)
    }
}

/// The header of a `data:` URL (everything before the first comma), or
/// `None` when the comma is missing.
fn data_header(source: &str) -> Option<&str> {
    source
        .get(5..)?
        .find(',')
        .map(|comma| &source[5..5 + comma])
}

/// Splits a data-url header into its mediatype and base64 flag. The
/// `;base64` suffix is case-insensitive; everything before it is the
/// mediatype, verbatim.
fn split_base64_flag(header: &str) -> (&str, bool) {
    const BASE64_SUFFIX: &str = ";base64";
    if header.len() >= BASE64_SUFFIX.len()
        && header[header.len() - BASE64_SUFFIX.len()..].eq_ignore_ascii_case(BASE64_SUFFIX)
    {
        (&header[..header.len() - BASE64_SUFFIX.len()], true)
    } else {
        (header, false)
    }
}

/// Percent-decodes a plain data-url payload, then requires valid UTF-8
/// (the RFC 2397 shape). A malformed `%XX` escape fails closed; the
/// remaining bytes pass through verbatim.
fn percent_decode(input: &str) -> Result<Vec<u8>, MediaSourceError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            out.push(bytes[index]);
            index += 1;
            continue;
        }
        if index + 2 >= bytes.len()
            || !bytes[index + 1].is_ascii_hexdigit()
            || !bytes[index + 2].is_ascii_hexdigit()
        {
            return Err(MediaSourceError::InvalidPercentEscape);
        }
        let high = (bytes[index + 1] as char).to_digit(16).expect("hex digit") as u8;
        let low = (bytes[index + 2] as char).to_digit(16).expect("hex digit") as u8;
        out.push((high << 4) | low);
        index += 3;
    }
    // The UTF-8 check is the data-url shape's final gate: percent-decoded
    // bytes must decode as UTF-8.
    std::str::from_utf8(&out).map_err(|_| MediaSourceError::InvalidUtf8)?;
    Ok(out)
}

/// Decodes canonical standard-alphabet base64 (RFC 4648 §4) with `=`
/// padding. Whitespace, URL-safe characters, missing padding, and padding
/// outside the final quartet all fail closed.
fn decode_base64(input: &str) -> Result<Vec<u8>, MediaSourceError> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    if !input.len().is_multiple_of(4) {
        return Err(MediaSourceError::InvalidBase64);
    }
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    for quartet in input.as_bytes().chunks(4) {
        let mut values = [0u8; 4];
        let mut padding = 0;
        for (index, &byte) in quartet.iter().enumerate() {
            if byte == b'=' {
                if index < 2 {
                    return Err(MediaSourceError::InvalidBase64);
                }
                padding += 1;
                continue;
            }
            if padding > 0 {
                return Err(MediaSourceError::InvalidBase64);
            }
            values[index] = base64_value(byte).ok_or(MediaSourceError::InvalidBase64)?;
        }
        if matches!(padding, 3 | 4) {
            return Err(MediaSourceError::InvalidBase64);
        }
        let triple = (u32::from(values[0]) << 18)
            | (u32::from(values[1]) << 12)
            | (u32::from(values[2]) << 6)
            | u32::from(values[3]);
        out.push((triple >> 16) as u8);
        if padding < 2 {
            out.push((triple >> 8) as u8);
        }
        if padding < 1 {
            out.push(triple as u8);
        }
    }
    Ok(out)
}

/// The standard-alphabet value of one base64 byte, or `None` outside the
/// alphabet.
fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        element::{MediaElement, MediaKind, PlaybackState},
        source::{MediaSource, MediaSourceError},
        wav::WavDecoder,
    };

    /// Parses a source, failing the test on a decode error (the error
    /// paths carry their own `unwrap_err` pins below).
    fn parse_ok(source: &str) -> MediaSource {
        MediaSource::parse(source).expect("valid media source")
    }

    /// A tiny valid 16-bit mono 8 kHz WAV: one zero frame (2 bytes).
    fn tiny_wav_bytes() -> Vec<u8> {
        let mut body = b"WAVE".to_vec();
        // fmt chunk: PCM, 1 channel, 8 kHz, 16-bit.
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&16u32.to_le_bytes());
        body.extend_from_slice(&[1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x80, 0x3E, 0, 0, 2, 0, 16, 0]);
        // data chunk: one zero frame.
        body.extend_from_slice(b"data");
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(&[0, 0]);

        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn should_classify_an_empty_source_when_src_is_empty_or_whitespace() {
        assert_eq!(parse_ok(""), MediaSource::Empty);
        assert_eq!(parse_ok("   \t\n "), MediaSource::Empty);
    }

    #[test]
    fn should_classify_an_absolute_source_when_it_carries_a_scheme() {
        assert_eq!(
            parse_ok("http://example.com/a.mp3"),
            MediaSource::Absolute {
                url: "http://example.com/a.mp3".to_owned()
            }
        );
        assert_eq!(
            parse_ok("HTTPS://Example.COM/a.mp3"),
            MediaSource::Absolute {
                url: "HTTPS://Example.COM/a.mp3".to_owned()
            }
        );
        assert_eq!(
            parse_ok("file:///tmp/a.wav"),
            MediaSource::Absolute {
                url: "file:///tmp/a.wav".to_owned()
            }
        );
    }

    #[test]
    fn should_classify_a_relative_source_when_it_has_no_scheme() {
        assert_eq!(
            parse_ok("tone.wav"),
            MediaSource::Relative {
                reference: "tone.wav".to_owned()
            }
        );
        assert_eq!(
            parse_ok("/audio/tone.wav"),
            MediaSource::Relative {
                reference: "/audio/tone.wav".to_owned()
            }
        );
        assert_eq!(
            parse_ok("//example.com/tone.wav"),
            MediaSource::Relative {
                reference: "//example.com/tone.wav".to_owned()
            }
        );
        // A non-scheme first character is not a scheme.
        assert_eq!(
            parse_ok("1tone.wav"),
            MediaSource::Relative {
                reference: "1tone.wav".to_owned()
            }
        );
    }

    #[test]
    fn should_decode_a_plain_data_url_when_percent_encoded() {
        let source = MediaSource::parse("data:audio/wav,abc%20def").expect("valid data url");
        assert_eq!(
            source,
            MediaSource::Data {
                media_type: Some("audio/wav".to_owned()),
                bytes: b"abc def".to_vec(),
            }
        );
    }

    #[test]
    fn should_decode_a_base64_data_url_when_flagged() {
        let source = MediaSource::parse("data:audio/wav;base64,AAECAw==").expect("valid data url");
        assert_eq!(
            source,
            MediaSource::Data {
                media_type: Some("audio/wav".to_owned()),
                bytes: vec![0, 1, 2, 3],
            }
        );
    }

    #[test]
    fn should_accept_a_base64_data_url_case_insensitively() {
        let source = MediaSource::parse("DATA:audio/wav;BASE64,AAECAw==").expect("valid data url");
        assert_eq!(
            source,
            MediaSource::Data {
                media_type: Some("audio/wav".to_owned()),
                bytes: vec![0, 1, 2, 3],
            }
        );
    }

    #[test]
    fn should_keep_the_media_type_absent_when_the_data_url_has_none() {
        let source = MediaSource::parse("data:,hello").expect("valid data url");
        assert_eq!(
            source,
            MediaSource::Data {
                media_type: None,
                bytes: b"hello".to_vec(),
            }
        );

        let source = MediaSource::parse("data:;base64,").expect("valid data url");
        assert_eq!(
            source,
            MediaSource::Data {
                media_type: None,
                bytes: vec![],
            }
        );
    }

    #[test]
    fn should_decode_an_empty_data_url_payload() {
        let source = MediaSource::parse("data:audio/wav,").expect("valid data url");
        assert_eq!(
            source,
            MediaSource::Data {
                media_type: Some("audio/wav".to_owned()),
                bytes: vec![],
            }
        );
    }

    #[test]
    fn should_reject_a_data_url_without_a_comma() {
        assert_eq!(
            MediaSource::parse("data:audio/wav").unwrap_err(),
            MediaSourceError::MissingComma
        );
    }

    #[test]
    fn should_reject_malformed_base64_data() {
        // Wrong length.
        assert_eq!(
            MediaSource::parse("data:audio/wav;base64,A").unwrap_err(),
            MediaSourceError::InvalidBase64
        );
        // Character outside the standard alphabet.
        assert_eq!(
            MediaSource::parse("data:audio/wav;base64,!!!!").unwrap_err(),
            MediaSourceError::InvalidBase64
        );
        // Padding outside the final quartet.
        assert_eq!(
            MediaSource::parse("data:audio/wav;base64,=AAA").unwrap_err(),
            MediaSourceError::InvalidBase64
        );
    }

    #[test]
    fn should_reject_malformed_percent_escapes() {
        assert_eq!(
            MediaSource::parse("data:audio/wav,%zz").unwrap_err(),
            MediaSourceError::InvalidPercentEscape
        );
        assert_eq!(
            MediaSource::parse("data:audio/wav,%2").unwrap_err(),
            MediaSourceError::InvalidPercentEscape
        );
    }

    #[test]
    fn should_reject_non_utf8_percent_decoded_data() {
        // 0xFF is not valid UTF-8 on its own.
        assert_eq!(
            MediaSource::parse("data:audio/wav,%FF").unwrap_err(),
            MediaSourceError::InvalidUtf8
        );
    }

    #[test]
    fn should_trim_ascii_whitespace_around_the_source() {
        assert_eq!(
            parse_ok("  data:audio/wav,hi  "),
            MediaSource::Data {
                media_type: Some("audio/wav".to_owned()),
                bytes: b"hi".to_vec(),
            }
        );
    }

    #[test]
    fn should_expose_the_inline_bytes_and_media_type_when_data() {
        let source = parse_ok("data:audio/wav;base64,AAECAw==");
        assert_eq!(source.media_type(), Some("audio/wav"));
        assert_eq!(source.bytes(), Some(&[0, 1, 2, 3][..]));

        let source = parse_ok("http://example.com/a.mp3");
        assert_eq!(source.media_type(), None);
        assert_eq!(source.bytes(), None);
    }

    #[test]
    fn should_decode_base64_padding_shapes() {
        assert_eq!(parse_ok("data:;base64,AAAB").bytes(), Some(&[0, 0, 1][..]));
        assert_eq!(parse_ok("data:;base64,AAA=").bytes(), Some(&[0, 0][..]));
        assert_eq!(parse_ok("data:;base64,AA==").bytes(), Some(&[0][..]));
        assert_eq!(parse_ok("data:;base64,AAAA").bytes(), Some(&[0, 0, 0][..]));
    }

    #[test]
    fn should_feed_a_data_url_wav_into_the_decoder_and_element_seams() {
        let bytes = tiny_wav_bytes();
        // Standard base64 of the tiny WAV fixture.
        let encoded = {
            const ALPHABET: &[u8] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::new();
            for chunk in bytes.chunks(3) {
                let b0 = chunk[0] as u32;
                let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
                let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
                let triple = (b0 << 16) | (b1 << 8) | b2;
                out.push(ALPHABET[(triple >> 18) as usize] as char);
                out.push(ALPHABET[((triple >> 12) & 63) as usize] as char);
                if chunk.len() > 1 {
                    out.push(ALPHABET[((triple >> 6) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
                if chunk.len() > 2 {
                    out.push(ALPHABET[(triple & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
            out
        };

        let source = parse_ok(&format!("data:audio/wav;base64,{encoded}"));
        let MediaSource::Data { bytes, .. } = source else {
            panic!("the source must be a data url");
        };
        let wav = WavDecoder::parse(&bytes).expect("valid wav");
        let mut element = MediaElement::new(MediaKind::Audio);
        element.set_src("data:audio/wav;base64,tiny");
        element.note_metadata(Some(wav.duration()));

        assert_eq!(wav.frame_count(), 1);
        assert_eq!(element.state(), PlaybackState::Paused);
        assert_eq!(element.duration(), Some(1.0 / 8_000.0));
    }
}
