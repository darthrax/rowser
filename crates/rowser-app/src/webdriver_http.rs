//! The from-scratch minimal HTTP/1.1 codec for the WebDriver endpoint
//! (leg 168 — the charter P1 control plane, D49/D176): the request
//! parse + the response serialization over the WebDriver wire.
//!
//! The shape follows the D96/D97 Tier-C precedent (the WebSocket frame
//! codec + the handshake) and the D175 from-scratch JSON layer: a small
//! from-scratch layer, no HTTP crate — the loopback WebDriver v0 needs
//! a request line + headers + a `Content-Length` body + a JSON response,
//! nothing more (the full HTTP stack — chunked bodies, pipelining
//! queues, persistent-connection tuning — rides recorded refinements).
//!
//! The parse is incremental + fail-closed (the D56/D57 posture): a
//! partial frame rides [`HttpParse::Incomplete`] (the buffer waits for
//! the next pump's bytes), a malformed frame rides the
//! [`HttpError`] taxonomy (the transport answers 400 + closes), and
//! the body is gated at [`WEBDRIVER_MAX_BODY`] before any wait (the
//! AGENTS.md payload-size discipline — the D175 buffer-cap sibling).
//!
//! Header names lowercase at parse time (the HTTP case-insensitivity
//! rule — one lowercase model, the D120 attribute-name precedent); the
//! `Connection` posture rides as a boolean (the keep-alive default +
//! the `close` token gate).

use std::fmt;

/// The per-body read bound (leg 168 — the AGENTS.md payload-size
/// discipline): a request whose `Content-Length` exceeds it fails
/// closed before any wait (the D175 1 MiB session-cap sibling).
pub(crate) const WEBDRIVER_MAX_BODY: usize = 1 << 20;

/// The fail-closed parse-error taxonomy (the D56/D57 posture — every
/// malformed frame rides a named band, never a panic).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HttpError {
    /// The request line is not `METHOD SP TARGET SP VERSION`.
    MalformedRequestLine,
    /// The version is not `HTTP/1.0` or `HTTP/1.1`.
    UnsupportedVersion,
    /// A header line carries no name or no colon.
    MalformedHeader,
    /// A `Content-Length` value is not a whole non-negative number.
    InvalidContentLength,
    /// Duplicate `Content-Length` values disagree (the ambiguity gate —
    /// the request-smuggling shape fails closed).
    ConflictingContentLength,
    /// The `Content-Length` exceeds [`WEBDRIVER_MAX_BODY`].
    BodyTooLarge,
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedRequestLine => write!(f, "the request line is malformed"),
            Self::UnsupportedVersion => write!(f, "the HTTP version is not supported"),
            Self::MalformedHeader => write!(f, "a header line is malformed"),
            Self::InvalidContentLength => write!(f, "the Content-Length is not a valid number"),
            Self::ConflictingContentLength => {
                write!(f, "the Content-Length values conflict")
            }
            Self::BodyTooLarge => write!(f, "the request body exceeds the cap"),
        }
    }
}

/// One parsed HTTP request (the v0 shape — the method + the origin-form
/// target + the lowercased header names + the body + the connection
/// posture).
#[derive(Clone, Debug)]
pub(crate) struct HttpRequest {
    /// The method token (uppercase ASCII — the parse gate).
    pub method: String,
    /// The origin-form target (always starts with `/`).
    pub target: String,
    /// The header entries (the names lowercased at parse time).
    // The header vocabulary rides the wire-honesty pins; the v0 router
    // gates no headers (the recorded refinement — the control_json
    // read-vocabulary precedent, the bin-crate dead-code class).
    #[allow(dead_code)] // the header vocabulary rides the pins
    headers: Vec<(String, String)>,
    /// The `Content-Length` body (empty when the header is absent).
    pub body: Vec<u8>,
    /// Whether the client asked for the connection to close after the
    /// response (the `Connection: close` token gate).
    pub connection_close: bool,
}

