//! HTTP message model: methods, requests, responses, and the net error taxonomy.

use std::fmt;

use crate::UrlError;

/// An HTTP request method (the common set plus an open `Other` escape).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    /// `GET`.
    Get,
    /// `HEAD`.
    Head,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `DELETE`.
    Delete,
    /// `OPTIONS`.
    Options,
    /// `PATCH`.
    Patch,
    /// Any other method token, carried verbatim.
    Other(String),
}

impl Method {
    /// The method token as it appears on the wire.
    pub fn as_str(&self) -> &str {
        match self {
            Method::Get => "GET",
            Method::Head => "HEAD",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
            Method::Options => "OPTIONS",
            Method::Patch => "PATCH",
            Method::Other(token) => token,
        }
    }

    /// Is the method safe (RFC 7231 — GET/HEAD/OPTIONS/TRACE)? The
    /// SameSite Lax rule (leg 77, D85) rides it: a cross-site top-level
    /// navigation carries the Lax cookie only for a safe method. The
    /// `Other` escape never counts as safe in v0 — an unlisted token
    /// (including `TRACE`) fail-closes (the boundary posture).
    pub fn is_safe(&self) -> bool {
        matches!(self, Method::Get | Method::Head | Method::Options)
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An HTTP request: method, target URL, ordered header pairs, and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The request method.
    pub method: Method,
    /// The target URL (the fragment is client-side only and never rides the wire).
    pub url: crate::Url,
    /// The header pairs in insertion order (names keep their case).
    pub headers: Vec<(String, String)>,
    /// The request body (empty for the common no-body methods).
    pub body: Vec<u8>,
}

impl Request {
    /// A request with the given method, no headers, and no body.
    pub fn new(method: Method, url: crate::Url) -> Request {
        Request {
            method,
            url,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// A `GET` request.
    pub fn get(url: crate::Url) -> Request {
        Request::new(Method::Get, url)
    }

    /// A `POST` request with a body.
    pub fn post(url: crate::Url, body: Vec<u8>) -> Request {
        Request {
            method: Method::Post,
            url,
            headers: Vec::new(),
            body,
        }
    }

    /// Look up a header by name (ASCII case-insensitive, first match).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Set a header: replace the first case-insensitive match in place, or
    /// append it when absent.
    pub fn set_header(&mut self, name: &str, value: impl Into<String>) {
        match self
            .headers
            .iter_mut()
            .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
        {
            Some(entry) => entry.1 = value.into(),
            None => self.headers.push((name.to_string(), value.into())),
        }
    }
}

/// An HTTP response: status, ordered header pairs, body, and the URL it was
/// fetched from (set by the client — the wire codec produces no URL).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// The status code (e.g. 200).
    pub status: u16,
    /// The header pairs in wire order (names keep their case).
    pub headers: Vec<(String, String)>,
    /// The framed body bytes.
    pub body: Vec<u8>,
    /// The URL this response was fetched from (the final hop after redirects).
    pub url: crate::Url,
}

impl Response {
    /// Look up a header by name (ASCII case-insensitive, first match).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Whether the status is a success (2xx).
    pub fn is_success(&self) -> bool {
        (200..=299).contains(&self.status)
    }

    /// Whether the status is a redirect the v0 policy follows
    /// (301/302/303/307/308; 300/304 are not).
    pub fn is_redirect(&self) -> bool {
        matches!(self.status, 301 | 302 | 303 | 307 | 308)
    }
}

/// Why a net operation failed (the fail-closed taxonomy, D65/D66 posture).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    /// A URL could not be parsed or resolved.
    Url(UrlError),
    /// The connector failed (message carried for reporting).
    Connector(String),
    /// The response did not start with a valid `HTTP/` status line.
    MalformedStatusLine,
    /// A header line was malformed (missing colon, empty/invalid name,
    /// control characters in the value), or the head had no blank-line
    /// terminator.
    MalformedHeader(String),
    /// `Content-Length` was not a valid decimal.
    InvalidContentLength(String),
    /// `Transfer-Encoding` was not exactly `chunked` (v0 subset).
    UnsupportedTransferEncoding(String),
    /// A chunked body was malformed (bad size, truncated chunk, missing CRLF).
    MalformedChunkedBody(String),
    /// The body was shorter than `Content-Length` promised.
    BodyLengthMismatch {
        /// The length `Content-Length` promised.
        expected: u64,
        /// The bytes actually available.
        actual: usize,
    },
    /// The redirect chain exceeded the hop limit.
    TooManyRedirects {
        /// The hop limit that was exceeded.
        limit: usize,
    },
    /// The message ended before the head terminator (incomplete stream).
    IncompleteMessage,
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::Url(error) => write!(f, "URL error: {error}"),
            NetError::Connector(message) => write!(f, "connector failure: {message}"),
            NetError::MalformedStatusLine => f.write_str("malformed HTTP status line"),
            NetError::MalformedHeader(detail) => write!(f, "malformed HTTP header: {detail}"),
            NetError::InvalidContentLength(value) => {
                write!(f, "invalid Content-Length: {value}")
            }
            NetError::UnsupportedTransferEncoding(value) => {
                write!(f, "unsupported Transfer-Encoding: {value}")
            }
            NetError::MalformedChunkedBody(detail) => {
                write!(f, "malformed chunked body: {detail}")
            }
            NetError::BodyLengthMismatch { expected, actual } => {
                write!(
                    f,
                    "body length mismatch: expected {expected} bytes, got {actual}"
                )
            }
            NetError::TooManyRedirects { limit } => {
                write!(f, "too many redirects (limit {limit})")
            }
            NetError::IncompleteMessage => f.write_str("incomplete HTTP message"),
        }
    }
}

