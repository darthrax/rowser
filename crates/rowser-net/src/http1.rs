//! HTTP/1.1 wire codec: request serialization, response-head parsing, and
//! body framing (Content-Length, chunked, read-until-close).
//!
//! The codec is **pure**: it transforms byte slices with no sockets, no
//! clocks, and no connector — the D66 transport keeps the wire format in our
//! code (engine policy) and leaves the byte transport to the [`Connector`]
//! seam (docs/decisions.md D11 Tier A rides it later).

use crate::message::{NetError, Request};
use crate::url::Url;

/// Is `b` a valid HTTP token character (RFC 9110 `tchar`)?
fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Validate a header name (non-empty, all token characters).
fn validate_header_name(name: &str) -> Result<(), NetError> {
    if name.is_empty() || !name.bytes().all(is_token_char) {
        return Err(NetError::MalformedHeader(name.to_string()));
    }
    Ok(())
}

/// Validate a header value (no control characters, no CR/LF).
fn validate_header_value(value: &str) -> Result<(), NetError> {
    if value.bytes().any(|b| b < 0x20 && b != b'\t') {
        return Err(NetError::MalformedHeader(value.to_string()));
    }
    Ok(())
}

/// The `Host` header value for a URL: host plus the port when it differs
/// from the scheme default (browser serialization semantics, D65).
fn host_header_value(url: &Url) -> String {
    let mut value = url.host.clone();
    if let Some(port) = url.port
        && Some(port) != Url::default_port_for_scheme(&url.scheme)
    {
        value.push(':');
        value.push_str(&port.to_string());
    }
    value
}

