//! Content Security Policy v0 (leg 74, D82): the pure, hermetic policy
//! machinery — the header-value parser, the source-list matcher, and the
//! connect-class check the fetch/XHR drain rides before the wire.
//!
//! The policy is engine semantics (plan §2: "A (hyper/rustls) + our
//! policy") and stays connector-independent like the rest of the D65
//! policy core: every function is pure over [`Url`] values, fully
//! unit-testable with no sockets. The delivery and the enforcement ride
//! the consumers — the windowed app delivers the document's
//! `Content-Security-Policy` / `Content-Security-Policy-Report-Only`
//! headers to its state, and the drain ([`csp_connect_check`] at the
//! fetch/XHR queue) gates the connect class through this module.
//!
//! See docs/decisions.md D82 for the recorded shape and refinement list.

use std::fmt;

use crate::policy::same_origin;
use crate::url::{Url, is_scheme_char};

/// A parsed Content Security Policy: the directive list of one header
/// value (the v0 subset — the grammar's directive/source productions;
/// the enforcement points consult the directives they know).
///
/// ```
/// use rowser_net::CspPolicy;
///
/// let policy = CspPolicy::parse("default-src 'self'; connect-src api.test")
///     .expect("the policy must parse");
/// assert!(
///     rowser_net::csp_connect_check(
///         &policy,
///         &rowser_net::Url::parse("http://nav.test/").unwrap(),
///         &rowser_net::Url::parse("http://api.test/x").unwrap(),
///     )
///     .is_none(),
///     "connect-src admits the api host"
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CspPolicy {
    directives: Vec<CspDirective>,
}

/// One parsed directive: the lowercased directive name and its source
/// list (the grammar requires at least one source — a bare name is
/// malformed).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CspDirective {
    name: String,
    sources: Vec<CspSource>,
}

/// One parsed source token (the v0 grammar's productions).
#[derive(Debug, Clone, PartialEq, Eq)]
enum CspSource {
    /// `'self'` — the page's own origin.
    SelfOrigin,
    /// `'none'` — admits nothing.
    None,
    /// A quoted keyword v0 does not enforce (`'unsafe-inline'` and
    /// friends) — matches nothing; the keyword's enforcement is a
    /// recorded refinement.
    UnrecognizedKeyword,
    /// `*` — admits any target.
    Any,
    /// A scheme source (`https:`) — admits any URL with that scheme.
    Scheme(String),
    /// A host source (`api.test`, `*.api.test`) with an optional port —
    /// the exact host, the subdomain wildcard, and the port semantics
    /// the matcher records.
    Host {
        wildcard: bool,
        host: String,
        port: Option<u16>,
    },
}

/// Why a policy header value could not be parsed (the fail-closed
/// taxonomy — the header-delivery shape: any malformed directive rejects
/// the whole policy, the browser shape for header policies).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CspPolicyError {
    /// A directive carried a name but no source token — the grammar
    /// requires at least one.
    EmptySourceList {
        /// The offending directive's name (lowercased).
        directive: String,
    },
    /// A source token could not be parsed (a bad port, an unterminated
    /// or empty keyword, an embedded wildcard, an empty host, or an
    /// invalid scheme name).
    BadSource {
        /// The offending source token, verbatim.
        source: String,
    },
}

impl fmt::Display for CspPolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySourceList { directive } => {
                write!(f, "the CSP directive '{directive}' carries no source")
            }
            Self::BadSource { source } => {
                write!(f, "the CSP source '{source}' is malformed")
            }
        }
    }
}

impl std::error::Error for CspPolicyError {}

/// Why a request violated the document's policy (the v0 connect class —
/// the drain renders it into the rejection message, the D81
/// string-taxonomy posture).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CspViolation {
    /// The effective directive that blocked the request (`connect-src`,
    /// or the `default-src` fallback when `connect-src` is absent).
    pub directive: String,
    /// The blocked target URL.
    pub target: Url,
}

impl fmt::Display for CspViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the Content Security Policy directive '{}' blocks the request to {}",
            self.directive, self.target
        )
    }
}