impl std::error::Error for NetError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Url, UrlError};

    #[test]
    fn should_build_get_request_with_empty_headers_and_body() {
        let url = Url::parse("http://example.com/").unwrap();
        let request = Request::get(url.clone());
        assert_eq!(request.method, Method::Get);
        assert_eq!(request.url, url);
        assert!(request.headers.is_empty());
        assert!(request.body.is_empty());
    }

    #[test]
    fn should_build_post_request_with_body() {
        let url = Url::parse("http://example.com/post").unwrap();
        let request = Request::post(url.clone(), b"a=1".to_vec());
        assert_eq!(request.method, Method::Post);
        assert_eq!(request.body, b"a=1");
    }

    #[test]
    fn should_lookup_header_case_insensitively() {
        let mut request = Request::get(Url::parse("http://a.com/").unwrap());
        request.set_header("X-Custom", "value".to_string());
        assert_eq!(request.header("x-custom"), Some("value"));
        assert_eq!(request.header("X-CUSTOM"), Some("value"));
        assert_eq!(request.header("missing"), None);
    }

    #[test]
    fn should_replace_header_in_place_on_set() {
        let mut request = Request::get(Url::parse("http://a.com/").unwrap());
        request.set_header("Accept", "text/html".to_string());
        request.set_header("X-Other", "1".to_string());
        request.set_header("accept", "application/json".to_string());
        assert_eq!(request.headers.len(), 2);
        assert_eq!(
            request.headers[0],
            ("Accept".to_string(), "application/json".to_string())
        );
        assert_eq!(request.header("accept"), Some("application/json"));
    }

    #[test]
    fn should_display_method_tokens() {
        assert_eq!(Method::Get.as_str(), "GET");
        assert_eq!(Method::Head.as_str(), "HEAD");
        assert_eq!(Method::Post.as_str(), "POST");
        assert_eq!(Method::Put.as_str(), "PUT");
        assert_eq!(Method::Delete.as_str(), "DELETE");
        assert_eq!(Method::Options.as_str(), "OPTIONS");
        assert_eq!(Method::Patch.as_str(), "PATCH");
        assert_eq!(Method::Other("PROPFIND".to_string()).as_str(), "PROPFIND");
        assert_eq!(Method::Get.to_string(), "GET");
    }

    #[test]
    fn should_report_success_status() {
        let url = Url::parse("http://a.com/").unwrap();
        let response = |status: u16| Response {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            url: url.clone(),
        };
        assert!(response(200).is_success());
        assert!(response(204).is_success());
        assert!(response(299).is_success());
        assert!(!response(199).is_success());
        assert!(!response(301).is_success());
        assert!(!response(404).is_success());
        assert!(!response(500).is_success());
    }

    #[test]
    fn should_report_redirect_status() {
        let url = Url::parse("http://a.com/").unwrap();
        let response = |status: u16| Response {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            url: url.clone(),
        };
        for status in [301u16, 302, 303, 307, 308] {
            assert!(response(status).is_redirect(), "{status} is a redirect");
        }
        for status in [300u16, 304, 305, 306, 310, 200, 404] {
            assert!(
                !response(status).is_redirect(),
                "{status} is not a redirect"
            );
        }
    }

    #[test]
    fn should_lookup_response_header_case_insensitively() {
        let response = Response {
            status: 200,
            headers: vec![("Content-Type".to_string(), "text/html".to_string())],
            body: Vec::new(),
            url: Url::parse("http://a.com/").unwrap(),
        };
        assert_eq!(response.header("content-type"), Some("text/html"));
        assert_eq!(response.header("CONTENT-TYPE"), Some("text/html"));
        assert_eq!(response.header("missing"), None);
    }

    #[test]
    fn should_format_net_errors() {
        assert_eq!(
            NetError::Url(UrlError::Empty).to_string(),
            "URL error: empty URL"
        );
        assert_eq!(
            NetError::Connector("connection reset".to_string()).to_string(),
            "connector failure: connection reset"
        );
        assert_eq!(
            NetError::MalformedStatusLine.to_string(),
            "malformed HTTP status line"
        );
        assert_eq!(
            NetError::MalformedHeader("bad name".to_string()).to_string(),
            "malformed HTTP header: bad name"
        );
        assert_eq!(
            NetError::InvalidContentLength("abc".to_string()).to_string(),
            "invalid Content-Length: abc"
        );
        assert_eq!(
            NetError::UnsupportedTransferEncoding("gzip".to_string()).to_string(),
            "unsupported Transfer-Encoding: gzip"
        );
        assert_eq!(
            NetError::MalformedChunkedBody("bad chunk".to_string()).to_string(),
            "malformed chunked body: bad chunk"
        );
        assert_eq!(
            NetError::BodyLengthMismatch {
                expected: 10,
                actual: 3
            }
            .to_string(),
            "body length mismatch: expected 10 bytes, got 3"
        );
        assert_eq!(
            NetError::TooManyRedirects { limit: 20 }.to_string(),
            "too many redirects (limit 20)"
        );
        assert_eq!(
            NetError::IncompleteMessage.to_string(),
            "incomplete HTTP message"
        );
    }
}
