//! Cookie policy: `Set-Cookie` parsing and the jar (RFC 6265-inspired v0 subset).
//!
//! Cookies are browser semantics, so the policy is our code (plan §2 crate
//! table: "A (hyper/rustls) + our policy"). The jar is pure data with a
//! host-driven clock (the D56 virtual-clock posture): expiry is judged
//! against the `now_ms` argument, so tests are deterministic and the shell
//! owns the wall clock later.
//!
//! The jar also carries its file shape (leg 72, D80): persistent cookies
//! (those carrying an expiry) ride a percent-encoded record file in the
//! profile directory across restarts, while session cookies stay
//! memory-only (the browser shape). The format is the jar's own — the
//! policy stays in this crate.

use crate::url::Url;
use std::fmt;
use std::fs;
use std::path::Path;

/// The `SameSite` attribute values (enforced at request attachment since
/// leg 77, D85 — the jar's [`CookieJar::header_with_site`] gates the
/// outgoing header per the request site).
///
/// [`CookieJar::header_with_site`]: CookieJar::header_with_site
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

/// The slot key an insert computes (leg 76, D84 — the script-write guard
/// reads the same shape): the effective (domain, host-only, path) tuple
/// the replace-or-append lookup keys on, from the cookie and the setting
/// host (RFC 6265 §5.3, the jar's v0 subset).
fn slot_key(cookie: &Cookie, origin_host: &str) -> (String, bool, String) {
    let origin_host = origin_host.to_ascii_lowercase();
    let host_only = cookie.domain.is_none();
    let domain = cookie.domain.clone().unwrap_or(origin_host);
    let effective_path = match &cookie.path {
        Some(path) if path.starts_with('/') => path.clone(),
        _ => "/".to_string(),
    };
    (domain, host_only, effective_path)
}