impl HttpRequest {
    /// The first header value under `name` (the ASCII
    /// case-insensitive lookup — the names ride lowercased, the query
    /// folds; the D66/D90 `header()` shape).
    // The header vocabulary rides the wire-honesty pins; the v0 router
    // gates no headers (the recorded refinement — the control_json
    // read-vocabulary precedent, the bin-crate dead-code class).
    #[allow(dead_code)] // the header vocabulary rides the pins
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(header_name, _)| *header_name == name)
            .map(|(_, value)| value.as_str())
    }
}

/// The incremental parse outcome: a partial frame waits for the next
/// pump's bytes; a complete frame rides the request + the consumed
/// length (the keep-alive loop consumes the prefix); a malformed frame
/// rides the fail-closed taxonomy.
#[derive(Debug)]
pub(crate) enum HttpParse {
    /// The buffer has not yet carried a complete frame.
    Incomplete,
    /// A complete request rides (the consumed length covers the request
    /// line + the headers + the body).
    Complete {
        /// The parsed request.
        request: HttpRequest,
        /// The bytes the request consumed (the keep-alive loop drains).
        consumed: usize,
    },
    /// The frame is malformed (the transport answers 400 + closes).
    Invalid(HttpError),
}

/// Parses one request from the buffer (the incremental shape — the
/// header end rides the `\r\n\r\n` scan, the body rides the
/// `Content-Length`; a partial frame rides [`HttpParse::Incomplete`]).
pub(crate) fn parse_request(buf: &[u8]) -> HttpParse {
    let Some(header_end) = buf.windows(4).position(|window| window == b"\r\n\r\n") else {
        return HttpParse::Incomplete;
    };
    let head = &buf[..header_end];
    let lines: Vec<&[u8]> = split_crlf(head);
    let mut lines = lines.into_iter();
    // The request line: exactly three space-separated tokens.
    let Some(request_line) = lines.next() else {
        return HttpParse::Invalid(HttpError::MalformedRequestLine);
    };
    let parts: Vec<&[u8]> = request_line.split(|byte| *byte == b' ').collect();
    if parts.len() != 3 {
        return HttpParse::Invalid(HttpError::MalformedRequestLine);
    }
    let method = parts[0];
    if method.is_empty() || !method.iter().all(|byte| byte.is_ascii_uppercase()) {
        return HttpParse::Invalid(HttpError::MalformedRequestLine);
    }
    let target = parts[1];
    if target.is_empty() || target[0] != b'/' || !target.iter().all(u8::is_ascii) {
        return HttpParse::Invalid(HttpError::MalformedRequestLine);
    }
    let version = parts[2];
    if version != b"HTTP/1.1" && version != b"HTTP/1.0" {
        return HttpParse::Invalid(HttpError::UnsupportedVersion);
    }
    // The header lines (the names lowercase; the `Content-Length` +
    // `Connection` gates ride).
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_lengths: Vec<usize> = Vec::new();
    let mut connection_close = false;
    for line in lines {
        let Some(colon) = line.iter().position(|byte| *byte == b':') else {
            return HttpParse::Invalid(HttpError::MalformedHeader);
        };
        let name_bytes = &line[..colon];
        if name_bytes.is_empty() || !name_bytes.iter().all(|byte| byte.is_ascii_graphic()) {
            return HttpParse::Invalid(HttpError::MalformedHeader);
        }
        // The ASCII-graphic gate keeps the UTF-8 conversion lossless.
        let name = String::from_utf8_lossy(name_bytes).to_ascii_lowercase();
        let value_bytes = trim_ascii_whitespace(&line[colon + 1..]);
        let Ok(value) = std::str::from_utf8(value_bytes) else {
            return HttpParse::Invalid(HttpError::MalformedHeader);
        };
        if name == "content-length" {
            let Ok(length) = parse_content_length(value) else {
                return HttpParse::Invalid(HttpError::InvalidContentLength);
            };
            content_lengths.push(length);
        } else if name == "connection"
            && value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("close"))
        {
            connection_close = true;
        }
        headers.push((name, value.to_owned()));
    }
    // The body gate: the duplicates must agree; the cap fails closed
    // before any wait.
    let content_length = match content_lengths.len() {
        0 => 0,
        1 => content_lengths[0],
        _ => {
            if content_lengths.windows(2).all(|pair| pair[0] == pair[1]) {
                content_lengths[0]
            } else {
                return HttpParse::Invalid(HttpError::ConflictingContentLength);
            }
        }
    };
    if content_length > WEBDRIVER_MAX_BODY {
        return HttpParse::Invalid(HttpError::BodyTooLarge);
    }
    let body_start = header_end + 4;
    if buf.len() < body_start + content_length {
        return HttpParse::Incomplete;
    }
    let body = buf[body_start..body_start + content_length].to_vec();
    HttpParse::Complete {
        request: HttpRequest {
            method: String::from_utf8_lossy(method).into_owned(),
            target: String::from_utf8_lossy(target).into_owned(),
            headers,
            body,
            connection_close,
        },
        consumed: body_start + content_length,
    }
}

