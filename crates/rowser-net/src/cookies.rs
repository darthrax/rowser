//! Cookie policy: `Set-Cookie` parsing and the jar (RFC 6265-inspired v0 subset).
//!
//! Cookies are browser semantics, so the policy is our code (plan §2 crate
//! table: "A (hyper/rustls) + our policy"). The jar is pure data with a
//! host-driven clock (the D56 virtual-clock posture): expiry is judged
//! against the `now_ms` argument, so tests are deterministic and the shell
//! owns the wall clock later.

use crate::url::Url;
use std::fmt;

/// The `SameSite` attribute values (stored in v0; enforcement is a recorded
/// refinement — docs/decisions.md D65).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    /// `SameSite=Strict`.
    Strict,
    /// `SameSite=Lax`.
    Lax,
    /// `SameSite=None`.
    None,
}

/// A parsed cookie (the name-value pair plus its attributes).
///
/// `expires_at_ms` is an **absolute** deadline on the host clock (ms since
/// the Unix epoch): `Max-Age` is resolved against the host clock at parse
/// time (the D56 virtual-clock posture), and a non-positive `Max-Age`
/// yields `Some(0)` (immediate expiry, RFC 6265 §5.2.2). `domain` keeps the
/// attribute's value (leading dot stripped, lowercased); `None` means the
/// cookie is **host-only** — the jar binds it to the setting host at insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    /// The cookie name (non-empty; surrounding whitespace trimmed).
    pub name: String,
    /// The cookie value (verbatim after trimming — quotes are kept, RFC 6265).
    pub value: String,
    /// The `Domain` attribute (leading dot stripped, lowercased), or `None`
    /// for a host-only cookie.
    pub domain: Option<String>,
    /// The `Path` attribute, verbatim (the jar falls back to `/` when invalid).
    pub path: Option<String>,
    /// The absolute expiry deadline on the host clock (ms since epoch), if
    /// the cookie carries an expiry.
    pub expires_at_ms: Option<u64>,
    /// Whether the `Secure` attribute was present.
    pub secure: bool,
    /// Whether the `HttpOnly` attribute was present.
    pub http_only: bool,
    /// The `SameSite` attribute, if recognized.
    pub same_site: Option<SameSite>,
}

/// Why a `Set-Cookie` header could not be parsed (fail-closed taxonomy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CookieError {
    /// The header's first pair had no `=`, or its name was empty (RFC 6265
    /// §5.2 ignores such cookies; the v0 seam reports them).
    Malformed,
}

impl fmt::Display for CookieError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CookieError::Malformed => f.write_str("malformed Set-Cookie header"),
        }
    }
}

impl std::error::Error for CookieError {}

/// The three-letter month table for the RFC 1123 `Expires` subset.
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// Days from the Unix epoch (1970-01-01) for a civil date (Hinnant's
/// algorithm — deterministic integer math, no chrono).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse an `Expires` attribute value (RFC 1123 subset: optional day-of-week,
/// `DD Mon YYYY HH:MM:SS GMT`) into epoch milliseconds. Invalid dates yield
/// `None` (the attribute is ignored — the cookie stays, RFC 6265 §5.2.1).
fn parse_expires(value: &str) -> Option<u64> {
    let s = value.trim();
    // Optional day-of-week prefix: take the part after the comma.
    let s = match s.find(',') {
        Some(idx) => s[idx + 1..].trim(),
        None => s,
    };
    // Require a trailing "GMT" (case-insensitive).
    if s.len() <= 3 || !s[s.len() - 3..].eq_ignore_ascii_case("gmt") {
        return None;
    }
    let body = &s[..s.len() - 3];
    let mut tokens = body.split_whitespace();
    let day_raw = tokens.next()?;
    let month_raw = tokens.next()?;
    let year_raw = tokens.next()?;
    let time_raw = tokens.next()?;
    if tokens.next().is_some() {
        return None; // trailing junk — fail closed
    }
    let day: i64 = parse_digits(day_raw, 1, 2)?.parse().ok()?;
    if !(1..=31).contains(&day) {
        return None;
    }
    let month = MONTHS
        .iter()
        .position(|m| m.eq_ignore_ascii_case(month_raw))? as i64
        + 1;
    let year: i64 = parse_digits(year_raw, 4, 4)?.parse().ok()?;
    let (h, mi, se) = parse_hms(time_raw)?;
    let days = days_from_civil(year, month, day);
    if days < 0 {
        return None; // pre-epoch dates are meaningless for cookies
    }
    let ms = (days as u64)
        .saturating_mul(86_400_000)
        .saturating_add((h as u64).saturating_mul(3_600_000))
        .saturating_add((mi as u64).saturating_mul(60_000))
        .saturating_add((se as u64) * 1_000);
    Some(ms)
}