impl CspPolicy {
    /// Parses one policy header value: the directive list separated by
    /// `;`, each directive a name and its whitespace-separated source
    /// list. Directive names are ASCII-case-folded; source tokens are
    /// lowercased where the grammar lowercases (hosts, schemes).
    ///
    /// The header-delivery shape (the browser posture): **any malformed
    /// directive rejects the whole policy** — a partially enforced
    /// policy is a silently weaker policy, and the workspace's
    /// fail-closed culture refuses to guess. Whitespace-only segments
    /// (an empty directive between separators) are skipped, not
    /// malformed.
    ///
    /// # Errors
    ///
    /// Returns [`CspPolicyError::EmptySourceList`] when a directive
    /// carries no source token and [`CspPolicyError::BadSource`] when a
    /// source token fails the v0 grammar.
    pub fn parse(header: &str) -> Result<Self, CspPolicyError> {
        let mut directives = Vec::new();
        for segment in header.split(';') {
            let segment = segment.trim();
            if segment.is_empty() {
                // Whitespace around a separator — not a directive.
                continue;
            }
            let (name_raw, rest) = match segment.split_once(char::is_whitespace) {
                Some((name, rest)) => (name, rest),
                None => (segment, ""),
            };
            let name = name_raw.to_ascii_lowercase();
            let mut sources = Vec::new();
            for token in rest.split_whitespace() {
                sources.push(
                    parse_source(token).ok_or_else(|| CspPolicyError::BadSource {
                        source: token.to_owned(),
                    })?,
                );
            }
            if sources.is_empty() {
                return Err(CspPolicyError::EmptySourceList { directive: name });
            }
            directives.push(CspDirective { name, sources });
        }
        Ok(Self { directives })
    }
}

/// Parses one source token under the v0 grammar (the `*`, the quoted
/// keyword, the scheme source, and the host source productions);
/// `None` is the malformed shape the parse maps to
/// [`CspPolicyError::BadSource`].
fn parse_source(token: &str) -> Option<CspSource> {
    if token == "*" {
        return Some(CspSource::Any);
    }
    if let Some(rest) = token.strip_prefix('\'') {
        let keyword = rest.strip_suffix('\'')?;
        if keyword.is_empty() || keyword.contains('\'') {
            return None;
        }
        return Some(match keyword {
            "self" => CspSource::SelfOrigin,
            "none" => CspSource::None,
            _ => CspSource::UnrecognizedKeyword,
        });
    }
    if let Some(scheme) = token.strip_suffix(':') {
        if scheme.is_empty() || !scheme.chars().all(is_scheme_char) {
            return None;
        }
        return Some(CspSource::Scheme(scheme.to_ascii_lowercase()));
    }
    // The host source: [ "*." ] host [ ":" port ].
    let (host_raw, port_raw) = match token.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (token, None),
    };
    if host_raw.is_empty() {
        return None;
    }
    let (wildcard, host_raw) = match host_raw.strip_prefix("*.") {
        Some(suffix) if !suffix.is_empty() => (true, suffix),
        Some(_) => return None,
        None => (false, host_raw),
    };
    if !host_raw
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return None;
    }
    let host = host_raw.to_ascii_lowercase();
    let port = match port_raw {
        None => None,
        Some("") => return None,
        Some(port) => Some(port.parse::<u16>().ok()?),
    };
    Some(CspSource::Host {
        wildcard,
        host,
        port,
    })
}

/// Whether one source admits the target under the page's origin (the
/// v0 matcher — the recorded shape: `'self'` is the origin tuple, the
/// wildcard host is a strict subdomain (one or more labels, not the
/// apex), a port-less host source admits any port, and a source port
/// matches the target's effective port — the scheme's default standing
/// in for an absent target port).
fn source_matches(source: &CspSource, page: &Url, target: &Url) -> bool {
    match source {
        CspSource::SelfOrigin => same_origin(page, target),
        CspSource::None | CspSource::UnrecognizedKeyword => false,
        CspSource::Any => true,
        CspSource::Scheme(scheme) => target.scheme == *scheme,
        CspSource::Host {
            wildcard,
            host,
            port,
        } => {
            let host_matches = if *wildcard {
                // `*.api.test` admits `a.api.test` and `a.b.api.test`
                // (the suffix carries the dot) but not the apex.
                target.host.ends_with(&format!(".{host}"))
            } else {
                target.host == *host
            };
            if !host_matches {
                return false;
            }
            match port {
                None => true,
                Some(port) => {
                    let effective = target
                        .port
                        .or_else(|| Url::default_port_for_scheme(&target.scheme));
                    effective == Some(*port)
                }
            }
        }
    }
}