/// Splits the header block on the `\r\n` sequence (the HTTP line
/// discipline — the last line may ride unterminated; the empty head
/// rides one empty line, which the request-line gate fails closed).
fn split_crlf(bytes: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut rest = bytes;
    loop {
        match rest.windows(2).position(|window| window == b"\r\n") {
            Some(position) => {
                lines.push(&rest[..position]);
                rest = &rest[position + 2..];
            }
            None => {
                lines.push(rest);
                break;
            }
        }
    }
    lines
}

/// Parses one `Content-Length` value: whole ASCII digits only (the
/// `+`/`-`/whitespace/overflow shapes fail closed).
fn parse_content_length(value: &str) -> Result<usize, ()> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    value.parse().map_err(|_| ())
}

/// Trims the ASCII whitespace from both ends (the header-value shape).
fn trim_ascii_whitespace(bytes: &[u8]) -> &[u8] {
    let is_whitespace = |byte: &u8| byte.is_ascii_whitespace();
    let start = bytes
        .iter()
        .position(|byte| !is_whitespace(byte))
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !is_whitespace(byte))
        .map(|position| position + 1)
        .unwrap_or(start);
    &bytes[start..end]
}

/// One serialized HTTP response (the status + the JSON body — the
/// WebDriver wire shape).
#[derive(Clone, Debug)]
pub(crate) struct HttpResponse {
    /// The HTTP status code.
    pub status: u16,
    /// The JSON body bytes.
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Serializes the response (the status line + the content headers +
    /// the CRLF discipline; `close` rides the `Connection` header — the
    /// keep-alive default otherwise).
    pub fn to_bytes(&self, close: bool) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(
            format!(
                "HTTP/1.1 {} {}\r\n",
                self.status,
                reason_phrase(self.status)
            )
            .as_bytes(),
        );
        out.extend_from_slice(b"Content-Type: application/json; charset=utf-8\r\n");
        out.extend_from_slice(format!("Content-Length: {}\r\n", self.body.len()).as_bytes());
        out.extend_from_slice(if close {
            b"Connection: close\r\n"
        } else {
            b"Connection: keep-alive\r\n"
        });
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&self.body);
        out
    }
}