/// Parse a fixed-width unsigned decimal token (`len` digits exactly).
fn parse_digits(s: &str, min_len: usize, max_len: usize) -> Option<&str> {
    if s.len() < min_len || s.len() > max_len || !s.bytes().all(|b| b.is_ascii_digit()) {
        None
    } else {
        Some(s)
    }
}

/// Parse `HH:MM:SS` with range checks (no leap seconds in v0 — recorded).
fn parse_hms(s: &str) -> Option<(i64, i64, i64)> {
    let mut parts = s.split(':');
    let h: i64 = parts.next()?.parse().ok()?;
    let mi: i64 = parts.next()?.parse().ok()?;
    let se: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || h > 23 || mi > 59 || se > 59 {
        return None;
    }
    Some((h, mi, se))
}

/// Parse a `Set-Cookie` header value into a [`Cookie`].
///
/// `now_ms` is the host clock (ms since epoch) used to resolve `Max-Age`
/// into an absolute deadline. Fail-closed on the pair shape (no `=` or an
/// empty name → [`CookieError::Malformed`]); individual invalid attributes
/// are ignored (the cookie still parses — RFC 6265 §5.2).
///
/// ```
/// use rowser_net::parse_set_cookie;
///
/// let cookie = parse_set_cookie("sid=xyz; Path=/; Max-Age=100", 1_000).unwrap();
/// assert_eq!(cookie.name, "sid");
/// assert_eq!(cookie.expires_at_ms, Some(101_000));
/// ```
pub fn parse_set_cookie(header: &str, now_ms: u64) -> Result<Cookie, CookieError> {
    let mut segments = header.split(';');
    let pair = segments.next().unwrap_or("");
    let (name, value) = pair
        .split_once('=')
        .map(|(n, v)| (n.trim().to_string(), v.trim().to_string()))
        .ok_or(CookieError::Malformed)?;
    if name.is_empty() {
        return Err(CookieError::Malformed);
    }
    let mut cookie = Cookie {
        name,
        value,
        domain: None,
        path: None,
        expires_at_ms: None,
        secure: false,
        http_only: false,
        same_site: None,
    };
    for attribute in segments {
        let attribute = attribute.trim();
        if attribute.is_empty() {
            continue;
        }
        let (attr_name, attr_value) = match attribute.split_once('=') {
            Some((n, v)) => (n.trim().to_ascii_lowercase(), v.trim().to_string()),
            None => (attribute.to_ascii_lowercase(), String::new()),
        };
        match attr_name.as_str() {
            "domain" => {
                // Strip one leading dot, lowercase; empty is ignored.
                let stripped = attr_value.strip_prefix('.').unwrap_or(&attr_value);
                let stripped = stripped.to_ascii_lowercase();
                if !stripped.is_empty() {
                    cookie.domain = Some(stripped);
                }
            }
            "path" => {
                if !attr_value.is_empty() {
                    cookie.path = Some(attr_value);
                }
            }
            "max-age" => {
                if let Some(ms) = parse_max_age(&attr_value, now_ms) {
                    cookie.expires_at_ms = Some(ms);
                }
            }
            "expires" => {
                // Max-Age wins (RFC 6265 §5.2.3): only set when absent.
                if cookie.expires_at_ms.is_none() {
                    cookie.expires_at_ms = parse_expires(&attr_value);
                }
            }
            "secure" => cookie.secure = true,
            "httponly" => cookie.http_only = true,
            "samesite" => {
                cookie.same_site = match attr_value.to_ascii_lowercase().as_str() {
                    "strict" => Some(SameSite::Strict),
                    "lax" => Some(SameSite::Lax),
                    "none" => Some(SameSite::None),
                    _ => None,
                };
            }
            _ => {} // unknown attributes are ignored (RFC 6265 §5.2)
        }
    }
    Ok(cookie)
}