/// The connect-class check the drain rides: the effective directive is
/// `connect-src` when present, else `default-src`, else the class is
/// unrestricted (the browser shape — an unrelated directive does not
/// gate the connect class). A target is admitted when **any** source of
/// the list admits it (the union shape); otherwise the violation names
/// the effective directive and the blocked target.
///
/// ```
/// use rowser_net::{Url, csp_connect_check, CspPolicy};
///
/// let policy = CspPolicy::parse("connect-src 'self'").unwrap();
/// let page = Url::parse("http://nav.test/").unwrap();
/// assert!(csp_connect_check(&policy, &page, &Url::parse("http://nav.test/a").unwrap()).is_none());
/// assert!(csp_connect_check(&policy, &page, &Url::parse("http://api.test/a").unwrap()).is_some());
/// ```
#[must_use]
pub fn csp_connect_check(policy: &CspPolicy, page: &Url, target: &Url) -> Option<CspViolation> {
    let directive = policy
        .directives
        .iter()
        .find(|directive| directive.name == "connect-src")
        .or_else(|| {
            policy
                .directives
                .iter()
                .find(|directive| directive.name == "default-src")
        })?;
    if directive
        .sources
        .iter()
        .any(|source| source_matches(source, page, target))
    {
        None
    } else {
        Some(CspViolation {
            directive: directive.name.clone(),
            target: target.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(url: &str) -> Url {
        Url::parse(url).expect("the test page URL must parse")
    }

    fn target(url: &str) -> Url {
        Url::parse(url).expect("the test target URL must parse")
    }

    /// Parses `header` and asserts the connect-class verdict for
    /// `page` → `target` (the check's assertion surface).
    fn connect(header: &str, page_url: &str, target_url: &str) -> Option<CspViolation> {
        let policy = CspPolicy::parse(header).expect("the test policy must parse");
        csp_connect_check(&policy, &page(page_url), &target(target_url))
    }

    // --- parse ---------------------------------------------------------------

    #[test]
    fn should_parse_directives_and_sources() {
        let policy =
            CspPolicy::parse("default-src 'self'; connect-src api.test:8080; script-src https:")
                .expect("the policy must parse");
        assert_eq!(policy.directives.len(), 3);
        assert_eq!(policy.directives[0].name, "default-src");
        assert_eq!(
            policy.directives[0].sources,
            vec![CspSource::SelfOrigin],
            "the quoted keyword rides"
        );
        assert_eq!(policy.directives[1].name, "connect-src");
        assert_eq!(
            policy.directives[1].sources,
            vec![CspSource::Host {
                wildcard: false,
                host: "api.test".to_owned(),
                port: Some(8080),
            }],
            "the host source with its port rides"
        );
        assert_eq!(policy.directives[2].name, "script-src");
        assert_eq!(
            policy.directives[2].sources,
            vec![CspSource::Scheme("https".to_owned())],
            "the scheme source rides"
        );
    }

    #[test]
    fn should_skip_empty_segments_and_trim_whitespace() {
        // Whitespace around separators is not a directive; the parser
        // skips the empty segments and trims the tokens.
        let policy = CspPolicy::parse("  default-src   'self'  ;  ; connect-src *  ")
            .expect("the policy must parse");
        assert_eq!(policy.directives.len(), 2);
        assert_eq!(policy.directives[0].name, "default-src");
        assert_eq!(policy.directives[1].sources, vec![CspSource::Any]);
    }

    #[test]
    fn should_accept_an_empty_policy() {
        // An empty header value parses to zero directives — the connect
        // check admits everything (nothing is restricted).
        let policy = CspPolicy::parse("").expect("the empty policy must parse");
        assert!(policy.directives.is_empty());
        assert_eq!(
            csp_connect_check(
                &policy,
                &page("http://nav.test/"),
                &target("http://other.test/")
            ),
            None
        );
    }

    #[test]
    fn should_reject_a_directive_without_sources() {
        // The grammar requires at least one source per directive — a
        // bare name is malformed.
        assert_eq!(
            CspPolicy::parse("default-src;"),
            Err(CspPolicyError::EmptySourceList {
                directive: "default-src".to_owned()
            })
        );
        assert_eq!(
            CspPolicy::parse("default-src 'self'; script-src"),
            Err(CspPolicyError::EmptySourceList {
                directive: "script-src".to_owned()
            }),
            "the malformed directive is named"
        );
    }

    #[test]
    fn should_reject_malformed_sources() {
        // The v0 grammar: a bad port, an unterminated or empty keyword,
        // an embedded wildcard, an empty wildcard suffix, an empty host,
        // or an invalid scheme name all fail the policy (the header
        // shape: any malformed directive rejects the whole policy).
        // (`example.com:` is *not* malformed — the scheme production
        // allows dots, so it parses as a scheme source that matches
        // nothing.)
        for header in [
            "default-src example.com:abc",
            "default-src 'self",
            "default-src ''",
            "default-src exa*mple.com",
            "default-src *.",
            "default-src *foo",
            "default-src :8080",
            "default-src ht_tp:",
        ] {
            assert!(
                matches!(
                    CspPolicy::parse(header),
                    Err(CspPolicyError::BadSource { .. })
                ),
                "{header:?} must fail as a bad source"
            );
        }
    }

    #[test]
    fn should_lowercase_the_directive_name_and_host_source() {
        let policy = CspPolicy::parse("DEFAULT-SRC API.TEST:8080").expect("the policy must parse");
        assert_eq!(policy.directives[0].name, "default-src");
        assert_eq!(
            policy.directives[0].sources,
            vec![CspSource::Host {
                wildcard: false,
                host: "api.test".to_owned(),
                port: Some(8080),
            }]
        );
    }

    // --- csp_connect_check ---------------------------------------------------

    #[test]
    fn should_admit_everything_without_a_relevant_directive() {
        // No connect-src and no default-src: the connect class is
        // unrestricted (the browser shape — an unrelated directive does
        // not gate the connect class).
        assert_eq!(
            connect(
                "script-src 'none'",
                "http://nav.test/",
                "http://other.test/"
            ),
            None
        );
        assert_eq!(connect("", "http://nav.test/", "http://other.test/"), None);
    }

    #[test]
    fn should_prefer_connect_src_over_default_src() {
        // connect-src present: default-src does not gate the connect
        // class — the violation names connect-src.
        let header = "default-src 'none'; connect-src api.test";
        assert_eq!(
            connect(header, "http://nav.test/", "http://api.test/x"),
            None
        );
        let violation = connect(header, "http://nav.test/", "http://other.test/x")
            .expect("the other host must violate");
        assert_eq!(violation.directive, "connect-src");
        assert_eq!(violation.target, target("http://other.test/x"));
    }

    #[test]
    fn should_fall_back_to_default_src() {
        // connect-src absent: default-src gates the connect class.
        let header = "default-src 'self'";
        assert_eq!(
            connect(header, "http://nav.test/", "http://nav.test/a"),
            None
        );
        let violation = connect(header, "http://nav.test/", "http://other.test/")
            .expect("the cross-origin target must violate");
        assert_eq!(violation.directive, "default-src");
    }

    #[test]
    fn should_match_the_self_keyword() {
        // 'self' admits the page's own origin — scheme, host, and port
        // (default ports normalize: :80 on an http page is the page).
        assert_eq!(
            connect(
                "connect-src 'self'",
                "http://nav.test/",
                "http://nav.test/a"
            ),
            None
        );
        assert_eq!(
            connect(
                "connect-src 'self'",
                "http://nav.test/",
                "http://nav.test:80/b"
            ),
            None
        );
        assert!(
            connect(
                "connect-src 'self'",
                "http://nav.test/",
                "http://other.test/"
            )
            .is_some()
        );
        assert!(
            connect(
                "connect-src 'self'",
                "http://nav.test/",
                "https://nav.test/"
            )
            .is_some(),
            "the scheme differs: not self"
        );
    }

    #[test]
    fn should_match_the_none_keyword() {
        // 'none' admits nothing — not even a same-origin request.
        assert!(
            connect(
                "connect-src 'none'",
                "http://nav.test/",
                "http://nav.test/a"
            )
            .is_some()
        );
    }

    #[test]
    fn should_match_the_wildcard() {
        assert_eq!(
            connect("connect-src *", "http://nav.test/", "http://other.test/"),
            None
        );
        assert_eq!(
            connect("connect-src *", "https://nav.test/", "https://other.test/"),
            None
        );
    }

    #[test]
    fn should_match_scheme_sources() {
        let header = "connect-src https:";
        assert_eq!(
            connect(header, "http://nav.test/", "https://api.test/x"),
            None
        );
        assert!(connect(header, "http://nav.test/", "http://api.test/x").is_some());
    }

    #[test]
    fn should_match_host_sources_exactly() {
        // An exact host source admits the host (any port — the source
        // carries none) and nothing else: not subdomains, not other hosts.
        let header = "connect-src api.test";
        assert_eq!(
            connect(header, "http://nav.test/", "http://api.test/x"),
            None
        );
        assert_eq!(
            connect(header, "http://nav.test/", "https://api.test:8443/x"),
            None,
            "a port-less source admits any port"
        );
        assert!(connect(header, "http://nav.test/", "http://sub.api.test/x").is_some());
        assert!(connect(header, "http://nav.test/", "http://other.test/x").is_some());
    }

    #[test]
    fn should_match_wildcard_subdomains() {
        // *.api.test admits any subdomain (one or more labels) and not
        // the apex itself.
        let header = "connect-src *.api.test";
        assert_eq!(
            connect(header, "http://nav.test/", "http://a.api.test/x"),
            None
        );
        assert_eq!(
            connect(header, "http://nav.test/", "http://a.b.api.test/x"),
            None,
            "multi-label subdomains ride"
        );
        assert!(connect(header, "http://nav.test/", "http://api.test/x").is_some());
        assert!(connect(header, "http://nav.test/", "http://other.test/x").is_some());
    }

    #[test]
    fn should_compare_ports_with_default_normalization() {
        // A source port matches the target's effective port (the default
        // port for the scheme stands in for an absent target port).
        let header = "connect-src api.test:8080";
        assert_eq!(
            connect(header, "http://nav.test/", "http://api.test:8080/x"),
            None
        );
        assert!(connect(header, "http://nav.test/", "http://api.test:9090/x").is_some());
        assert!(connect(header, "http://nav.test/", "http://api.test/x").is_some());
        // The default port rides equivalently on both sides.
        assert_eq!(
            connect(
                "connect-src api.test:80",
                "http://nav.test/",
                "http://api.test/x"
            ),
            None
        );
        assert_eq!(
            connect(
                "connect-src api.test:443",
                "https://nav.test/",
                "https://api.test/x"
            ),
            None
        );
    }

    #[test]
    fn should_admit_when_any_source_matches() {
        // The source list is a union: 'none' matches nothing, the host
        // source admits its host — the list admits the host.
        let header = "connect-src 'none' api.test";
        assert_eq!(
            connect(header, "http://nav.test/", "http://api.test/x"),
            None
        );
        assert!(connect(header, "http://nav.test/", "http://other.test/x").is_some());
    }

    #[test]
    fn should_never_match_an_unrecognized_keyword() {
        // 'unsafe-inline' and friends carry no v0 enforcement meaning —
        // they match nothing; 'self' still applies in the same list.
        let header = "connect-src 'unsafe-inline' 'self'";
        assert_eq!(
            connect(header, "http://nav.test/", "http://nav.test/a"),
            None
        );
        assert!(connect(header, "http://nav.test/", "http://other.test/a").is_some());
    }
}
