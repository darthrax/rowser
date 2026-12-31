//! URL model: parse, resolve, serialize (WHATWG-inspired v0 subset).
//!
//! The URL is the net stack's addressing primitive — every later module
//! (transport, redirects, cache keys) builds on it. The parser is
//! **fail-closed** (the workspace posture): malformed input is an error, not
//! a recovery, unlike the HTML parser's infallible posture (D32) — URLs are
//! machine-constructed here, not scraped from hostile markup.
//!
//! v0 scope: hierarchical URLs only (`scheme://[userinfo@]host[:port]
//! /path?query#fragment`); opaque schemes (`mailto:`), `file:`, and IPv6
//! literals are recorded refinements (docs/decisions.md D65). The userinfo
//! components ride the D123 shape (the last-`@` authority split, the
//! first-`:` username/password split, the userinfo percent-encode set +
//! the >0x7E UTF-8 encoding — the probe-measured browser posture).

use std::fmt;

/// A parsed hierarchical URL (WHATWG-inspired v0 subset).
///
/// All fields are normalized at parse time: the scheme and host are ASCII
/// lowercase (percent-escapes in the host keep their case), the path is
/// absolute (empty parses to `/`), an empty port parses to [`None`]
/// (browser semantics), and the userinfo components are percent-encoded
/// (the userinfo percent-encode set + the >0x7E UTF-8 encoding; existing
/// escapes keep their case — the D123 probe-measured shape).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    /// The scheme, ASCII lowercase, without the colon (e.g. `https`).
    pub scheme: String,
    /// The userinfo username, percent-encoded at parse time (the userinfo
    /// percent-encode set + the >0x7E UTF-8 encoding; existing escapes
    /// keep their case). Empty when the URL carries no userinfo (D123).
    pub username: String,
    /// The userinfo password, percent-encoded like [`Url::username`];
    /// empty when absent or when the userinfo carried no colon (D123).
    pub password: String,
    /// The host, ASCII lowercase; percent-escapes keep their case.
    pub host: String,
    /// The explicit port, if any (an empty port parses to `None`).
    pub port: Option<u16>,
    /// The absolute path (always starts with `/`; empty parses to `/`).
    pub path: String,
    /// The raw query string after `?`, if `?` was present (empty allowed).
    pub query: Option<String>,
    /// The raw fragment after `#`, if `#` was present (empty allowed).
    pub fragment: Option<String>,
}

/// Why a URL string could not be parsed (fail-closed taxonomy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlError {
    /// The input was empty.
    Empty,
    /// No `:` separator — no scheme at all.
    MissingScheme,
    /// The scheme was empty or carried a character outside the scheme
    /// production (`alpha / digit / + / - / .`).
    InvalidScheme,
    /// A hierarchical URL requires `//` after the scheme.
    MissingAuthority,
    /// The authority's host part was empty or carried an invalid character
    /// (including a malformed percent-escape).
    InvalidHost,
    /// The port was not a valid `u16` decimal.
    InvalidPort,
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UrlError::Empty => f.write_str("empty URL"),
            UrlError::MissingScheme => f.write_str("URL has no scheme"),
            UrlError::InvalidScheme => f.write_str("URL has an invalid scheme"),
            UrlError::MissingAuthority => f.write_str("URL is missing the // authority"),
            UrlError::InvalidHost => f.write_str("URL has an invalid host"),
            UrlError::InvalidPort => f.write_str("URL has an invalid port"),
        }
    }
}

impl std::error::Error for UrlError {}

/// Is `c` a valid scheme character (scheme production, per WHATWG)?
/// Crate-visible: the CSP parser (D82) validates scheme-source tokens
/// against the same production.
pub(crate) fn is_scheme_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
}

/// Is `scheme` a valid URL scheme — non-empty with every character in the
/// scheme production? Public so the realm-side `URL` setter surface (D124)
/// validates a protocol value against the same production the parser
/// rides — one scheme model across parse and set. (The WHATWG production
/// also requires an ASCII-letter first character; the parser's check is
/// the lenient shape both ride — the divergence is recorded, D124.)
pub fn is_valid_scheme(scheme: &str) -> bool {
    !scheme.is_empty() && scheme.chars().all(is_scheme_char)
}