/// Serialize a request into HTTP/1.1 wire bytes.
///
/// The request line is `METHOD <path>?<query> HTTP/1.1` (the fragment is
/// client-side only and never rides the wire), followed by the caller's
/// headers, a derived `Host` header, an automatic `Content-Length` when a
/// body is present and the caller did not set one, the blank line, and the
/// body bytes.
///
/// ```
/// use rowser_net::{Method, Request, Url, serialize_request};
///
/// let request = Request::new(Method::Get, Url::parse("http://example.com/a?b=1").unwrap());
/// let bytes = serialize_request(&request).unwrap();
/// assert_eq!(bytes, b"GET /a?b=1 HTTP/1.1\r\nHost: example.com\r\n\r\n");
/// ```
pub fn serialize_request(request: &Request) -> Result<Vec<u8>, NetError> {
    // The request target: path plus query (never the fragment).
    let mut target = request.url.path.clone();
    if let Some(query) = &request.url.query {
        target.push('?');
        target.push_str(query);
    }
    let mut out: Vec<u8> = Vec::with_capacity(128);
    out.extend_from_slice(request.method.as_str().as_bytes());
    out.extend_from_slice(b" ");
    out.extend_from_slice(target.as_bytes());
    out.extend_from_slice(b" HTTP/1.1\r\n");
    // Caller headers first (insertion order), then the derived Host.
    for (name, value) in &request.headers {
        validate_header_name(name)?;
        validate_header_value(value)?;
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"Host: ");
    out.extend_from_slice(host_header_value(&request.url).as_bytes());
    out.extend_from_slice(b"\r\n");
    // An automatic Content-Length for a non-empty body, unless the caller
    // set one (the caller's value rides verbatim — no validation in v0).
    if !request.body.is_empty() && request.header("Content-Length").is_none() {
        out.extend_from_slice(b"Content-Length: ");
        out.extend_from_slice(request.body.len().to_string().as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(&request.body);
    Ok(out)
}

/// A parsed response head: status plus headers, without the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseHead {
    /// The status code (e.g. 200).
    pub status: u16,
    /// The header pairs in wire order (names keep their case).
    pub headers: Vec<(String, String)>,
}

/// Parse a response head (status line + headers up to the blank line).
/// Returns the head and the number of bytes consumed from `buf`.
///
/// Fail-closed v0 subset: the status line is `HTTP/<digits> <3-digit status>
/// [reason]` with CRLF line endings; a head without its blank-line
/// terminator is [`NetError::IncompleteMessage`], not a short read.
pub fn parse_response_head(buf: &[u8]) -> Result<(ResponseHead, usize), NetError> {
    // The head ends at the first blank line (`\r\n\r\n`).
    let terminator = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or(NetError::IncompleteMessage)?;
    let head_bytes = &buf[..terminator];
    let consumed = terminator + 4;
    // Split the head into lines on LF, stripping the trailing CR of each
    // line; empty lines (none expected before the terminator) are dropped.
    let lines: Vec<&[u8]> = head_bytes
        .split(|b| *b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .filter(|line| !line.is_empty())
        .collect();
    let Some(status_line) = lines.first() else {
        return Err(NetError::MalformedStatusLine);
    };
    let status_line =
        std::str::from_utf8(status_line).map_err(|_| NetError::MalformedStatusLine)?;
    // `HTTP/<version> <status> [reason]` — the version must start with
    // `HTTP/` and the status must be exactly three ASCII digits.
    let mut parts = status_line.split(' ');
    let version = parts.next().unwrap_or("");
    let status_raw = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/")
        || status_raw.len() != 3
        || !status_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(NetError::MalformedStatusLine);
    }
    let status: u16 = status_raw
        .parse()
        .map_err(|_| NetError::MalformedStatusLine)?;
    let mut headers = Vec::new();
    for line in &lines[1..] {
        let line = std::str::from_utf8(line)
            .map_err(|_| NetError::MalformedHeader("invalid UTF-8".to_string()))?;
        let Some((name, value)) = line.split_once(':') else {
            return Err(NetError::MalformedHeader(line.to_string()));
        };
        let name = name.trim_end();
        validate_header_name(name)?;
        let value = value.trim();
        validate_header_value(value)?;
        headers.push((name.to_string(), value.to_string()));
    }
    Ok((ResponseHead { status, headers }, consumed))
}

/// Frame the body per the head's framing rules: `Transfer-Encoding`
/// containing `chunked` wins over `Content-Length`; neither means
/// read-until-close (the connector delivered the whole stream).
pub fn frame_body(head: &ResponseHead, rest: &[u8]) -> Result<Vec<u8>, NetError> {
    if let Some(encoding) = head
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("transfer-encoding"))
        .map(|(_, value)| value.clone())
    {
        if encoding.eq_ignore_ascii_case("chunked") {
            return decode_chunked(rest);
        }
        return Err(NetError::UnsupportedTransferEncoding(encoding));
    }
    if let Some(length) = head
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map(|(_, value)| value.clone())
    {
        let expected: u64 = length
            .trim()
            .parse()
            .map_err(|_| NetError::InvalidContentLength(length.clone()))?;
        // Fail-closed on 32-bit targets: a length beyond `usize` can never
        // be satisfied, so it is a mismatch (not a truncation).
        let Ok(expected_usize) = usize::try_from(expected) else {
            return Err(NetError::BodyLengthMismatch {
                expected,
                actual: rest.len(),
            });
        };
        if rest.len() < expected_usize {
            return Err(NetError::BodyLengthMismatch {
                expected,
                actual: rest.len(),
            });
        }
        return Ok(rest[..expected_usize].to_vec());
    }
    // No framing headers: read until close (the whole stream).
    Ok(rest.to_vec())
}