/// Is `host` an IP-like host (all digits and dots — a dotted-decimal quad
/// or similar)? The suffix rules would misfire on them (a quad's labels
/// suffix-match unrelated addresses), so both the domain match and the
/// SameSite site rule exact-match IP-like hosts (the D65 v0 heuristic).
fn is_ip_like_host(host: &str) -> bool {
    host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// Does the cookie's `Domain` attribute suffix-match the setting host?
/// (leg 78, D86 — the single source of the request-host suffix rule,
/// shared by the script-write and HTTP-path storage paths.)
///
/// The rule (the D84 shape): the hosts are equal, or the setting host is
/// a **dot-boundary suffix** of the domain (`www.example.test` matches
/// `example.test`; `evil-example.test` does not — the dash is not a dot
/// boundary). IP-like hosts exact-match only (the D65 [`is_ip_like_host`]
/// heuristic — a dotted-decimal quad would suffix-misfire; the guard
/// extends the D84 script-write rule to the same posture). Comparison is
/// ASCII case-folded (the parse normalizes hosts; the fold is
/// defensive).
///
/// [`is_ip_like_host`]: is_ip_like_host
fn domain_suffix_matches(host: &str, domain: &str) -> bool {
    let (host, domain) = (host.to_ascii_lowercase(), domain.to_ascii_lowercase());
    if is_ip_like_host(&host) {
        return host == domain;
    }
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// Do `a` and `b` share a site (leg 77, D85 — the v0 host suffix rule)?
///
/// The v0 site rule: the hosts are equal, or one is a **dot-boundary
/// suffix** of the other (the D84 Domain-suffix shape — `www.example.test`
/// and `example.test` share the registrable domain). IP-like hosts
/// exact-match only (the [`is_ip_like_host`] heuristic — the suffix rule
/// would misfire on dotted-decimal quads). Comparison is ASCII
/// case-folded (the parse normalizes hosts, the fold is defensive).
///
/// The browser's real site rule is the eTLD+1 registrable domain over the
/// public suffix list; the suffix rule is the v0 subset (the D65
/// `domain_match` posture extends — eTLD+1 is a recorded refinement).
///
/// ```
/// use rowser_net::same_site;
///
/// assert!(same_site("www.example.test", "example.test"));
/// assert!(!same_site("example.test", "other.test"));
/// ```
pub fn same_site(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    if a == b {
        return true;
    }
    if is_ip_like_host(&a) || is_ip_like_host(&b) {
        return false;
    }
    a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
}

/// The request-site context the SameSite enforcement needs (leg 77,
/// D85): who initiated the request, whether it is a top-level navigation,
/// and whether its method is safe. The app builds it from the page's base
/// URL; the jar's [`CookieJar::header_with_site`] filters the outgoing
/// header with it.
///
/// [`CookieJar::header_with_site`]: CookieJar::header_with_site
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestSite {
    /// The host of the page that initiated the request, or `None` for a
    /// direct/address-bar entry (no cross-site context exists — every
    /// cookie rides).
    pub initiator_host: Option<String>,
    /// Whether the request is a top-level navigation (the document load —
    /// a link click or a form submission), as opposed to a subresource
    /// fetch/XHR.
    pub top_level_navigation: bool,
    /// Whether the request's method is safe (GET/HEAD/OPTIONS — the Lax
    /// top-level rule; [`Method::is_safe`]).
    pub safe_method: bool,
}

/// Does the cookie ride the request under the SameSite rules (leg 77,
/// D85)? The stored attribute gates the outgoing header:
///
/// - no attribute → rides (the v0 posture: enforcement rides the stored
///   attribute; the browser's default-Lax is a recorded refinement);
/// - `None` → always rides (the Secure pairing is a recorded refinement);
/// - `Strict` → same-site requests only; no initiator (direct entry) rides;
/// - `Lax` → same-site requests, plus cross-site top-level **safe**
///   navigations (the link-click/address-bar GET shape); a cross-site
///   subresource fetch or an unsafe top-level method blocks.
///
/// The site comparison is the [`same_site`] v0 host suffix rule.
fn same_site_allows(cookie: &Cookie, request_host: &str, site: &RequestSite) -> bool {
    match cookie.same_site {
        None => true,
        Some(SameSite::None) => true,
        Some(SameSite::Strict) => match &site.initiator_host {
            None => true,
            Some(initiator) => same_site(initiator, request_host),
        },
        Some(SameSite::Lax) => match &site.initiator_host {
            None => true,
            Some(initiator) => {
                same_site(initiator, request_host)
                    || (site.top_level_navigation && site.safe_method)
            }
        },
    }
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
    if is_ip_like_host(host) {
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
    /// The change counter (leg 72, D80): bumped on every insert — the
    /// app's save gate writes the cookie file only when it moved since
    /// the last save (the fetch-drain tick must not rewrite per pass).
    revision: u64,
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
    ///
    /// The generic store — callers carrying a validation rule ride the
    /// wrappers instead: [`CookieJar::insert_from_response`] (the HTTP
    /// path, leg 78/D86) and [`CookieJar::insert_script`] (the script
    /// path, leg 76/D84).
    ///
    /// [`CookieJar::insert_from_response`]: CookieJar::insert_from_response
    /// [`CookieJar::insert_script`]: CookieJar::insert_script
    pub fn insert(&mut self, origin_host: &str, cookie: Cookie) {
        self.revision += 1;
        let (domain, host_only, effective_path) = slot_key(&cookie, origin_host);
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

    /// Stores a cookie the page set through `document.cookie` (leg 76,
    /// D84): the script-write shape of [`CookieJar::insert`](Self::insert)
    /// carrying the browser rules the script-visibility enforcement needs
    /// — the `HttpOnly` attribute never rides a script write (the flag is
    /// cleared; browsers ignore it from script), a write targeting a slot
    /// that already holds an `HttpOnly` cookie is ignored (returns
    /// `false` — script cannot overwrite HttpOnly cookies), and a write
    /// whose `Domain` attribute does not suffix-match the setting host is
    /// ignored (returns `false` — script cannot inject cookies into an
    /// unrelated origin; the RFC 6265bis request-host suffix rule, the v0
    /// subset: equality or a dot-boundary parent suffix — the rule is the
    /// shared [`domain_suffix_matches`] helper, since leg 78/D86 the same
    /// source the HTTP-path storage path rides). A write that lands
    /// replaces or appends exactly like `insert` (the revision bumps —
    /// the D80 save gate sees it).
    ///
    /// [`domain_suffix_matches`]: domain_suffix_matches
    pub fn insert_script(&mut self, origin_host: &str, cookie: Cookie) -> bool {
        let mut cookie = cookie;
        cookie.http_only = false;
        if let Some(domain) = &cookie.domain
            && !domain_suffix_matches(origin_host, domain)
        {
            return false;
        }
        let (domain, host_only, effective_path) = slot_key(&cookie, origin_host);
        let blocked = self.entries.iter().any(|entry| {
            entry.domain == domain
                && entry.host_only == host_only
                && entry.effective_path == effective_path
                && entry.cookie.name == cookie.name
                && entry.cookie.http_only
        });
        if blocked {
            return false;
        }
        self.insert(origin_host, cookie);
        true
    }

    /// Stores a cookie from a response received from `origin_host` (leg
    /// 78, D86): the rule-carrying variant of [`CookieJar::insert`] for
    /// the HTTP path — a cookie whose `Domain` attribute does not
    /// suffix-match the request host is ignored (returns `false` — the
    /// cookie never lands; the RFC 6265bis §4.1.2.3 rejection shape, the
    /// v0 subset: the same rule the script-write path carries since D84,
    /// shared through [`domain_suffix_matches`]). A cookie without a
    /// `Domain` attribute is host-only for the request host. A write that
    /// lands replaces or appends exactly like `insert` (the revision
    /// bumps — the D80 save gate sees it); an ignored write does not bump
    /// it.
    ///
    /// [`domain_suffix_matches`]: domain_suffix_matches
    pub fn insert_from_response(&mut self, origin_host: &str, cookie: Cookie) -> bool {
        if let Some(domain) = &cookie.domain
            && !domain_suffix_matches(origin_host, domain)
        {
            return false;
        }
        self.insert(origin_host, cookie);
        true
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
        Self::serialize_header(&self.matching(url, now_ms))
    }

    /// The `Cookie` request header for `url` at clock `now_ms`, gated by
    /// the request-site context (leg 77, D85): the matching cookies minus
    /// the ones the SameSite rules block for the request's site (the
    /// [`same_site_allows`] filter — `Strict` rides same-site requests
    /// only, `Lax` additionally rides cross-site top-level safe
    /// navigations, `None` always rides, an attribute-less cookie rides
    /// unrestricted — the v0 posture). The outgoing order is the
    /// [`CookieJar::header`] order (longer paths first, then insertion).
    ///
    /// [`same_site_allows`]: same_site_allows
    pub fn header_with_site(&self, url: &Url, now_ms: u64, site: &RequestSite) -> Option<String> {
        let allowed: Vec<&Cookie> = self
            .matching(url, now_ms)
            .into_iter()
            .filter(|cookie| same_site_allows(cookie, &url.host, site))
            .collect();
        Self::serialize_header(&allowed)
    }

    /// The cookies script may see for `url` at clock `now_ms` (leg 76,
    /// D84): the matching cookies minus the `HttpOnly` ones — the
    /// script-visibility rule (HttpOnly cookies ride request headers but
    /// never the `document.cookie` read) — serialized in the
    /// outgoing-header shape. `None` when nothing is visible.
    pub fn visible_header(&self, url: &Url, now_ms: u64) -> Option<String> {
        let visible: Vec<&Cookie> = self
            .matching(url, now_ms)
            .into_iter()
            .filter(|cookie| !cookie.http_only)
            .collect();
        Self::serialize_header(&visible)
    }

    /// Serializes matching cookies as `name=value` pairs joined by `"; "`
    /// (the outgoing-header shape, D65), or `None` when the list is
    /// empty — shared by [`CookieJar::header`] and
    /// [`CookieJar::visible_header`].
    fn serialize_header(cookies: &[&Cookie]) -> Option<String> {
        if cookies.is_empty() {
            return None;
        }
        Some(
            cookies
                .iter()
                .map(|cookie| format!("{}={}", cookie.name, cookie.value))
                .collect::<Vec<String>>()
                .join("; "),
        )
    }

    /// The change counter (leg 72, D80): bumped on every insert — a new
    /// cookie or a replace. Reads never bump it. The app's save gate
    /// writes the cookie file only when the revision moved since the last
    /// save (the fetch-drain tick must not rewrite the file per pass).
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The file text for the jar's persistent cookies (leg 72, D80): the
    /// marker line plus one record per persistent cookie, in insertion
    /// order. Session cookies (no expiry) are memory-only — the browser
    /// shape — and never ride the file. Each record is nine
    /// [`COOKIE_FIELD_SEPARATOR`]-joined fields, percent-encoded where
    /// variable: the setting host, the `Domain` attribute, the name, the
    /// value, the `Path` attribute, the expiry (epoch ms), the secure
    /// flag, the HttpOnly flag, and the SameSite token.
    ///
    /// ```
    /// use rowser_net::{CookieJar, Url, parse_set_cookie};
    ///
    /// let mut jar = CookieJar::new();
    /// jar.insert(
    ///     "example.test",
    ///     parse_set_cookie("sid=xyz; Max-Age=100", 1_000).unwrap(),
    /// );
    /// let reloaded = CookieJar::from_file_text(&jar.to_file_text()).unwrap();
    /// let url = Url::parse("http://example.test/").unwrap();
    /// assert_eq!(reloaded.header(&url, 2_000).as_deref(), Some("sid=xyz"));
    /// ```
    pub fn to_file_text(&self) -> String {
        let mut out = String::from(COOKIE_FILE_MARKER);
        out.push('\n');
        for entry in &self.entries {
            // Session cookies are memory-only (D80): only the persistent
            // cookies ride the file.
            let Some(expires) = entry.cookie.expires_at_ms else {
                continue;
            };
            let same_site = match entry.cookie.same_site {
                Some(SameSite::Strict) => "strict",
                Some(SameSite::Lax) => "lax",
                Some(SameSite::None) => "none",
                None => "",
            };
            out.push_str(&format!(
                "{host}{sep}{domain}{sep}{name}{sep}{value}{sep}{path}{sep}{expires}{sep}{secure}{sep}{http_only}{sep}{same_site}\n",
                // The setting host rides the entry's domain: for a
                // host-only cookie that IS the setting host; for a Domain
                // cookie the attribute field carries the match domain and
                // the reload ignores this one.
                host = encode_cookie_field(&entry.domain),
                domain = encode_cookie_field(entry.cookie.domain.as_deref().unwrap_or("")),
                name = encode_cookie_field(&entry.cookie.name),
                value = encode_cookie_field(&entry.cookie.value),
                path = encode_cookie_field(entry.cookie.path.as_deref().unwrap_or("")),
                secure = if entry.cookie.secure { '1' } else { '0' },
                http_only = if entry.cookie.http_only { '1' } else { '0' },
                sep = COOKIE_FIELD_SEPARATOR,
            ));
        }
        out
    }

    /// Parses the jar from the file text (leg 72, D80): the empty file
    /// and the marker-only file are both the empty jar (the first-run
    /// shape); a foreign marker or a malformed record fails closed
    /// ([`CookieFileError`]). The records re-insert in file order, so the
    /// insertion order (and the outgoing order it drives) survives.
    pub fn from_file_text(text: &str) -> Result<CookieJar, CookieFileError> {
        let mut jar = CookieJar::new();
        let mut lines = text.lines();
        let Some(first) = lines.next() else {
            // The empty file is the empty jar (the first-run shape).
            return Ok(jar);
        };
        if first != COOKIE_FILE_MARKER {
            return Err(CookieFileError::BadMarker);
        }
        for (index, line) in lines.enumerate() {
            let line_number = index + 2; // 1-based; the marker is line 1.
            if line.is_empty() {
                continue; // blank lines carry no record
            }
            let fields: Vec<&str> = line.split(COOKIE_FIELD_SEPARATOR).collect();
            if fields.len() != 9 {
                return Err(CookieFileError::MalformedRecord { line: line_number });
            }
            let malformed = || CookieFileError::MalformedRecord { line: line_number };
            let setting_host = decode_cookie_field(fields[0]).ok_or_else(malformed)?;
            let domain = decode_cookie_field(fields[1]).ok_or_else(malformed)?;
            let name = decode_cookie_field(fields[2]).ok_or_else(malformed)?;
            let value = decode_cookie_field(fields[3]).ok_or_else(malformed)?;
            let path = decode_cookie_field(fields[4]).ok_or_else(malformed)?;
            // An empty Domain/Path attribute rides as None (the parser
            // never produces `Some("")` — the empty field is lossless).
            let domain = if domain.is_empty() {
                None
            } else {
                Some(domain)
            };
            let path = if path.is_empty() { None } else { Some(path) };
            let expires = match fields[5] {
                "" => None,
                _ if fields[5].bytes().all(|b| b.is_ascii_digit()) => {
                    Some(fields[5].parse::<u64>().map_err(|_| malformed())?)
                }
                _ => return Err(malformed()),
            };
            let secure = parse_flag(fields[6], line_number)?;
            let http_only = parse_flag(fields[7], line_number)?;
            let same_site = match fields[8] {
                "" => None,
                "strict" => Some(SameSite::Strict),
                "lax" => Some(SameSite::Lax),
                "none" => Some(SameSite::None),
                _ => return Err(malformed()),
            };
            let cookie = Cookie {
                name,
                value,
                domain,
                path,
                expires_at_ms: expires,
                secure,
                http_only,
                same_site,
            };
            jar.insert(&setting_host, cookie);
        }
        Ok(jar)
    }

    /// Writes the jar's file text to `path` (leg 72, D80 — the save side
    /// of the profile cookie file; the app's revision gate decides when).
    ///
    /// # Errors
    ///
    /// Returns [`CookieFileError::Io`] when the file cannot be written.
    pub fn save_to_file(&self, path: &Path) -> Result<(), CookieFileError> {
        fs::write(path, self.to_file_text()).map_err(CookieFileError::Io)
    }

    /// Loads the jar from `path` (leg 72, D80 — the load side). A missing
    /// file is the normal first-run shape: an empty jar, not an error.
    ///
    /// # Errors
    ///
    /// Returns [`CookieFileError::Io`] when the file cannot be read (other
    /// than a missing file), and [`CookieFileError::BadMarker`] /
    /// [`CookieFileError::MalformedRecord`] when the content fails the
    /// format (fail-closed — the caller degrades to an empty jar).
    pub fn load_from_file(path: &Path) -> Result<CookieJar, CookieFileError> {
        match fs::read_to_string(path) {
            Ok(text) => CookieJar::from_file_text(&text),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(CookieJar::new()),
            Err(err) => Err(CookieFileError::Io(err)),
        }
    }
}

/// The cookie-file format marker (leg 72, D80): the first line of every
/// cookie file. A file without it fails closed (a foreign or future-shape
/// file must not silently load as an empty jar).
const COOKIE_FILE_MARKER: &str = "# rowser cookie file v1";

/// The record-field separator (leg 72, D80): U+001F (unit separator).
/// Percent-encoding never leaves it raw in a field (bytes outside the
/// unreserved set ride as `%XX`), so the record's field split is
/// unambiguous.
const COOKIE_FIELD_SEPARATOR: char = '\u{1f}';

/// Percent-encodes one record field (leg 72, D80): the unreserved set
/// (ALPHA / DIGIT / `-` / `.` / `_` / `~`) rides verbatim; every other
/// byte rides as `%XX` (uppercase hex — the D71 urlencoded posture). The
/// encoded field never carries the record separator, so the file's field
/// split is unambiguous.
fn encode_cookie_field(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Decodes one percent-encoded record field (leg 72, D80): `%XX` rides
/// both cases (the writer emits uppercase); every other byte rides
/// verbatim. The decoded bytes must be valid UTF-8 — a lone invalid byte
/// (e.g. `%FF`) fails closed (`None`).
fn decode_cookie_field(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if bytes.len() - i < 3 {
                return None;
            }
            let hex = &bytes[i + 1..i + 3];
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let text = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(text, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Parses a `0`/`1` flag field (leg 72, D80 — fail-closed on anything
/// else: the writer emits only these two).
fn parse_flag(field: &str, line: usize) -> Result<bool, CookieFileError> {
    match field {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(CookieFileError::MalformedRecord { line }),
    }
}

/// Why the cookie file could not be loaded or saved (leg 72, D80 — the
/// fail-closed taxonomy; the caller degrades to an empty jar and reports).
#[derive(Debug)]
pub enum CookieFileError {
    /// The file could not be read or written (the IO error rides through).
    Io(std::io::Error),
    /// The file's first line is not the format marker — a foreign or
    /// future-shape file (fail-closed: the jar loads empty, reported).
    BadMarker,
    /// A record line is malformed (wrong field count, bad percent escape,
    /// invalid token, or invalid UTF-8).
    MalformedRecord {
        /// The 1-based line number within the file.
        line: usize,
    },
}

impl fmt::Display for CookieFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "the cookie file IO failed: {err}"),
            Self::BadMarker => f.write_str("the cookie file is missing the format marker"),
            Self::MalformedRecord { line } => {
                write!(f, "the cookie file record on line {line} is malformed")
            }
        }
    }
}

impl std::error::Error for CookieFileError {}

// `io::Error` carries no `PartialEq`, so the derive is out: the Io
// variant compares by message (the tests never compare Io variants — the
// format variants compare structurally).
impl PartialEq for CookieFileError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Io(a), Self::Io(b)) => a.to_string() == b.to_string(),
            (Self::BadMarker, Self::BadMarker) => true,
            (Self::MalformedRecord { line: a }, Self::MalformedRecord { line: b }) => a == b,
            _ => false,
        }
    }
}