/// Validate and normalize a host part: non-empty, allowed characters only,
/// ASCII lowercase outside percent-escapes (which keep their case).
/// Public so the realm-side `URL` setter surface (D124) normalizes a
/// hostname value through the same single source the parser rides.
pub fn normalize_host(raw: &str) -> Result<String, UrlError> {
    if raw.is_empty() {
        return Err(UrlError::InvalidHost);
    }
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                // A percent-escape must be `%` followed by two hex digits;
                // the escape's case is kept (WHATWG posture).
                if i + 2 >= bytes.len()
                    || !bytes[i + 1].is_ascii_hexdigit()
                    || !bytes[i + 2].is_ascii_hexdigit()
                {
                    return Err(UrlError::InvalidHost);
                }
                out.push('%');
                out.push(bytes[i + 1] as char);
                out.push(bytes[i + 2] as char);
                i += 3;
            }
            b if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_') => {
                out.push((b as char).to_ascii_lowercase());
                i += 1;
            }
            _ => return Err(UrlError::InvalidHost),
        }
    }
    Ok(out)
}

/// Is `c` a member of the userinfo percent-encode set (WHATWG §2.3: the
/// C0 controls, space, and the punctuation that cannot ride a userinfo
/// component unencoded)?
fn is_userinfo_percent_encode_set(c: char) -> bool {
    matches!(
        c,
        '\u{0}'
            ..='\u{1F}'
                | ' '
                | '"'
                | '#'
                | '<'
                | '>'
                | '?'
                | '`'
                | '{'
                | '}'
                | '/'
                | ':'
                | ';'
                | '='
                | '@'
                | '['
                | '\\'
                | ']'
                | '^'
                | '|'
    )
}