/// Resolve a `Max-Age` value against the host clock: non-positive (or zero)
/// yields `Some(0)` (immediate expiry); positive yields
/// `now_ms + seconds * 1000` (saturating). Malformed values yield `None`
/// (the attribute is ignored).
fn parse_max_age(value: &str, now_ms: u64) -> Option<u64> {
    let (negative, digits) = match value.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, value),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if negative {
        return Some(0);
    }
    // u128 parse + saturating widening: huge values clamp instead of failing.
    let seconds = digits.parse::<u128>().ok()?.min(u64::MAX as u128) as u64;
    if seconds == 0 {
        // RFC 6265 §5.2.2: a non-positive Max-Age expires the cookie now.
        return Some(0);
    }
    Some(now_ms.saturating_add(seconds.saturating_mul(1_000)))
}

/// A stored cookie with its match metadata (the jar's internal entry).
#[derive(Debug)]
struct Entry {
    cookie: Cookie,
    /// The normalized domain used for matching (the cookie's `Domain`
    /// attribute, or the setting host for a host-only cookie).
    domain: String,
    /// Whether the cookie is host-only (set without a `Domain`).
    host_only: bool,
    /// The effective path (the attribute when valid, else `/`).
    effective_path: String,
    /// Insertion order (the creation-time tie-break, RFC 6265 §5.4).
    created_seq: u64,
}

/// Does `host` domain-match the entry's domain (RFC 6265 §5.1.3, v0 subset)?
fn domain_match(host: &str, entry: &Entry) -> bool {
    if entry.host_only {
        return host == entry.domain;
    }
    if host == entry.domain {
        return true;
    }
    // IP-like hosts exact-match only (the suffix rule would misfire on
    // dotted-decimal quads — a recorded v0 heuristic).
    if host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return false;
    }
    host.len() > entry.domain.len() && host.ends_with(&format!(".{}", entry.domain))
}

/// Does request path `p` path-match cookie path `cp` (RFC 6265 §5.1.4)?
fn path_match(p: &str, cp: &str) -> bool {
    if p == cp {
        return true;
    }
    if let Some(rest) = p.strip_prefix(cp) {
        if cp.ends_with('/') {
            return true;
        }
        return rest.starts_with('/');
    }
    false
}

/// The cookie jar: a pure store of cookies with domain/path matching,
/// expiry filtering, the secure policy, and `Cookie`-header serialization.
///
/// The clock is host-driven (every query takes `now_ms` — the D56
/// virtual-clock posture), so the jar is deterministic in tests and the
/// shell owns wall time later.
#[derive(Debug, Default)]
pub struct CookieJar {
    entries: Vec<Entry>,
    next_seq: u64,
}

impl CookieJar {
    /// An empty jar.
    pub fn new() -> CookieJar {
        CookieJar::default()
    }

    /// Store a cookie parsed from a response received from `origin_host`
    /// (a normalized host — the setting origin). A cookie without a `Domain`
    /// attribute is host-only: it binds to `origin_host` and matches that
    /// host exactly. An existing cookie with the same (domain, path, name)
    /// is replaced, keeping its creation order (RFC 6265 §5.3).
    pub fn insert(&mut self, origin_host: &str, cookie: Cookie) {
        let origin_host = origin_host.to_ascii_lowercase();
        let host_only = cookie.domain.is_none();
        let domain = cookie.domain.clone().unwrap_or(origin_host);
        let effective_path = match &cookie.path {
            Some(p) if p.starts_with('/') => p.clone(),
            _ => "/".to_string(),
        };
        if let Some(entry) = self.entries.iter_mut().find(|e| {
            e.domain == domain
                && e.host_only == host_only
                && e.effective_path == effective_path
                && e.cookie.name == cookie.name
        }) {
            entry.cookie = cookie;
            return;
        }
        self.next_seq += 1;
        self.entries.push(Entry {
            cookie,
            domain,
            host_only,
            effective_path,
            created_seq: self.next_seq,
        });
    }