/// The status reason phrase (the v0 set — the WebDriver wire's bands;
/// an unlisted status rides the generic shape).
pub(crate) fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        // The MCP Streamable HTTP transport's notification band (leg
        // 176 — D184): the 202 rides with no body.
        202 => "Accepted",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_parse_a_simple_get_request_when_the_frame_is_complete() {
        let input = b"GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        match parse_request(input) {
            HttpParse::Complete { request, consumed } => {
                assert_eq!(consumed, input.len());
                assert_eq!(request.method, "GET");
                assert_eq!(request.target, "/status");
                assert_eq!(request.header("host"), Some("127.0.0.1"));
                assert!(request.body.is_empty());
                assert!(!request.connection_close);
            }
            other => panic!("expected a complete request, got {other:?}"),
        }
    }

    #[test]
    fn should_parse_a_post_request_with_a_content_length_body() {
        let body = b"{\"a\": 1, \"b\"}";
        let mut input = Vec::new();
        input.extend_from_slice(b"POST /session HTTP/1.1\r\n");
        input.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        input.extend_from_slice(body);
        match parse_request(&input) {
            HttpParse::Complete { request, consumed } => {
                assert_eq!(consumed, input.len());
                assert_eq!(request.method, "POST");
                assert_eq!(request.target, "/session");
                assert_eq!(request.body, body);
            }
            other => panic!("expected a complete request, got {other:?}"),
        }
    }

    #[test]
    fn should_lowercase_header_names_when_parsing() {
        let input = b"GET /status HTTP/1.1\r\nHOST: x\r\nAcCePt: */*\r\n\r\n";
        match parse_request(input) {
            HttpParse::Complete { request, .. } => {
                assert_eq!(request.header("host"), Some("x"));
                assert_eq!(request.header("HOST"), Some("x"));
                assert_eq!(request.header("accept"), Some("*/*"));
                assert_eq!(request.header("missing"), None);
            }
            other => panic!("expected a complete request, got {other:?}"),
        }
    }

    #[test]
    fn should_report_incomplete_when_the_headers_are_partial() {
        assert!(matches!(
            parse_request(b"GET /status HTTP/1.1\r\nHost"),
            HttpParse::Incomplete
        ));
        assert!(matches!(parse_request(b""), HttpParse::Incomplete));
        assert!(matches!(
            parse_request(b"GET /status HTTP/1.1\r\n"),
            HttpParse::Incomplete
        ));
    }

    #[test]
    fn should_report_incomplete_when_the_body_is_partial() {
        let input = b"POST /session HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc";
        assert!(matches!(parse_request(input), HttpParse::Incomplete));
    }

    #[test]
    fn should_fail_closed_when_the_request_line_is_malformed() {
        assert!(matches!(
            parse_request(b"GARBAGE\r\n\r\n"),
            HttpParse::Invalid(HttpError::MalformedRequestLine)
        ));
        assert!(matches!(
            parse_request(b"GET /\r\n\r\n"),
            HttpParse::Invalid(HttpError::MalformedRequestLine)
        ));
        assert!(matches!(
            parse_request(b"GET  / HTTP/1.1\r\n\r\n"),
            HttpParse::Invalid(HttpError::MalformedRequestLine)
        ));
        assert!(matches!(
            parse_request(b"get / HTTP/1.1\r\n\r\n"),
            HttpParse::Invalid(HttpError::MalformedRequestLine)
        ));
        assert!(matches!(
            parse_request(b"GET /x HTTP/1.1 extra\r\n\r\n"),
            HttpParse::Invalid(HttpError::MalformedRequestLine)
        ));
    }

    #[test]
    fn should_fail_closed_when_the_version_is_unsupported() {
        assert!(matches!(
            parse_request(b"GET / HTTP/2\r\n\r\n"),
            HttpParse::Invalid(HttpError::UnsupportedVersion)
        ));
        assert!(matches!(
            parse_request(b"GET / http/1.1\r\n\r\n"),
            HttpParse::Invalid(HttpError::UnsupportedVersion)
        ));
    }

    #[test]
    fn should_accept_http_1_0_when_the_version_rides() {
        assert!(matches!(
            parse_request(b"GET /status HTTP/1.0\r\n\r\n"),
            HttpParse::Complete { .. }
        ));
    }

    #[test]
    fn should_fail_closed_when_a_header_line_lacks_a_colon() {
        assert!(matches!(
            parse_request(b"GET / HTTP/1.1\r\nBadHeader\r\n\r\n"),
            HttpParse::Invalid(HttpError::MalformedHeader)
        ));
        assert!(matches!(
            parse_request(b"GET / HTTP/1.1\r\n: novalue\r\n\r\n"),
            HttpParse::Invalid(HttpError::MalformedHeader)
        ));
    }

    #[test]
    fn should_fail_closed_when_content_length_is_not_a_number() {
        assert!(matches!(
            parse_request(b"POST /x HTTP/1.1\r\nContent-Length: abc\r\n\r\n"),
            HttpParse::Invalid(HttpError::InvalidContentLength)
        ));
        assert!(matches!(
            parse_request(b"POST /x HTTP/1.1\r\nContent-Length: -1\r\n\r\n"),
            HttpParse::Invalid(HttpError::InvalidContentLength)
        ));
        assert!(matches!(
            parse_request(b"POST /x HTTP/1.1\r\nContent-Length: 5x\r\n\r\n"),
            HttpParse::Invalid(HttpError::InvalidContentLength)
        ));
    }

    #[test]
    fn should_fail_closed_when_content_length_conflicts() {
        let input = b"POST /x HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n";
        assert!(matches!(
            parse_request(input),
            HttpParse::Invalid(HttpError::ConflictingContentLength)
        ));
        // Identical duplicates agree (the lenient shape).
        let input = b"POST /x HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\nab";
        assert!(matches!(parse_request(input), HttpParse::Complete { .. }));
    }

    #[test]
    fn should_fail_closed_when_the_body_exceeds_the_cap() {
        let input = format!(
            "POST /x HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            WEBDRIVER_MAX_BODY + 1
        );
        assert!(matches!(
            parse_request(input.as_bytes()),
            HttpParse::Invalid(HttpError::BodyTooLarge)
        ));
    }

    #[test]
    fn should_read_the_connection_close_posture() {
        let close = parse_request(b"GET / HTTP/1.1\r\nConnection: close\r\n\r\n");
        assert!(matches!(close, HttpParse::Complete { .. }));
        if let HttpParse::Complete { request, .. } = close {
            assert!(request.connection_close);
        }
        let close_upper = parse_request(b"GET / HTTP/1.1\r\nConnection: CLOSE\r\n\r\n");
        if let HttpParse::Complete { request, .. } = close_upper {
            assert!(request.connection_close);
        }
        let keep_alive = parse_request(b"GET / HTTP/1.1\r\nConnection: keep-alive\r\n\r\n");
        if let HttpParse::Complete { request, .. } = keep_alive {
            assert!(!request.connection_close);
        }
        let list = parse_request(b"GET / HTTP/1.1\r\nConnection: chunked, close\r\n\r\n");
        if let HttpParse::Complete { request, .. } = list {
            assert!(request.connection_close);
        }
    }

    #[test]
    fn should_serialize_the_response_when_the_bytes_are_built() {
        let response = HttpResponse {
            status: 200,
            body: b"{}".to_vec(),
        };
        let bytes = response.to_bytes(false);
        let expected = b"HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\n{}".to_vec();
        assert_eq!(bytes, expected);
    }

    #[test]
    fn should_serialize_the_close_connection_shape() {
        let response = HttpResponse {
            status: 404,
            body: b"{}".to_vec(),
        };
        let bytes = response.to_bytes(true);
        let expected = b"HTTP/1.1 404 Not Found\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_vec();
        assert_eq!(bytes, expected);
    }

    #[test]
    fn should_report_the_status_reasons_for_the_v0_set() {
        assert_eq!(reason_phrase(200), "OK");
        assert_eq!(reason_phrase(400), "Bad Request");
        assert_eq!(reason_phrase(404), "Not Found");
        assert_eq!(reason_phrase(405), "Method Not Allowed");
        assert_eq!(reason_phrase(500), "Internal Server Error");
        assert_eq!(reason_phrase(599), "Status");
    }
}