/// Percent-encode one userinfo component (the D123 probe-measured
/// browser shape): a set member or a character above U+007E rides as
/// UTF-8 percent-escapes (uppercase hex); everything else — including
/// existing (valid or malformed) percent-escapes — rides as given (the
/// host's escape validation is host-only, recorded). Public so the
/// realm-side `URL` setter surface (D124) encodes a username/password
/// value through the same single source the parser rides.
pub fn percent_encode_userinfo_part(part: &str) -> String {
    const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(part.len());
    for c in part.chars() {
        if is_userinfo_percent_encode_set(c) || c > '\u{7E}' {
            let mut buf = [0u8; 4];
            for byte in c.encode_utf8(&mut buf).as_bytes() {
                out.push('%');
                out.push(HEX_UPPER[(byte >> 4) as usize] as char);
                out.push(HEX_UPPER[(byte & 0x0F) as usize] as char);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Split an authority's userinfo off it (the D123 probe-measured
/// browser shape): the **last** `@` separates the userinfo from the
/// host:port part (an `@` inside the userinfo rides as part of it and
/// percent-encodes at the component split); no `@` means no userinfo.
fn split_userinfo(authority: &str) -> (Option<&str>, &str) {
    match authority.rfind('@') {
        Some(idx) => (Some(&authority[..idx]), &authority[idx + 1..]),
        None => (None, authority),
    }
}

/// Split the userinfo component (`username[:password]`) into its
/// percent-encoded parts (the D123 probe-measured browser shape): the
/// **first** `:` separates (a later colon rides the password and
/// encodes). An empty userinfo (`@` or `:@` alone) yields two empty
/// components — the serialization presence gate drops them (the D/R2
/// probe shapes).
fn split_userinfo_components(userinfo: &str) -> (String, String) {
    let (user_part, pass_part) = match userinfo.split_once(':') {
        Some((user, pass)) => (user, pass),
        None => (userinfo, ""),
    };
    (
        percent_encode_userinfo_part(user_part),
        percent_encode_userinfo_part(pass_part),
    )
}

/// Split an authority (`host[:port]`) into its normalized parts. Public
/// so the realm-side `URL` setter surface (D124) splits a host value
/// through the same single source the parser rides.
pub fn split_authority(authority: &str) -> Result<(String, Option<u16>), UrlError> {
    match authority.find(':') {
        None => Ok((normalize_host(authority)?, None)),
        Some(idx) => {
            let host_raw = &authority[..idx];
            let port_raw = &authority[idx + 1..];
            let host = normalize_host(host_raw)?;
            let port = if port_raw.is_empty() {
                None
            } else if port_raw.bytes().all(|b| b.is_ascii_digit()) {
                Some(port_raw.parse::<u16>().map_err(|_| UrlError::InvalidPort)?)
            } else {
                return Err(UrlError::InvalidPort);
            };
            Ok((host, port))
        }
    }
}

impl Url {
    /// Parse an absolute hierarchical URL (`scheme://[userinfo@]host
    /// [:port]/path?query#fragment`). Fail-closed: see [`UrlError`].
    ///
    /// ```
    /// use rowser_net::Url;
    ///
    /// let url = Url::parse("https://example.com:8443/a/b?q=1#top").unwrap();
    /// assert_eq!(url.scheme, "https");
    /// assert_eq!(url.port, Some(8443));
    /// assert_eq!(url.path, "/a/b");
    /// assert_eq!(url.query.as_deref(), Some("q=1"));
    /// assert_eq!(url.fragment.as_deref(), Some("top"));
    ///
    /// // The userinfo components ride the D123 encoding (the last-`@`
    /// // split, the first-`:` username/password split).
    /// let url = Url::parse("https://us er:pass@example.com/").unwrap();
    /// assert_eq!(url.username, "us%20er");
    /// assert_eq!(url.password, "pass");
    /// assert_eq!(url.to_string(), "https://us%20er:pass@example.com/");
    /// ```
    pub fn parse(input: &str) -> Result<Url, UrlError> {
        if input.is_empty() {
            return Err(UrlError::Empty);
        }
        let (scheme_raw, rest) = input.split_once(':').ok_or(UrlError::MissingScheme)?;
        if !is_valid_scheme(scheme_raw) {
            return Err(UrlError::InvalidScheme);
        }
        let scheme = scheme_raw.to_ascii_lowercase();
        let rest = rest.strip_prefix("//").ok_or(UrlError::MissingAuthority)?;
        // The authority ends at the first `/`, `?`, or `#`.
        let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        // The userinfo rides ahead of the host:port part (the last-`@`
        // split — the D123 probe-measured shape); the host:port part
        // keeps the `host[:port]` normalization.
        let (userinfo, hostport) = split_userinfo(&rest[..auth_end]);
        let (host, port) = split_authority(hostport)?;
        let (username, password) = match userinfo {
            Some(raw) => split_userinfo_components(raw),
            None => (String::new(), String::new()),
        };
        let remainder = &rest[auth_end..];
        // Split the remainder into path / query / fragment at the first `#`
        // and then the first `?`.
        let (path_query, fragment) = match remainder.split_once('#') {
            Some((pq, frag)) => (pq, Some(frag.to_string())),
            None => (remainder, None),
        };
        let (path_raw, query) = match path_query.split_once('?') {
            Some((p, q)) => (p, Some(q.to_string())),
            None => (path_query, None),
        };
        // An empty path normalizes to `/` (the special-scheme rule).
        let path = if path_raw.is_empty() {
            "/".to_string()
        } else {
            path_raw.to_string()
        };
        Ok(Url {
            scheme,
            username,
            password,
            host,
            port,
            path,
            query,
            fragment,
        })
    }

    /// The default port for a scheme, if the scheme has one (browser
    /// semantics: `http` 80, `https` 443; serialization omits them).
    pub fn default_port_for_scheme(scheme: &str) -> Option<u16> {
        match scheme {
            "http" => Some(80),
            "https" => Some(443),
            _ => None,
        }
    }

    /// The Web Storage origin key (D79): the serialized origin —
    /// `scheme://host`, with the port riding only when it is not the
    /// scheme's default (the WHATWG origin-serialization shape; the parse
    /// already lowercases the scheme and host).
    ///
    /// Only `http`/`https` URLs carry an origin; every other scheme is
    /// opaque (`None`) — the storage consumer binds http(s) pages only,
    /// and file/default pages carry no `localStorage`/`sessionStorage`
    /// globals (a recorded D79 refinement).
    ///
    /// ```
    /// use rowser_net::Url;
    ///
    /// assert_eq!(
    ///     Url::parse("https://example.com:8443/a?q=1").unwrap().origin().as_deref(),
    ///     Some("https://example.com:8443"),
    /// );
    /// assert_eq!(
    ///     Url::parse("file://localhost/tmp/a.html").unwrap().origin(),
    ///     None,
    /// );
    /// ```
    pub fn origin(&self) -> Option<String> {
        if self.scheme != "http" && self.scheme != "https" {
            return None;
        }
        let port_suffix = match self.port {
            None => String::new(),
            Some(port) if Some(port) == Self::default_port_for_scheme(&self.scheme) => {
                String::new()
            }
            Some(port) => format!(":{port}"),
        };
        Some(format!("{}://{}{}", self.scheme, self.host, port_suffix))
    }

    /// Resolve a relative reference against this URL as the base (the
    /// WHATWG-relative-reference rules, v0 subset).
    ///
    /// - An empty reference yields a copy of the base **without** its
    ///   fragment (the `href=""` shape).
    /// - `#`/`?`-only references replace the fragment/query in place.
    /// - `//host/...` is scheme-relative (this URL's scheme).
    /// - A reference with its own scheme (a `:` before the first `/`)
    ///   replaces the base entirely.
    /// - Otherwise the reference path replaces the base's last segment, with
    ///   dot-segment removal; the base's query and fragment are **dropped**
    ///   unless the reference carries its own (browser behavior).
    ///
    /// ```
    /// use rowser_net::Url;
    ///
    /// let base = Url::parse("http://a.com/dir/page").unwrap();
    /// assert_eq!(base.resolve("../other").unwrap().to_string(), "http://a.com/other");
    /// ```
    pub fn resolve(&self, reference: &str) -> Result<Url, UrlError> {
        if reference.is_empty() {
            let mut base = self.clone();
            base.fragment = None;
            return Ok(base);
        }
        if let Some(after_hash) = reference.strip_prefix('#') {
            let mut base = self.clone();
            base.fragment = Some(after_hash.to_string());
            return Ok(base);
        }
        if let Some(after_q) = reference.strip_prefix('?') {
            let (q, frag) = match after_q.split_once('#') {
                Some((q, f)) => (q, Some(f.to_string())),
                None => (after_q, None),
            };
            let mut base = self.clone();
            base.query = Some(q.to_string());
            base.fragment = frag;
            return Ok(base);
        }
        if let Some(rest) = reference.strip_prefix("//") {
            // Scheme-relative: reuse the base scheme over a fresh authority.
            let rebuilt = format!("{}://{}", self.scheme, rest);
            return Url::parse(&rebuilt);
        }
        // An absolute reference carries its own scheme: a `:` before the
        // first `/` (or before any `/`/`?`/`#` at all).
        if let Some(colon) = reference.find(':') {
            let before = &reference[..colon];
            if !before.contains('/') && !before.is_empty() && before.chars().all(is_scheme_char) {
                return Url::parse(reference);
            }
        }
        // Relative path: split the reference into path / query / fragment.
        let (path_part, tail) = match reference.split_once(['?', '#']) {
            Some((p, t)) => (p, Some(t)),
            None => (reference, None),
        };
        let (query, fragment) = match tail {
            None => (None, None),
            Some(t) => {
                if let Some(after) = t.strip_prefix('?') {
                    match after.split_once('#') {
                        Some((q, f)) => (Some(q.to_string()), Some(f.to_string())),
                        None => (Some(after.to_string()), None),
                    }
                } else {
                    (None, Some(t.trim_start_matches('#').to_string()))
                }
            }
        };
        let merged = if path_part.is_empty() {
            // "?x"/"#x" shapes are handled above; an empty path here means
            // the reference was pure punctuation — keep the base's directory.
            self.directory()
        } else if path_part.starts_with('/') {
            remove_dot_segments(path_part)
        } else {
            let mut merged = self.directory();
            merged.push_str(path_part);
            remove_dot_segments(&merged)
        };
        Ok(Url {
            scheme: self.scheme.clone(),
            username: self.username.clone(),
            password: self.password.clone(),
            host: self.host.clone(),
            port: self.port,
            path: merged,
            query,
            fragment,
        })
    }

    /// The base's directory: its path up to and including the last `/`.
    fn directory(&self) -> String {
        match self.path.rfind('/') {
            Some(idx) => self.path[..=idx].to_string(),
            None => "/".to_string(),
        }
    }
}

/// Remove dot segments from a merged path (the WHATWG algorithm, v0 shape):
/// `.` drops, `..` pops, a trailing `.`/`..` keeps the trailing slash, and
/// popping past the root yields the root. Public so the realm-side `URL`
/// setter surface (D124) resolves a pathname value's dot segments through
/// the same single source the resolver rides.
pub fn remove_dot_segments(path: &str) -> String {
    let trailing = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut out: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" => {}
            "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let mut result = String::from("/");
    result.push_str(&out.join("/"));
    if trailing && !result.ends_with('/') {
        result.push('/');
    }
    result
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://", self.scheme)?;
        // The userinfo rides when either component is present; the colon
        // rides only when the password is non-empty (the D123
        // probe-measured serialization: `user:@` serializes `user@`,
        // `:pass` keeps the colon, an empty userinfo drops the `@`).
        if !self.username.is_empty() || !self.password.is_empty() {
            write!(f, "{}", self.username)?;
            if !self.password.is_empty() {
                write!(f, ":{}", self.password)?;
            }
            write!(f, "@")?;
        }
        write!(f, "{}", self.host)?;
        // The default port is omitted (browser serialization semantics).
        if let Some(port) = self.port
            && Some(port) != Url::default_port_for_scheme(&self.scheme)
        {
            write!(f, ":{port}")?;
        }
        write!(f, "{}", self.path)?;
        if let Some(query) = &self.query {
            write!(f, "?{query}")?;
        }
        if let Some(fragment) = &self.fragment {
            write!(f, "#{fragment}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Url {
        Url::parse(s).expect("parse should succeed")
    }

    #[test]
    fn should_parse_simple_url() {
        let u = parse("https://example.com/path");
        assert_eq!(u.scheme, "https");
        assert_eq!(u.host, "example.com");
        assert_eq!(u.port, None);
        assert_eq!(u.path, "/path");
        assert_eq!(u.query, None);
        assert_eq!(u.fragment, None);
    }

    #[test]
    fn should_lowercase_scheme_and_host() {
        let u = parse("HTTPS://Example.COM/x");
        assert_eq!(u.scheme, "https");
        assert_eq!(u.host, "example.com");
    }

    #[test]
    fn should_keep_explicit_port() {
        let u = parse("http://example.com:8080/");
        assert_eq!(u.port, Some(8080));
    }

    #[test]
    fn should_treat_empty_port_as_none() {
        let u = parse("http://example.com:/x");
        assert_eq!(u.port, None);
        assert_eq!(u.path, "/x");
    }

    #[test]
    fn should_parse_query_and_fragment() {
        let u = parse("http://a.com/p?q=1#f");
        assert_eq!(u.path, "/p");
        assert_eq!(u.query.as_deref(), Some("q=1"));
        assert_eq!(u.fragment.as_deref(), Some("f"));
    }

    #[test]
    fn should_parse_empty_query_and_fragment() {
        let u = parse("http://a.com/p?");
        assert_eq!(u.query.as_deref(), Some(""));
        assert_eq!(u.fragment, None);
        let u = parse("http://a.com/p#");
        assert_eq!(u.query, None);
        assert_eq!(u.fragment.as_deref(), Some(""));
    }

    #[test]
    fn should_default_empty_path_to_slash() {
        assert_eq!(parse("http://a.com").path, "/");
        let u = parse("http://a.com?x=1");
        assert_eq!(u.path, "/");
        assert_eq!(u.query.as_deref(), Some("x=1"));
    }

    #[test]
    fn should_reject_empty_input() {
        assert_eq!(Url::parse(""), Err(UrlError::Empty));
    }

    #[test]
    fn should_reject_missing_scheme() {
        assert_eq!(Url::parse("example.com/x"), Err(UrlError::MissingScheme));
    }

    #[test]
    fn should_reject_invalid_scheme() {
        assert_eq!(Url::parse(":x"), Err(UrlError::InvalidScheme));
        assert_eq!(Url::parse("ht tp://a/"), Err(UrlError::InvalidScheme));
    }

    #[test]
    fn should_reject_missing_authority() {
        assert_eq!(
            Url::parse("http:example.com/"),
            Err(UrlError::MissingAuthority)
        );
    }

    #[test]
    fn should_reject_empty_host() {
        assert_eq!(Url::parse("http:///path"), Err(UrlError::InvalidHost));
    }

    #[test]
    fn should_reject_invalid_host_chars() {
        assert_eq!(
            Url::parse("http://exa mple.com/"),
            Err(UrlError::InvalidHost)
        );
        assert_eq!(
            Url::parse("http://exa%mple.com/"),
            Err(UrlError::InvalidHost)
        );
        assert_eq!(Url::parse("http://exa%2.com/"), Err(UrlError::InvalidHost));
    }

    #[test]
    fn should_accept_host_underscores_dots_and_escapes() {
        assert_eq!(parse("http://a_b.example.com/x").host, "a_b.example.com");
        // Percent-escapes are validated but keep their case (WHATWG posture).
        assert_eq!(parse("http://%61.com/").host, "%61.com");
    }

    #[test]
    fn should_reject_invalid_port() {
        assert_eq!(Url::parse("http://a.com:80x/"), Err(UrlError::InvalidPort));
        assert_eq!(
            Url::parse("http://a.com:99999/"),
            Err(UrlError::InvalidPort)
        );
        assert_eq!(Url::parse("http://a.com:-1/"), Err(UrlError::InvalidPort));
    }

    #[test]
    fn should_resolve_relative_path() {
        let base = parse("http://a.com/dir/page");
        let r = base.resolve("other").expect("resolve");
        assert_eq!(r.to_string(), "http://a.com/dir/other");
    }

    #[test]
    fn should_resolve_dot_segments() {
        let base = parse("http://a.com/a/b/c");
        assert_eq!(
            base.resolve("../d").expect("resolve").to_string(),
            "http://a.com/a/d"
        );
        assert_eq!(
            base.resolve("./x").expect("resolve").to_string(),
            "http://a.com/a/b/x"
        );
        assert_eq!(
            base.resolve("..").expect("resolve").to_string(),
            "http://a.com/a/"
        );
    }

    #[test]
    fn should_resolve_absolute_path() {
        let base = parse("http://a.com/x/y");
        assert_eq!(
            base.resolve("/z").expect("resolve").to_string(),
            "http://a.com/z"
        );
    }

    #[test]
    fn should_resolve_past_root() {
        let base = parse("http://a.com/a/");
        assert_eq!(
            base.resolve("../../b").expect("resolve").to_string(),
            "http://a.com/b"
        );
    }

    #[test]
    fn should_resolve_query_only() {
        let base = parse("http://a.com/p?q=1");
        let r = base.resolve("?q=2").expect("resolve");
        assert_eq!(r.path, "/p");
        assert_eq!(r.query.as_deref(), Some("q=2"));
        assert_eq!(r.fragment, None);
    }

    #[test]
    fn should_resolve_fragment_only() {
        let base = parse("http://a.com/p#old");
        let r = base.resolve("#new").expect("resolve");
        assert_eq!(r.fragment.as_deref(), Some("new"));
        assert_eq!(r.path, "/p");
    }

    #[test]
    fn should_resolve_empty_reference_without_fragment() {
        let base = parse("http://a.com/p?q#f");
        let r = base.resolve("").expect("resolve");
        assert_eq!(r.path, "/p");
        assert_eq!(r.query.as_deref(), Some("q"));
        assert_eq!(r.fragment, None);
    }

    #[test]
    fn should_resolve_scheme_relative() {
        let base = parse("https://a.com/x/");
        let r = base.resolve("//b.com/y").expect("resolve");
        assert_eq!(r.to_string(), "https://b.com/y");
    }

    #[test]
    fn should_resolve_absolute_reference() {
        let base = parse("http://a.com/");
        let r = base.resolve("http://b.com:9/z").expect("resolve");
        assert_eq!(r.to_string(), "http://b.com:9/z");
    }

    #[test]
    fn should_resolve_drop_base_query_and_fragment() {
        let base = parse("http://a.com/p?q#f");
        let r = base.resolve("n").expect("resolve");
        assert_eq!(r.to_string(), "http://a.com/n");
        assert_eq!(r.query, None);
        assert_eq!(r.fragment, None);
    }

    #[test]
    fn should_resolve_invalid_reference() {
        let base = parse("http://a.com/");
        assert!(base.resolve("http://").is_err());
    }

    #[test]
    fn should_omit_default_port_when_serializing() {
        assert_eq!(parse("http://a.com:80/").to_string(), "http://a.com/");
        assert_eq!(parse("https://a.com:443/").to_string(), "https://a.com/");
        assert_eq!(
            parse("http://a.com:8080/").to_string(),
            "http://a.com:8080/"
        );
    }

    #[test]
    fn should_serialize_round_trip() {
        for s in [
            "http://a.com/",
            "https://example.com:8443/a/b?q=1#top",
            "http://a.com/p?",
            "http://a.com/p#",
        ] {
            let u = parse(s);
            let once = u.to_string();
            assert_eq!(parse(&once).to_string(), once, "round trip of {s}");
        }
    }

    #[test]
    fn should_report_default_port_per_scheme() {
        assert_eq!(Url::default_port_for_scheme("http"), Some(80));
        assert_eq!(Url::default_port_for_scheme("https"), Some(443));
        assert_eq!(Url::default_port_for_scheme("ftp"), None);
    }

    // --- The storage origin production (leg 71, D79) --------------------------
    //
    // The Web Storage origin key: scheme + host (+ a non-default port),
    // ASCII lowercase. Only http/https URLs carry an origin; every other
    // scheme is opaque (the storage consumer binds only http(s) pages).

    #[test]
    fn should_report_the_origin_for_http_and_https_urls() {
        assert_eq!(
            parse("http://a.com/x?y=1#z").origin().as_deref(),
            Some("http://a.com")
        );
        assert_eq!(
            parse("https://a.com/").origin().as_deref(),
            Some("https://a.com")
        );
        // The origin carries no path, query, or fragment.
        assert_eq!(
            parse("http://a.com:8080/deep/path?q=1").origin().as_deref(),
            Some("http://a.com:8080")
        );
    }

    #[test]
    fn should_omit_the_default_port_in_the_origin() {
        // WHATWG origin serialization: the port rides only when it is not
        // the scheme's default (the serialization posture extends).
        assert_eq!(
            parse("http://a.com:80/").origin().as_deref(),
            Some("http://a.com")
        );
        assert_eq!(
            parse("https://a.com:443/").origin().as_deref(),
            Some("https://a.com")
        );
    }

    #[test]
    fn should_report_no_origin_for_non_http_schemes() {
        // file/default pages and other schemes carry no Web Storage origin
        // (the storage consumer binds http(s) pages only).
        // (v0's hierarchical parser rejects empty hosts — `file:///...`
        // never parses; the localhost form parses and carries no origin.)
        assert_eq!(parse("file://localhost/tmp/a.html").origin(), None);
        assert_eq!(parse("ftp://a.com/").origin(), None);
        // (Non-hierarchical schemes like `data:` never parse in v0 — the
        // fail-closed parser rejects them before an origin is asked.)
    }

    #[test]
    fn should_normalize_the_origin_case() {
        // The parse lowercases the scheme and host; the origin inherits it.
        assert_eq!(
            parse("HTTP://Example.COM/x").origin().as_deref(),
            Some("http://example.com")
        );
        // Same host, different scheme: different origins.
        assert_ne!(
            parse("http://a.com/").origin(),
            parse("https://a.com/").origin()
        );
    }
}

#[cfg(test)]
mod userinfo_tests {
    // The leg-115 userinfo probe cycles settled the browser shapes (the
    // D39 measure-before-derive class — two headless chromium CLI cycles):
    // the last-`@` authority split, the first-`:` username/password split,
    // the userinfo percent-encode set (uppercase hex) + the >0x7E UTF-8
    // encoding, existing escapes riding as given, the empty-userinfo
    // absence, the colon-only-with-password serialization, the case
    // posture, the default-port omission, the origin exclusion, and the
    // resolve inheritance/drop/replace shapes.
    use super::*;

    fn parse(s: &str) -> Url {
        Url::parse(s).expect("parse should succeed")
    }

    #[test]
    fn should_parse_userinfo_into_username_and_password() {
        let u = parse("https://user:pass@example.com/a");
        assert_eq!(u.username, "user");
        assert_eq!(u.password, "pass");
        assert_eq!(u.host, "example.com");
        assert_eq!(u.path, "/a");
        // A user-only userinfo carries an empty password (the C shape).
        let u = parse("https://user@example.com/");
        assert_eq!(u.username, "user");
        assert_eq!(u.password, "");
    }

    #[test]
    fn should_split_the_authority_at_the_last_at_sign() {
        // The E/W2 probe shapes: the last `@` splits; an `@` inside the
        // userinfo rides as part of it and percent-encodes.
        let u = parse("https://a@b@example.com");
        assert_eq!(u.username, "a%40b");
        assert_eq!(u.password, "");
        assert_eq!(u.host, "example.com");
        let u = parse("https://user:pa@ss@example.com");
        assert_eq!(u.username, "user");
        assert_eq!(u.password, "pa%40ss");
    }

    #[test]
    fn should_split_the_username_at_the_first_colon() {
        // The F probe shape: a second colon rides the password (encoded).
        let u = parse("https://user:pass:extra@example.com");
        assert_eq!(u.username, "user");
        assert_eq!(u.password, "pass%3Aextra");
    }

    #[test]
    fn should_percent_encode_the_userinfo_set_members() {
        // The H/T2 probe shapes: the userinfo percent-encode set encodes
        // (uppercase hex); the existing escapes ride (the G/T shapes).
        let u = parse("https://us er|a{b}c@example.com");
        assert_eq!(u.username, "us%20er%7Ca%7Bb%7Dc");
    }

    #[test]
    fn should_percent_encode_non_ascii_userinfo_as_utf8() {
        // The U2 probe shape: a character above U+007E rides as UTF-8
        // percent-escapes (uppercase hex).
        let u = parse("https://üser@example.com");
        assert_eq!(u.username, "%C3%BCser");
    }

    #[test]
    fn should_keep_percent_escapes_in_userinfo_as_given() {
        // The G/T/S2 probe shapes: valid and malformed escapes ride as
        // given (the userinfo encoder does not validate them — the host's
        // escape validation is host-only, recorded).
        let u = parse("https://us%65r:p%61ss%zz@example.com");
        assert_eq!(u.username, "us%65r");
        assert_eq!(u.password, "p%61ss%zz");
    }

    #[test]
    fn should_treat_empty_userinfo_as_absent() {
        // The D/R2 probe shapes: an empty userinfo (with or without the
        // colon) is absent — both components read "" and the
        // serialization drops the `@`.
        let u = parse("https://@example.com/");
        assert_eq!(u.username, "");
        assert_eq!(u.password, "");
        assert_eq!(u.to_string(), "https://example.com/");
        let u = parse("https://:@example.com/");
        assert_eq!(u.username, "");
        assert_eq!(u.password, "");
        assert_eq!(u.to_string(), "https://example.com/");
    }

    #[test]
    fn should_serialize_userinfo_with_the_colon_only_when_the_password_is_present() {
        // The A/P/Q probe shapes: the colon rides only when the password
        // is non-empty (`user:@` serializes `user@`; `:pass` keeps it).
        // The leg-120 U6 shape settles the empty-user + non-empty-password
        // serialization: the browser keeps the colon (`:pass%3Aextra@`)
        // — the realm's colon-only-with-password rule aligns (the D123
        // `:@`-with-content flag closes).
        assert_eq!(
            parse("https://user:pass@example.com").to_string(),
            "https://user:pass@example.com/"
        );
        assert_eq!(
            parse("https://user:@example.com").to_string(),
            "https://user@example.com/"
        );
        assert_eq!(
            parse("https://:pass@example.com").to_string(),
            "https://:pass@example.com/"
        );
        assert_eq!(
            parse("https://:pass:extra@example.com").to_string(),
            "https://:pass%3Aextra@example.com/"
        );
    }

    #[test]
    fn should_percent_encode_del_and_c1_userinfo_as_utf8() {
        // The leg-120 D1–D4 probe shapes settle the DEL (U+007F) userinfo
        // shape: the browser encodes DEL as `%7F` (uppercase hex) and the
        // C1 0x80 as `%C2%80` (the UTF-8 encoding) — the realm's >0x7E
        // UTF-8 rule aligns (the D123 DEL flag closes; the >0x7E gate
        // covers every character above U+007E, DEL included).
        let u = parse("https://us\u{7F}er@example.com/");
        assert_eq!(u.username, "us%7Fer");
        assert_eq!(u.to_string(), "https://us%7Fer@example.com/");
        let u = parse("https://user:pa\u{7F}ss@example.com/");
        assert_eq!(u.password, "pa%7Fss");
        let u = parse("https://\u{7F}@example.com/");
        assert_eq!(u.username, "%7F");
        let u = parse("https://us\u{80}er@example.com/");
        assert_eq!(u.username, "us%C2%80er");
    }

    #[test]
    fn should_keep_userinfo_case_and_lowercase_the_host() {
        // The N probe shape: the userinfo keeps its case; the host
        // lowercases as always.
        let u = parse("https://UsEr:PASS@Example.COM");
        assert_eq!(u.username, "UsEr");
        assert_eq!(u.password, "PASS");
        assert_eq!(u.host, "example.com");
        assert_eq!(u.to_string(), "https://UsEr:PASS@example.com/");
    }

    #[test]
    fn should_omit_the_default_port_with_userinfo() {
        // The O/V2 probe shapes: the explicit port rides the parse
        // unchanged; the serialization drops the scheme's default (the
        // realm's `port` getter reads "" for it — the D93 shape).
        let u = parse("http://user:pass@example.com:80");
        assert_eq!(u.port, Some(80));
        assert_eq!(u.to_string(), "http://user:pass@example.com/");
        let u = parse("http://user@example.com:8080");
        assert_eq!(u.to_string(), "http://user@example.com:8080/");
    }

    #[test]
    fn should_exclude_userinfo_from_the_origin() {
        // The J probe shape: the origin is scheme/host/port only.
        let u = parse("https://user:pass@example.com:8443/a");
        assert_eq!(u.origin().as_deref(), Some("https://example.com:8443"));
    }

    #[test]
    fn should_inherit_userinfo_when_resolving_relative_references() {
        // The K probe shapes: path/fragment/query/empty references ride
        // the base's userinfo.
        let base = parse("https://user:pass@example.com/dir/page");
        assert_eq!(
            base.resolve("/x").unwrap().to_string(),
            "https://user:pass@example.com/x"
        );
        assert_eq!(
            base.resolve("#f").unwrap().to_string(),
            "https://user:pass@example.com/dir/page#f"
        );
        assert_eq!(
            base.resolve("?q=1").unwrap().to_string(),
            "https://user:pass@example.com/dir/page?q=1"
        );
        assert_eq!(
            base.resolve("").unwrap().to_string(),
            "https://user:pass@example.com/dir/page"
        );
        assert_eq!(
            base.resolve("other").unwrap().to_string(),
            "https://user:pass@example.com/dir/other"
        );
    }

    #[test]
    fn should_drop_userinfo_on_scheme_relative_and_replace_on_absolute() {
        // The L/M probe shapes: a scheme-relative reference takes a fresh
        // authority (no base userinfo); an absolute reference replaces.
        let base = parse("https://user:pass@example.com/dir/page");
        assert_eq!(
            base.resolve("//other.com").unwrap().to_string(),
            "https://other.com/"
        );
        assert_eq!(
            base.resolve("https://x@other.com").unwrap().to_string(),
            "https://x@other.com/"
        );
    }

    #[test]
    fn should_fail_closed_on_an_empty_host_with_userinfo() {
        // The R probe shape: the userinfo split cannot rescue an empty
        // host — `InvalidHost` stands.
        assert_eq!(Url::parse("https://user@/path"), Err(UrlError::InvalidHost));
    }

    #[test]
    fn should_parse_userinfo_on_a_non_special_scheme() {
        // The U probe shape: the userinfo rides any `//` scheme.
        let u = parse("ftp://user:pass@example.com/");
        assert_eq!(u.username, "user");
        assert_eq!(u.password, "pass");
        assert_eq!(u.to_string(), "ftp://user:pass@example.com/");
    }
}