    /// The cookies that match `url` at clock `now_ms`, in outgoing order
    /// (longer paths first, then insertion order — RFC 6265 §5.4): expired
    /// cookies are filtered, and `Secure` cookies only match `https` URLs.
    pub fn matching(&self, url: &Url, now_ms: u64) -> Vec<&Cookie> {
        let mut matched: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| {
                domain_match(&url.host, e)
                    && path_match(&url.path, &e.effective_path)
                    && e.cookie.expires_at_ms.is_none_or(|t| t > now_ms)
                    && (!e.cookie.secure || url.scheme == "https")
            })
            .collect();
        matched.sort_by(|a, b| {
            b.effective_path
                .len()
                .cmp(&a.effective_path.len())
                .then(a.created_seq.cmp(&b.created_seq))
        });
        matched.iter().map(|e| &e.cookie).collect()
    }

    /// The `Cookie` request header for `url` at clock `now_ms` (matching
    /// cookies serialized as `name=value` pairs joined by `"; "`), or `None`
    /// when no cookie matches.
    pub fn header(&self, url: &Url, now_ms: u64) -> Option<String> {
        let cookies = self.matching(url, now_ms);
        if cookies.is_empty() {
            return None;
        }
        let header = cookies
            .iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<String>>()
            .join("; ");
        Some(header)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed host-clock instant the tests reason against (ms since epoch).
    const NOW_MS: u64 = 1_700_000_000_000;

    fn cookie(header: &str) -> Cookie {
        parse_set_cookie(header, NOW_MS).expect("parse should succeed")
    }

    fn url(s: &str) -> Url {
        Url::parse(s).expect("url should parse")
    }

    #[test]
    fn should_parse_simple_pair() {
        let c = cookie("a=1");
        assert_eq!(c.name, "a");
        assert_eq!(c.value, "1");
        assert_eq!(c.domain, None);
        assert_eq!(c.path, None);
        assert_eq!(c.expires_at_ms, None);
        assert!(!c.secure);
        assert!(!c.http_only);
        assert_eq!(c.same_site, None);
    }

    #[test]
    fn should_trim_whitespace_around_name_and_value() {
        let c = cookie("  a = 1  ");
        assert_eq!(c.name, "a");
        assert_eq!(c.value, "1");
    }

    #[test]
    fn should_parse_attributes() {
        let c = cookie(
            "sid=xyz; Domain=.Example.com; Path=/docs; Max-Age=100; Secure; HttpOnly; SameSite=Strict",
        );
        assert_eq!(c.name, "sid");
        assert_eq!(c.value, "xyz");
        assert_eq!(c.domain.as_deref(), Some("example.com"));
        assert_eq!(c.path.as_deref(), Some("/docs"));
        assert_eq!(c.expires_at_ms, Some(NOW_MS + 100_000));
        assert!(c.secure);
        assert!(c.http_only);
        assert_eq!(c.same_site, Some(SameSite::Strict));
    }

    #[test]
    fn should_ignore_invalid_domain() {
        assert_eq!(cookie("a=1; Domain=.").domain, None);
        assert_eq!(cookie("a=1; Domain=").domain, None);
    }

    #[test]
    fn should_prefer_max_age_over_expires() {
        let c = cookie("a=1; Max-Age=100; Expires=Wed, 21 Oct 2015 07:28:00 GMT");
        assert_eq!(c.expires_at_ms, Some(NOW_MS + 100_000));
    }

    #[test]
    fn should_expire_non_positive_max_age() {
        assert_eq!(cookie("a=1; Max-Age=0").expires_at_ms, Some(0));
        assert_eq!(cookie("a=1; Max-Age=-5").expires_at_ms, Some(0));
    }

    #[test]
    fn should_ignore_invalid_max_age() {
        assert_eq!(cookie("a=1; Max-Age=abc").expires_at_ms, None);
        assert_eq!(cookie("a=1; Max-Age=").expires_at_ms, None);
    }

    #[test]
    fn should_parse_rfc1123_expires() {
        // 2015-10-21T07:28:00Z is epoch second 1_445_412_480
        // (16_729 days × 86_400 s + 7 h 28 m 0 s).
        let c = cookie("a=1; Expires=Wed, 21 Oct 2015 07:28:00 GMT");
        assert_eq!(c.expires_at_ms, Some(1_445_412_480_000));
    }

    #[test]
    fn should_ignore_invalid_expires() {
        assert_eq!(cookie("a=1; Expires=not a date").expires_at_ms, None);
        assert_eq!(cookie("a=1; Expires=").expires_at_ms, None);
    }

    #[test]
    fn should_parse_samesite_case_insensitively() {
        assert_eq!(cookie("a=1; SameSite=lax").same_site, Some(SameSite::Lax));
        assert_eq!(cookie("a=1; SameSite=NONE").same_site, Some(SameSite::None));
        assert_eq!(cookie("a=1; SameSite=bogus").same_site, None);
    }

    #[test]
    fn should_keep_quotes_in_value() {
        let c = cookie(r#"a="b c""#);
        assert_eq!(c.value, "\"b c\"");
    }

    #[test]
    fn should_reject_malformed_headers() {
        assert_eq!(parse_set_cookie("abc", NOW_MS), Err(CookieError::Malformed));
        assert_eq!(parse_set_cookie("=v", NOW_MS), Err(CookieError::Malformed));
        assert_eq!(parse_set_cookie("", NOW_MS), Err(CookieError::Malformed));
    }

    #[test]
    fn should_ignore_unknown_attributes() {
        let c = cookie("a=1; Foo=bar; Path=/x");
        assert_eq!(c.path.as_deref(), Some("/x"));
        assert_eq!(c.name, "a");
        assert_eq!(c.value, "1");
    }

    #[test]
    fn jar_should_insert_and_serialize_header() {
        let mut jar = CookieJar::new();
        jar.insert("a.com", cookie("a=1"));
        assert_eq!(
            jar.header(&url("http://a.com/"), NOW_MS).as_deref(),
            Some("a=1")
        );
    }

    #[test]
    fn jar_should_replace_same_domain_path_name() {
        let mut jar = CookieJar::new();
        jar.insert("a.com", cookie("a=1; Path=/"));
        jar.insert("a.com", cookie("a=2; Path=/"));
        assert_eq!(
            jar.header(&url("http://a.com/"), NOW_MS).as_deref(),
            Some("a=2")
        );
    }

    #[test]
    fn jar_should_suffix_match_domain_cookies() {
        let mut jar = CookieJar::new();
        jar.insert("a.example.com", cookie("d=1; Domain=example.com"));
        // Sibling subdomain matches.
        assert_eq!(
            jar.header(&url("http://b.example.com/"), NOW_MS).as_deref(),
            Some("d=1")
        );
        // The setting host itself matches.
        assert_eq!(
            jar.header(&url("http://a.example.com/"), NOW_MS).as_deref(),
            Some("d=1")
        );
        // A dot-boundary mismatch does not.
        assert_eq!(jar.header(&url("http://notexample.com/"), NOW_MS), None);
        // The identical host matches (RFC 6265 domain-match: identical).
        assert_eq!(
            jar.header(&url("http://example.com/"), NOW_MS).as_deref(),
            Some("d=1")
        );
    }

    #[test]
    fn jar_should_host_only_match_exact_host() {
        let mut jar = CookieJar::new();
        jar.insert("a.com", cookie("h=1"));
        assert_eq!(
            jar.header(&url("http://a.com/"), NOW_MS).as_deref(),
            Some("h=1")
        );
        assert_eq!(jar.header(&url("http://b.com/"), NOW_MS), None);
        assert_eq!(jar.header(&url("http://sub.a.com/"), NOW_MS), None);
    }

    #[test]
    fn jar_should_path_match() {
        let mut jar = CookieJar::new();
        jar.insert("a.com", cookie("d=1; Path=/docs"));
        assert_eq!(
            jar.header(&url("http://a.com/docs"), NOW_MS).as_deref(),
            Some("d=1")
        );
        assert_eq!(
            jar.header(&url("http://a.com/docs/x"), NOW_MS).as_deref(),
            Some("d=1")
        );
        assert_eq!(jar.header(&url("http://a.com/other"), NOW_MS), None);
        assert_eq!(jar.header(&url("http://a.com/documents"), NOW_MS), None);
    }

    #[test]
    fn jar_should_match_slash_terminated_path_prefix() {
        let mut jar = CookieJar::new();
        jar.insert("a.com", cookie("d=1; Path=/docs/"));
        assert_eq!(
            jar.header(&url("http://a.com/docs/x"), NOW_MS).as_deref(),
            Some("d=1")
        );
        // "/docs" does not match the cookie path "/docs/" (not identical,
        // not a prefix).
        assert_eq!(jar.header(&url("http://a.com/docs"), NOW_MS), None);
    }

    #[test]
    fn jar_should_default_path_to_root() {
        let mut jar = CookieJar::new();
        jar.insert("a.com", cookie("d=1"));
        assert_eq!(
            jar.header(&url("http://a.com/anything/here"), NOW_MS)
                .as_deref(),
            Some("d=1")
        );
    }

    #[test]
    fn jar_should_filter_expired_cookies() {
        let mut jar = CookieJar::new();
        jar.insert("a.com", cookie("live=1"));
        jar.insert("a.com", cookie("dead=1; Max-Age=1"));
        assert_eq!(
            jar.header(&url("http://a.com/"), NOW_MS + 2_000).as_deref(),
            Some("live=1")
        );
    }

    #[test]
    fn jar_should_enforce_secure_policy() {
        let mut jar = CookieJar::new();
        jar.insert("a.com", cookie("s=1; Secure"));
        jar.insert("a.com", cookie("p=1"));
        // Both cookies share the default path "/", so the tie breaks by
        // insertion order: "s=1" was inserted first.
        assert_eq!(
            jar.header(&url("https://a.com/"), NOW_MS).as_deref(),
            Some("s=1; p=1")
        );
        assert_eq!(
            jar.header(&url("http://a.com/"), NOW_MS).as_deref(),
            Some("p=1")
        );
    }

    #[test]
    fn jar_should_order_longer_paths_first() {
        let mut jar = CookieJar::new();
        jar.insert("a.com", cookie("root=1; Path=/"));
        jar.insert("a.com", cookie("deep=2; Path=/docs/deeper"));
        jar.insert("a.com", cookie("mid=3; Path=/docs"));
        assert_eq!(
            jar.header(&url("http://a.com/docs/deeper/x"), NOW_MS)
                .as_deref(),
            Some("deep=2; mid=3; root=1")
        );
    }

    #[test]
    fn jar_should_keep_insertion_order_for_equal_paths() {
        let mut jar = CookieJar::new();
        jar.insert("a.com", cookie("first=1; Path=/"));
        jar.insert("a.com", cookie("second=2; Path=/"));
        assert_eq!(
            jar.header(&url("http://a.com/"), NOW_MS).as_deref(),
            Some("first=1; second=2")
        );
    }

    #[test]
    fn jar_should_exact_match_ip_like_hosts() {
        let mut jar = CookieJar::new();
        jar.insert("1.2.3.4", cookie("d=1; Domain=1.2.3.4"));
        assert_eq!(
            jar.header(&url("http://1.2.3.4/"), NOW_MS).as_deref(),
            Some("d=1")
        );
        assert_eq!(jar.header(&url("http://5.1.2.3.4/"), NOW_MS), None);
        assert_eq!(jar.header(&url("http://1.2.3.5/"), NOW_MS), None);
    }

    #[test]
    fn jar_should_return_nothing_when_empty() {
        let jar = CookieJar::new();
        assert_eq!(jar.header(&url("http://a.com/"), NOW_MS), None);
        assert!(jar.matching(&url("http://a.com/"), NOW_MS).is_empty());
    }
}