impl From<std::io::Error> for CookieFileError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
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

    // --- The cookie-file persistence (leg 72, D80) ----------------------------
    //
    // The jar's file shape: a revision counter gates the app's saves; the
    // pure `to_file_text`/`from_file_text` pair carries the record format
    // (percent-encoded fields, no FS — the unit tests stay pure per
    // AGENTS.md; the file boundary rides the crate's integration test).

    /// Builds a jar from `(setting_host, header)` pairs (the file-format
    /// tests' seed shape).
    fn jar_with(pairs: &[(&str, &str)]) -> CookieJar {
        let mut jar = CookieJar::new();
        for (host, header) in pairs {
            jar.insert(host, cookie(header));
        }
        jar
    }

    /// Joins the record fields with the file's separator (the malformed-
    /// record tests' seed shape).
    fn record(fields: &[&str]) -> String {
        fields.join("\u{1f}")
    }

    #[test]
    fn jar_should_count_a_revision_that_every_insert_bumps() {
        let mut jar = CookieJar::new();
        assert_eq!(jar.revision(), 0, "a fresh jar's revision is zero");
        jar.insert("a.test", cookie("a=1"));
        assert_eq!(jar.revision(), 1, "a new insert bumps");
        jar.insert("a.test", cookie("a=2"));
        assert_eq!(jar.revision(), 2, "a replace bumps too");
        // Reads never bump — the revision counts jar changes only.
        let _ = jar.header(&url("http://a.test/"), NOW_MS);
        let _ = jar.matching(&url("http://a.test/"), NOW_MS);
        assert_eq!(jar.revision(), 2, "reads leave the revision");
    }

    #[test]
    fn should_serialize_an_empty_jar_to_the_marker_only() {
        let jar = CookieJar::new();
        assert_eq!(jar.to_file_text(), "# rowser cookie file v1\n");
    }

    #[test]
    fn should_skip_session_cookies_when_serializing() {
        // Session cookies (no expiry) are memory-only (the browser shape):
        // only the persistent cookie rides the file.
        let jar = jar_with(&[("a.test", "sess=1"), ("a.test", "p=1; Max-Age=100")]);
        let text = jar.to_file_text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "the marker plus one record line");
        assert!(
            lines[1].contains("p"),
            "the persistent cookie's record rides"
        );
        assert!(
            !text.contains("sess"),
            "the session cookie stays memory-only"
        );
    }

    #[test]
    fn should_round_trip_a_fully_attributed_cookie() {
        // Every attribute rides the file: the Domain suffix-match, the
        // path-match, the expiry, the secure policy, HttpOnly, and the
        // SameSite token all survive the text round trip.
        let jar = jar_with(&[(
            "sub.example.test",
            "sid=xyz; Domain=example.com; Path=/docs; Max-Age=100; Secure; HttpOnly; SameSite=Strict",
        )]);
        let reloaded = CookieJar::from_file_text(&jar.to_file_text()).expect("the text re-parses");
        let https_url = url("https://other.example.com/docs");
        assert_eq!(
            reloaded.header(&https_url, NOW_MS).as_deref(),
            jar.header(&https_url, NOW_MS).as_deref(),
            "the reloaded jar serializes the same header"
        );
        assert_eq!(
            reloaded.header(&https_url, NOW_MS).as_deref(),
            Some("sid=xyz")
        );
        // The secure policy survives: an http URL matches nothing.
        assert_eq!(
            reloaded.header(&url("http://other.example.com/docs"), NOW_MS),
            None
        );
        // The expiry survives: past the deadline the cookie stops matching.
        assert_eq!(reloaded.header(&https_url, NOW_MS + 100_001), None);
    }

    #[test]
    fn should_keep_host_only_and_domain_cookies_distinct_across_a_round_trip() {
        // The host-only/domain distinction rides the file (the setting
        // host + the Domain attribute together): host-only stays exact,
        // the Domain cookie keeps its suffix match. Both cookies carry
        // an expiry — session cookies stay memory-only (D80).
        let jar = jar_with(&[
            ("a.test", "h=1; Max-Age=100"),
            ("a.test", "d=2; Domain=a.test; Max-Age=100"),
        ]);
        let reloaded = CookieJar::from_file_text(&jar.to_file_text()).expect("the text re-parses");
        for jar in [&jar, &reloaded] {
            assert_eq!(
                jar.header(&url("http://a.test/"), NOW_MS).as_deref(),
                Some("h=1; d=2"),
                "both cookies match the setting host"
            );
            assert_eq!(
                jar.header(&url("http://sub.a.test/"), NOW_MS).as_deref(),
                Some("d=2"),
                "only the Domain cookie suffix-matches the subdomain"
            );
        }
    }

    #[test]
    fn should_percent_encode_awkward_cookie_values_across_a_round_trip() {
        // The value carries quotes, spaces, a literal percent escape, the
        // field separator byte, and non-ASCII: percent-encoding keeps the
        // record shape unambiguous and the round trip lossless.
        let awkward = "a=\"b c\"%\u{1f}\u{fc}".to_string();
        let jar = jar_with(&[("a.test", &format!("{awkward}; Max-Age=100"))]);
        let text = jar.to_file_text();
        let reloaded = CookieJar::from_file_text(&text).expect("the text re-parses");
        let url = url("http://a.test/");
        assert_eq!(
            reloaded.header(&url, NOW_MS).as_deref(),
            jar.header(&url, NOW_MS).as_deref(),
            "the awkward value rides losslessly"
        );
        assert_eq!(
            reloaded.header(&url, NOW_MS).as_deref(),
            Some(awkward.as_str())
        );
    }

    #[test]
    fn should_reject_a_file_without_the_marker() {
        assert_eq!(
            CookieJar::from_file_text("nonsense\n").expect_err("a foreign file fails closed"),
            CookieFileError::BadMarker
        );
        assert_eq!(
            CookieJar::from_file_text("# rowser cookie file v2\n")
                .expect_err("a future-shape marker fails closed"),
            CookieFileError::BadMarker,
            "a future-shape marker fails closed"
        );
    }

    #[test]
    fn should_reject_a_malformed_record() {
        // The wrong field count.
        assert_eq!(
            CookieJar::from_file_text(&format!(
                "{}\n{}\n",
                COOKIE_FILE_MARKER,
                record(&["a", "b", "c"])
            ))
            .expect_err("a three-field record fails closed"),
            CookieFileError::MalformedRecord { line: 2 }
        );
        // A bad percent escape.
        assert_eq!(
            CookieJar::from_file_text(&format!(
                "{}\n{}\n",
                COOKIE_FILE_MARKER,
                record(&["h", "", "n", "%GG", "v", "", "100", "0", ""])
            ))
            .expect_err("a bad escape fails closed"),
            CookieFileError::MalformedRecord { line: 2 }
        );
        // A non-decimal expiry.
        assert_eq!(
            CookieJar::from_file_text(&format!(
                "{}\n{}\n",
                COOKIE_FILE_MARKER,
                record(&["h", "", "n", "v", "", "abc", "0", "0", ""])
            ))
            .expect_err("a non-decimal expiry fails closed"),
            CookieFileError::MalformedRecord { line: 2 }
        );
        // A non-token flag value.
        assert_eq!(
            CookieJar::from_file_text(&format!(
                "{}\n{}\n",
                COOKIE_FILE_MARKER,
                record(&["h", "", "n", "v", "", "100", "7", "0", ""])
            ))
            .expect_err("a non-token flag fails closed"),
            CookieFileError::MalformedRecord { line: 2 }
        );
    }

    #[test]
    fn should_reject_an_invalid_utf8_percent_escape() {
        // "%FF" decodes to a lone invalid UTF-8 byte — fail closed.
        assert_eq!(
            CookieJar::from_file_text(&format!(
                "{}\n{}\n",
                COOKIE_FILE_MARKER,
                record(&["h", "", "n", "%FF", "v", "", "100", "0", ""])
            ))
            .expect_err("an invalid UTF-8 escape fails closed"),
            CookieFileError::MalformedRecord { line: 2 }
        );
    }

    #[test]
    fn should_load_an_empty_file_as_an_empty_jar() {
        // The empty file and the marker-only file are both the empty jar
        // (the first-run / empty-jar shapes); blank lines carry no record.
        let empty = CookieJar::from_file_text("").expect("the empty file loads");
        assert_eq!(empty.revision(), 0);
        assert_eq!(empty.header(&url("http://a.test/"), NOW_MS), None);
        let marker_only =
            CookieJar::from_file_text(&format!("{COOKIE_FILE_MARKER}\n\n\n")).expect("it loads");
        assert_eq!(marker_only.revision(), 0);
    }

    #[test]
    fn should_keep_insertion_order_across_a_round_trip() {
        // The file order is the insertion order — the reload re-inserts in
        // file order, so the outgoing order (equal paths → insertion
        // order) survives.
        let jar = jar_with(&[
            ("a.test", "first=1; Max-Age=100"),
            ("a.test", "second=2; Max-Age=100"),
            ("a.test", "third=3; Max-Age=100"),
        ]);
        let reloaded = CookieJar::from_file_text(&jar.to_file_text()).expect("the text re-parses");
        let url = url("http://a.test/");
        assert_eq!(
            reloaded.header(&url, NOW_MS).as_deref(),
            Some("first=1; second=2; third=3")
        );
    }

    // --- The script-visibility surface (leg 76, D84) -------------------------

    #[test]
    fn should_exclude_http_only_cookies_from_the_visible_header() {
        // D84: the `document.cookie` read never sees HttpOnly cookies —
        // the request header still carries them (the D65/D66 ride).
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("a=1"));
        jar.insert("example.test", cookie("h=secret; HttpOnly"));
        let page = url("http://example.test/");
        assert_eq!(
            jar.visible_header(&page, NOW_MS).as_deref(),
            Some("a=1"),
            "the HttpOnly cookie stays out of the script-visible header"
        );
        assert_eq!(
            jar.header(&page, NOW_MS).as_deref(),
            Some("a=1; h=secret"),
            "the request header still carries both"
        );
    }

    #[test]
    fn should_report_no_visible_header_when_only_http_only_cookies_match() {
        // The all-HttpOnly jar: the request header rides, the script read
        // sees nothing.
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("h=secret; HttpOnly"));
        assert_eq!(
            jar.visible_header(&url("http://example.test/"), NOW_MS),
            None
        );
    }

    #[test]
    fn should_apply_a_plain_script_write_and_bump_the_revision() {
        // The script write lands like any insert (the slot semantics ride
        // `insert`) — the revision moves so the D80 save gate sees it.
        let mut jar = CookieJar::new();
        let before = jar.revision();
        assert!(
            jar.insert_script("example.test", cookie("n=v")),
            "a plain script write applies"
        );
        assert_eq!(jar.revision(), before + 1, "the insert bumps the revision");
        assert_eq!(
            jar.header(&url("http://example.test/"), NOW_MS).as_deref(),
            Some("n=v")
        );
    }

    #[test]
    fn should_ignore_the_http_only_attribute_on_a_script_write() {
        // D84: browsers never let script set HttpOnly — the flag is
        // cleared on the script-write path (the cookie lands visible).
        let mut jar = CookieJar::new();
        assert!(jar.insert_script("example.test", cookie("n=v; HttpOnly")));
        assert_eq!(
            jar.visible_header(&url("http://example.test/"), NOW_MS)
                .as_deref(),
            Some("n=v"),
            "the write landed without the HttpOnly flag (the read sees it)"
        );
    }

    #[test]
    fn should_block_a_script_write_that_targets_an_http_only_slot() {
        // D84: script cannot overwrite an HttpOnly cookie — the write is
        // ignored (the browser shape) and the original stands; a write to
        // a different name still applies.
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("secret=1; HttpOnly"));
        assert!(
            !jar.insert_script("example.test", cookie("secret=2")),
            "the write targeting the HttpOnly slot is blocked"
        );
        assert_eq!(
            jar.header(&url("http://example.test/"), NOW_MS).as_deref(),
            Some("secret=1"),
            "the original HttpOnly cookie stands"
        );
        assert!(
            jar.insert_script("example.test", cookie("other=2")),
            "a write to a different name applies"
        );
    }

    #[test]
    fn should_block_a_script_write_whose_domain_does_not_suffix_match_the_setting_host() {
        // D84: the browser shape — a script-set cookie's Domain attribute
        // must suffix-match the setting host; a write naming an unrelated
        // domain is blocked (script cannot inject cookies into another
        // origin), and a write naming a parent domain applies (the
        // suffix rule — the domain rides, host-only false).
        let mut jar = CookieJar::new();
        assert!(
            !jar.insert_script("nav.test", cookie("sess=evil; Domain=other.test")),
            "the unrelated-domain write is blocked"
        );
        assert_eq!(
            jar.header(&url("http://other.test/"), NOW_MS),
            None,
            "the unrelated origin carries no cookie"
        );
        assert!(
            jar.insert_script("nav.test", cookie("sess=ok; Domain=test")),
            "the parent-domain write applies"
        );
        assert_eq!(
            jar.header(&url("http://nav.test/"), NOW_MS).as_deref(),
            Some("sess=ok"),
            "the parent-domain cookie rides the subdomain (the suffix rule)"
        );
    }

    // --- SameSite enforcement (leg 77, D85) --------------------------------
    //
    // The stored `SameSite` attribute gates the outgoing `Cookie` header
    // per request site: `Strict` rides same-site requests only, `Lax`
    // additionally rides cross-site top-level safe navigations, `None`
    // always rides. The site rule is the v0 host suffix rule (the D65
    // `domain_match`/D84 suffix posture — eTLD+1 is a recorded refinement).

    /// The request-site shape the enforcement tests drive (the D85 subset).
    fn site(initiator: Option<&str>, top_level: bool, safe_method: bool) -> RequestSite {
        RequestSite {
            initiator_host: initiator.map(str::to_string),
            top_level_navigation: top_level,
            safe_method,
        }
    }

    #[test]
    fn should_treat_equal_hosts_as_same_site() {
        assert!(same_site("example.test", "example.test"));
        assert!(same_site("EXAMPLE.test", "example.test"), "case-folded");
    }

    #[test]
    fn should_treat_dot_boundary_suffixes_as_same_site() {
        // The v0 site rule: one host is a dot-boundary suffix of the other
        // (the D84 Domain-suffix shape — `www.example.test` and
        // `example.test` share the registrable domain).
        assert!(same_site("www.example.test", "example.test"));
        assert!(same_site("example.test", "www.example.test"), "symmetric");
        assert!(same_site("a.b.example.test", "example.test"));
    }

    #[test]
    fn should_treat_unrelated_hosts_as_different_sites() {
        assert!(!same_site("example.test", "other.test"));
        // The dash is not a dot boundary — `evil-example.test` is not a
        // suffix of `example.test` (the boundary rule's whole point).
        assert!(!same_site("example.test", "evil-example.test"));
        assert!(!same_site("sub.example.test", "other.test"));
    }

    #[test]
    fn should_exact_match_ip_like_hosts() {
        // The D65 `domain_match` heuristic: an IP-like host never rides the
        // suffix rule (a dotted-decimal quad would misfire).
        assert!(same_site("1.2.3.4", "1.2.3.4"));
        assert!(!same_site("1.2.3.4", "2.3.4"));
        assert!(!same_site("example.test", "1.2.3.4"));
    }

    #[test]
    fn should_ride_a_strict_cookie_on_a_same_site_request() {
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("sid=1; SameSite=Strict"));
        let header = jar.header_with_site(
            &url("http://example.test/"),
            NOW_MS,
            &site(Some("example.test"), false, true),
        );
        assert_eq!(header.as_deref(), Some("sid=1"), "same-site rides");
    }

    #[test]
    fn should_block_a_strict_cookie_on_a_cross_site_request() {
        // The cookie must match the request URL for the gate to be the
        // blocker: a domain cookie spans `www.example.test`, and the
        // initiator `other.test` is cross-site from it.
        let mut jar = CookieJar::new();
        jar.insert(
            "example.test",
            cookie("sid=1; Domain=example.test; SameSite=Strict"),
        );
        let header = jar.header_with_site(
            &url("http://www.example.test/"),
            NOW_MS,
            &site(Some("other.test"), true, true),
        );
        assert_eq!(header, None, "cross-site Strict never rides");
    }

    #[test]
    fn should_ride_a_strict_cookie_without_an_initiator() {
        // The direct/address-bar shape: no cross-site context exists, so
        // the Strict cookie rides (the browser shape for direct entry).
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("sid=1; SameSite=Strict"));
        let header = jar.header_with_site(
            &url("http://example.test/"),
            NOW_MS,
            &site(None, true, true),
        );
        assert_eq!(header.as_deref(), Some("sid=1"));
    }

    #[test]
    fn should_ride_a_lax_cookie_on_a_same_site_request() {
        // `www.example.test` is same-site with the request host (the v0
        // suffix rule) — the Lax cookie rides regardless of the
        // top-level/method flags.
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("sid=1; SameSite=Lax"));
        let header = jar.header_with_site(
            &url("http://example.test/"),
            NOW_MS,
            &site(Some("www.example.test"), false, true),
        );
        assert_eq!(
            header.as_deref(),
            Some("sid=1"),
            "same-site rides regardless"
        );
    }

    #[test]
    fn should_ride_a_lax_cookie_on_a_cross_site_top_level_safe_request() {
        // The Lax defining behavior: a cross-site top-level GET navigation
        // carries the cookie (the link-click shape).
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("sid=1; SameSite=Lax"));
        let header = jar.header_with_site(
            &url("http://example.test/"),
            NOW_MS,
            &site(Some("other.test"), true, true),
        );
        assert_eq!(header.as_deref(), Some("sid=1"));
    }

    #[test]
    fn should_block_a_lax_cookie_on_a_cross_site_top_level_unsafe_request() {
        // A cross-site top-level POST (the form-submission shape) does not
        // carry the Lax cookie.
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("sid=1; SameSite=Lax"));
        let header = jar.header_with_site(
            &url("http://example.test/"),
            NOW_MS,
            &site(Some("other.test"), true, false),
        );
        assert_eq!(header, None);
    }

    #[test]
    fn should_block_a_lax_cookie_on_a_cross_site_subresource_request() {
        // A cross-site fetch/XHR (non-top-level) never carries the Lax
        // cookie — regardless of method.
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("sid=1; SameSite=Lax"));
        let header = jar.header_with_site(
            &url("http://example.test/api"),
            NOW_MS,
            &site(Some("other.test"), false, true),
        );
        assert_eq!(header, None);
    }

    #[test]
    fn should_ride_a_none_cookie_cross_site() {
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("sid=1; SameSite=None"));
        let header = jar.header_with_site(
            &url("http://example.test/"),
            NOW_MS,
            &site(Some("other.test"), false, true),
        );
        assert_eq!(header.as_deref(), Some("sid=1"), "None always rides");
    }

    #[test]
    fn should_ride_a_cookie_without_the_attribute_cross_site() {
        // The v0 posture: enforcement rides the stored attribute — a
        // cookie without `SameSite` rides unrestricted (the browser's
        // default-Lax is a recorded refinement, D85).
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("sess=1"));
        let header = jar.header_with_site(
            &url("http://example.test/"),
            NOW_MS,
            &site(Some("other.test"), false, true),
        );
        assert_eq!(header.as_deref(), Some("sess=1"));
    }

    #[test]
    fn should_drop_only_blocked_cookies_from_the_header() {
        // The mixed jar: the blocked pair drops, the riding pairs keep
        // their outgoing order (longer paths first, then insertion).
        let mut jar = CookieJar::new();
        jar.insert("example.test", cookie("blocked=1; SameSite=Strict"));
        jar.insert("example.test", cookie("lax=1; SameSite=Lax"));
        jar.insert("example.test", cookie("free=1"));
        // The cross-site request is a top-level safe navigation: the
        // Strict pair drops, the Lax pair rides the safe-top-level rule,
        // the attribute-less pair rides.
        let header = jar.header_with_site(
            &url("http://example.test/"),
            NOW_MS,
            &site(Some("other.test"), true, true),
        );
        assert_eq!(header.as_deref(), Some("lax=1; free=1"));
        // The same jar on a same-site request carries everything.
        let header = jar.header_with_site(
            &url("http://example.test/"),
            NOW_MS,
            &site(Some("example.test"), false, true),
        );
        assert_eq!(header.as_deref(), Some("blocked=1; lax=1; free=1"));
    }

    // --- HTTP-path Domain validation (leg 78, D86) --------------------------
    //
    // The response-storage path of the cookie jar carries the same
    // request-host suffix rule the script-write path has carried since
    // D84: a `Set-Cookie` whose `Domain` attribute does not suffix-match
    // the request host is ignored (the browser shape — the cookie never
    // lands), closing the recorded HTTP-path gap D84/D85 left standing.
    // The rule is the single source — `insert_script` and
    // `insert_from_response` share `domain_suffix_matches` (the D65
    // IP-like heuristic guards both).

    #[test]
    fn should_store_a_response_cookie_without_a_domain_attribute_as_host_only() {
        let mut jar = CookieJar::new();
        assert!(
            jar.insert_from_response("example.test", cookie("sid=1")),
            "the attribute-less cookie lands host-only"
        );
        assert_eq!(
            jar.header(&url("http://example.test/"), NOW_MS).as_deref(),
            Some("sid=1"),
            "the setting host carries it"
        );
        assert_eq!(
            jar.header(&url("http://www.example.test/"), NOW_MS),
            None,
            "a host-only cookie never spans the subdomain"
        );
    }

    #[test]
    fn should_store_a_response_cookie_whose_domain_suffix_matches_the_request_host() {
        let mut jar = CookieJar::new();
        assert!(
            jar.insert_from_response("www.example.test", cookie("sid=1; Domain=example.test")),
            "the suffix-matching domain cookie lands"
        );
        assert_eq!(
            jar.header(&url("http://example.test/"), NOW_MS).as_deref(),
            Some("sid=1"),
            "the domain cookie rides the parent host"
        );
        assert_eq!(
            jar.header(&url("http://sub.example.test/"), NOW_MS)
                .as_deref(),
            Some("sid=1"),
            "and the subdomain (the domain cookie spans)"
        );
    }

    #[test]
    fn should_store_a_response_cookie_whose_domain_equals_the_request_host() {
        let mut jar = CookieJar::new();
        assert!(
            jar.insert_from_response("example.test", cookie("sid=1; Domain=example.test")),
            "the equality shape lands (the D84 v0 subset)"
        );
        assert_eq!(
            jar.header(&url("http://example.test/"), NOW_MS).as_deref(),
            Some("sid=1")
        );
    }

    #[test]
    fn should_ignore_a_response_cookie_whose_domain_does_not_suffix_match_the_request_host() {
        let mut jar = CookieJar::new();
        assert!(
            !jar.insert_from_response("example.test", cookie("sid=1; Domain=other.test")),
            "the unrelated-domain cookie is ignored"
        );
        assert_eq!(
            jar.header(&url("http://other.test/"), NOW_MS),
            None,
            "the unrelated origin carries no cookie"
        );
        assert_eq!(
            jar.header(&url("http://example.test/"), NOW_MS),
            None,
            "the setting host carries nothing either — the cookie never landed"
        );
        assert_eq!(
            jar.revision(),
            0,
            "an ignored write does not bump the revision"
        );
    }

    #[test]
    fn should_ignore_a_response_cookie_whose_domain_is_a_dash_boundary_impostor() {
        // The boundary rule's whole point: `evil-example.test` is not a
        // dot-boundary suffix of `example.test` (the D84 shape rides the
        // HTTP path now).
        let mut jar = CookieJar::new();
        assert!(
            !jar.insert_from_response("example.test", cookie("sid=1; Domain=evil-example.test")),
            "the dash-boundary impostor is ignored"
        );
        assert_eq!(jar.revision(), 0);
    }

    #[test]
    fn should_exact_match_ip_like_request_hosts() {
        // The D65 IP-like heuristic: a dotted-decimal quad never rides the
        // suffix rule (`2.3.4` would suffix-match `1.2.3.4`), but the
        // equality shape lands.
        let mut jar = CookieJar::new();
        assert!(
            !jar.insert_from_response("1.2.3.4", cookie("sid=1; Domain=2.3.4")),
            "the quad misfire is blocked"
        );
        assert!(
            jar.insert_from_response("1.2.3.4", cookie("sid=1; Domain=1.2.3.4")),
            "the equality shape lands on the IP host"
        );
        assert_eq!(
            jar.header(&url("http://1.2.3.4/"), NOW_MS).as_deref(),
            Some("sid=1")
        );
    }

    #[test]
    fn should_not_let_a_script_write_a_domain_suffix_across_an_ip_like_origin() {
        // The consistency refinement (leg 78): the shared suffix helper
        // carries the IP-like guard, so the script-write path guards the
        // same shape (the pre-guard `insert_script` would have stored the
        // `2.3.4` suffix across the `1.2.3.4` origin).
        let mut jar = CookieJar::new();
        assert!(
            !jar.insert_script("1.2.3.4", cookie("sid=1; Domain=2.3.4")),
            "the script write fail-closes on the IP-like origin"
        );
        assert!(
            jar.insert_script("1.2.3.4", cookie("sid=1")),
            "the attribute-less script write still lands host-only"
        );
    }
}