/// Decode a chunked transfer body (RFC 9110 §7.1 subset): chunk-size lines
/// are hex (optional `;params` ignored), each chunk's data is followed by
/// CRLF, and the body ends with a zero-size chunk plus an (ignored) trailer
/// section terminated by a blank line.
///
/// ```
/// assert_eq!(rowser_net::decode_chunked(b"5\r\nhello\r\n0\r\n\r\n").unwrap(), b"hello");
/// ```
pub fn decode_chunked(body: &[u8]) -> Result<Vec<u8>, NetError> {
    let mut out: Vec<u8> = Vec::new();
    let mut cursor = 0usize;
    loop {
        // Chunk-size line: hex digits up to `;` (params) or CRLF.
        let line_end = body[cursor..]
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| NetError::MalformedChunkedBody("missing chunk-size CRLF".to_string()))?;
        let size_line = &body[cursor..cursor + line_end];
        let size_text = match size_line.iter().position(|b| *b == b';') {
            Some(idx) => &size_line[..idx],
            None => size_line,
        };
        if size_text.is_empty() || !size_text.iter().all(|b| b.is_ascii_hexdigit()) {
            return Err(NetError::MalformedChunkedBody(format!(
                "invalid chunk size: {}",
                String::from_utf8_lossy(size_text)
            )));
        }
        let size = usize::from_str_radix(&String::from_utf8_lossy(size_text), 16)
            .map_err(|_| NetError::MalformedChunkedBody("chunk size overflow".to_string()))?;
        cursor += line_end + 2;
        if size == 0 {
            // Terminator: an (ignored) trailer section of header lines ends
            // with the blank line.
            loop {
                if body[cursor..].starts_with(b"\r\n") {
                    // The blank line ends the trailer section; the cursor
                    // position past it is irrelevant (the body is done).
                    break;
                }
                let line_end = body[cursor..]
                    .windows(2)
                    .position(|w| w == b"\r\n")
                    .ok_or_else(|| {
                        NetError::MalformedChunkedBody("missing trailer terminator".to_string())
                    })?;
                cursor += line_end + 2;
            }
            break;
        }
        // Chunk data + trailing CRLF.
        if cursor + size + 2 > body.len() {
            return Err(NetError::MalformedChunkedBody(
                "truncated chunk data".to_string(),
            ));
        }
        if &body[cursor + size..cursor + size + 2] != b"\r\n" {
            return Err(NetError::MalformedChunkedBody(
                "missing CRLF after chunk data".to_string(),
            ));
        }
        out.extend_from_slice(&body[cursor..cursor + size]);
        cursor += size + 2;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Url;

    fn get(url: &str) -> Request {
        Request::get(Url::parse(url).unwrap())
    }

    fn head_bytes(head: &str) -> Vec<u8> {
        format!("{head}\r\n\r\n").into_bytes()
    }

    // -- serialize_request -------------------------------------------------

    #[test]
    fn should_serialize_minimal_get_request() {
        let bytes = serialize_request(&get("http://a.com/")).unwrap();
        assert_eq!(bytes, b"GET / HTTP/1.1\r\nHost: a.com\r\n\r\n");
    }

    #[test]
    fn should_serialize_path_and_query_in_request_target() {
        let bytes = serialize_request(&get("http://a.com/p/q?x=1&y=2")).unwrap();
        assert!(
            bytes.starts_with(b"GET /p/q?x=1&y=2 HTTP/1.1\r\n"),
            "got {bytes:?}"
        );
    }

    #[test]
    fn should_not_serialize_fragment_in_request_target() {
        let bytes = serialize_request(&get("http://a.com/p#frag")).unwrap();
        assert!(
            bytes.starts_with(b"GET /p HTTP/1.1\r\n"),
            "the fragment is client-side only, got {bytes:?}"
        );
    }

    #[test]
    fn should_serialize_host_header_from_url() {
        // Default ports are omitted from the Host value (browser semantics).
        let bytes = serialize_request(&get("http://a.com/")).unwrap();
        assert!(
            bytes.starts_with(b"GET / HTTP/1.1\r\nHost: a.com\r\n"),
            "{bytes:?}"
        );
        let bytes = serialize_request(&get("http://a.com:80/")).unwrap();
        assert!(
            bytes.starts_with(b"GET / HTTP/1.1\r\nHost: a.com\r\n"),
            "{bytes:?}"
        );
        let bytes = serialize_request(&get("http://a.com:8080/")).unwrap();
        assert!(
            bytes.starts_with(b"GET / HTTP/1.1\r\nHost: a.com:8080\r\n"),
            "{bytes:?}"
        );
        let bytes = serialize_request(&get("https://a.com/")).unwrap();
        assert!(
            bytes.starts_with(b"GET / HTTP/1.1\r\nHost: a.com\r\n"),
            "{bytes:?}"
        );
    }

    #[test]
    fn should_serialize_headers_in_insertion_order() {
        let mut request = get("http://a.com/");
        request.set_header("Accept", "text/html".to_string());
        request.set_header("X-Custom", "v".to_string());
        let bytes = serialize_request(&request).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        let accept = text.find("Accept: text/html\r\n").expect("accept header");
        let custom = text.find("X-Custom: v\r\n").expect("custom header");
        assert!(accept < custom, "insertion order is preserved: {text:?}");
    }

    #[test]
    fn should_serialize_post_body_with_content_length() {
        let mut request = Request::post(
            Url::parse("http://a.com/post").unwrap(),
            b"a=1&b=2".to_vec(),
        );
        request.set_header(
            "Content-Type",
            "application/x-www-form-urlencoded".to_string(),
        );
        let bytes = serialize_request(&request).unwrap();
        let split = bytes
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("head/body separator");
        let head = String::from_utf8(bytes[..split].to_vec()).unwrap();
        // Content-Length is appended last (after the caller's headers and
        // the derived Host); its trailing CRLF is part of the separator.
        assert!(head.ends_with("Content-Length: 7"), "{head:?}");
        assert!(
            head.contains("Content-Type: application/x-www-form-urlencoded\r\n"),
            "{head:?}"
        );
        assert_eq!(&bytes[split + 4..], b"a=1&b=2");
    }

    #[test]
    fn should_not_duplicate_content_length_when_caller_set_it() {
        let mut request = Request::post(Url::parse("http://a.com/").unwrap(), b"abc".to_vec());
        request.set_header("Content-Length", "3".to_string());
        let bytes = serialize_request(&request).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(text.matches("Content-Length:").count(), 1, "{text:?}");
    }

    #[test]
    fn should_serialize_empty_body_without_content_length() {
        let bytes = serialize_request(&get("http://a.com/")).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(!text.contains("Content-Length"), "{text:?}");
        assert_eq!(bytes, b"GET / HTTP/1.1\r\nHost: a.com\r\n\r\n");
    }

    #[test]
    fn should_reject_invalid_header_name_on_serialize() {
        for name in ["", "bad name", "bad:name", "bad\nname"] {
            let mut request = get("http://a.com/");
            request.set_header(name, "v");
            assert!(
                matches!(
                    serialize_request(&request),
                    Err(NetError::MalformedHeader(_))
                ),
                "header name {name:?} must be rejected"
            );
        }
    }

    #[test]
    fn should_reject_header_value_with_control_chars_on_serialize() {
        let mut request = get("http://a.com/");
        request.set_header("X-Bad", "va\rlue".to_string());
        assert!(matches!(
            serialize_request(&request),
            Err(NetError::MalformedHeader(_))
        ));
        let mut request = get("http://a.com/");
        request.set_header("X-Bad", "va\nlue".to_string());
        assert!(matches!(
            serialize_request(&request),
            Err(NetError::MalformedHeader(_))
        ));
    }

    // -- parse_response_head ------------------------------------------------

    #[test]
    fn should_parse_simple_response_head() {
        let mut buf = b"HTTP/1.1 200 OK\r\n".to_vec();
        buf.extend_from_slice(b"Content-Length: 5\r\nX-Tag: v\r\n\r\nhello world");
        let (head, consumed) = parse_response_head(&buf).unwrap();
        assert_eq!(head.status, 200);
        assert_eq!(
            head.headers,
            vec![
                ("Content-Length".to_string(), "5".to_string()),
                ("X-Tag".to_string(), "v".to_string()),
            ]
        );
        assert_eq!(&buf[consumed..], b"hello world");
    }

    #[test]
    fn should_parse_status_without_reason() {
        let buf = head_bytes("HTTP/1.1 204");
        let (head, _) = parse_response_head(&buf).unwrap();
        assert_eq!(head.status, 204);
        assert!(head.headers.is_empty());
    }

    #[test]
    fn should_trim_header_value_whitespace() {
        let buf = b"HTTP/1.1 200 OK\r\nX-Tag:   spaced value  \r\n\r\n".to_vec();
        let (head, _) = parse_response_head(&buf).unwrap();
        assert_eq!(head.headers[0].1, "spaced value");
    }

    #[test]
    fn should_reject_non_http_status_line() {
        let buf = head_bytes("GET / HTTP/1.1 200 OK");
        assert_eq!(
            parse_response_head(&buf),
            Err(NetError::MalformedStatusLine)
        );
        let buf = head_bytes("200 OK");
        assert_eq!(
            parse_response_head(&buf),
            Err(NetError::MalformedStatusLine)
        );
    }

    #[test]
    fn should_reject_non_numeric_status() {
        let buf = head_bytes("HTTP/1.1 abc OK");
        assert_eq!(
            parse_response_head(&buf),
            Err(NetError::MalformedStatusLine)
        );
        // The status is exactly three digits (fail-closed).
        let buf = head_bytes("HTTP/1.1 22 OK");
        assert_eq!(
            parse_response_head(&buf),
            Err(NetError::MalformedStatusLine)
        );
        let buf = head_bytes("HTTP/1.1 20000 OK");
        assert_eq!(
            parse_response_head(&buf),
            Err(NetError::MalformedStatusLine)
        );
    }

    #[test]
    fn should_report_incomplete_message_without_head_terminator() {
        let buf = b"HTTP/1.1 200 OK\r\nX-Tag: v\r\n".to_vec();
        assert_eq!(parse_response_head(&buf), Err(NetError::IncompleteMessage));
    }

    #[test]
    fn should_reject_header_line_without_colon() {
        let buf = b"HTTP/1.1 200 OK\r\nBadHeader\r\n\r\n".to_vec();
        assert!(matches!(
            parse_response_head(&buf),
            Err(NetError::MalformedHeader(_))
        ));
    }

    #[test]
    fn should_reject_empty_header_name() {
        let buf = b"HTTP/1.1 200 OK\r\n: value\r\n\r\n".to_vec();
        assert!(matches!(
            parse_response_head(&buf),
            Err(NetError::MalformedHeader(_))
        ));
    }

    // -- decode_chunked ------------------------------------------------------

    #[test]
    fn should_decode_chunked_body() {
        let decoded = decode_chunked(b"5\r\nhello\r\n3\r\nabc\r\n0\r\n\r\n").unwrap();
        assert_eq!(decoded, b"helloabc");
    }

    #[test]
    fn should_decode_chunk_size_with_extension() {
        let decoded = decode_chunked(b"5;ext=priority\r\nhello\r\n0\r\n\r\n").unwrap();
        assert_eq!(decoded, b"hello");
    }

    #[test]
    fn should_decode_immediate_terminator() {
        assert_eq!(decode_chunked(b"0\r\n\r\n").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn should_decode_chunked_with_trailers() {
        let decoded = decode_chunked(b"5\r\nhello\r\n0\r\nX-Trail: t\r\n\r\n").unwrap();
        assert_eq!(decoded, b"hello");
    }

    #[test]
    fn should_reject_non_hex_chunk_size() {
        assert!(matches!(
            decode_chunked(b"z\r\nhello\r\n0\r\n\r\n"),
            Err(NetError::MalformedChunkedBody(_))
        ));
        assert!(matches!(
            decode_chunked(b"\r\n\r\n"),
            Err(NetError::MalformedChunkedBody(_))
        ));
    }

    #[test]
    fn should_reject_truncated_chunk_data() {
        // Only 3 of the promised 5 bytes, then nothing.
        assert!(matches!(
            decode_chunked(b"5\r\nhel"),
            Err(NetError::MalformedChunkedBody(_))
        ));
        // Data is complete but the trailing CRLF is missing.
        assert!(matches!(
            decode_chunked(b"5\r\nhello"),
            Err(NetError::MalformedChunkedBody(_))
        ));
    }

    #[test]
    fn should_reject_wrong_crlf_after_chunk_data() {
        assert!(matches!(
            decode_chunked(b"5\r\nhelloXX0\r\n\r\n"),
            Err(NetError::MalformedChunkedBody(_))
        ));
    }

    #[test]
    fn should_reject_missing_trailer_terminator() {
        // The terminator chunk is present but the final blank line is not.
        assert!(matches!(
            decode_chunked(b"5\r\nhello\r\n0\r\n"),
            Err(NetError::MalformedChunkedBody(_))
        ));
    }

    // -- frame_body ----------------------------------------------------------

    fn head_with(headers: &[(&str, &str)]) -> ResponseHead {
        ResponseHead {
            status: 200,
            headers: headers
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[test]
    fn should_frame_by_content_length() {
        let head = head_with(&[("Content-Length", "5")]);
        assert_eq!(frame_body(&head, b"hello world").unwrap(), b"hello");
    }

    #[test]
    fn should_reject_short_body_for_content_length() {
        let head = head_with(&[("Content-Length", "10")]);
        assert_eq!(
            frame_body(&head, b"abc"),
            Err(NetError::BodyLengthMismatch {
                expected: 10,
                actual: 3
            })
        );
    }

    #[test]
    fn should_reject_non_numeric_content_length() {
        let head = head_with(&[("Content-Length", "abc")]);
        assert!(matches!(
            frame_body(&head, b"abc"),
            Err(NetError::InvalidContentLength(value)) if value == "abc"
        ));
    }

    #[test]
    fn should_frame_chunked_body() {
        let head = head_with(&[("Transfer-Encoding", "chunked")]);
        assert_eq!(
            frame_body(&head, b"5\r\nhello\r\n0\r\n\r\n").unwrap(),
            b"hello"
        );
    }

    #[test]
    fn should_transfer_encoding_win_over_content_length() {
        let head = head_with(&[("Content-Length", "99"), ("Transfer-Encoding", "chunked")]);
        assert_eq!(
            frame_body(&head, b"5\r\nhello\r\n0\r\n\r\n").unwrap(),
            b"hello"
        );
    }

    #[test]
    fn should_reject_unknown_transfer_encoding() {
        let head = head_with(&[("Transfer-Encoding", "gzip")]);
        assert!(matches!(
            frame_body(&head, b"data"),
            Err(NetError::UnsupportedTransferEncoding(value)) if value == "gzip"
        ));
        // A combined list is also unsupported in v0 (recorded refinement).
        let head = head_with(&[("Transfer-Encoding", "gzip, chunked")]);
        assert!(matches!(
            frame_body(&head, b"data"),
            Err(NetError::UnsupportedTransferEncoding(value)) if value == "gzip, chunked"
        ));
    }

    #[test]
    fn should_frame_until_close_without_framing_headers() {
        let head = head_with(&[]);
        assert_eq!(
            frame_body(&head, b"everything until close").unwrap(),
            b"everything until close"
        );
        let head = head_with(&[("Content-Type", "text/html")]);
        assert_eq!(frame_body(&head, b"rest").unwrap(), b"rest");
    }

    #[test]
    fn should_frame_empty_bodies() {
        let head = head_with(&[("Content-Length", "0")]);
        assert_eq!(frame_body(&head, b"").unwrap(), Vec::<u8>::new());
        let head = head_with(&[]);
        assert_eq!(frame_body(&head, b"").unwrap(), Vec::<u8>::new());
    }

    // -- doctests live on the public API (lib.rs re-exports) -----------------
}
