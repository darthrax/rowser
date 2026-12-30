//! Cross-origin policy primitives (leg 73, D81): the pure, hermetic checks
//! the fetch/XHR drain rides before and after the wire — the origin tuple
//! comparison, the mixed-content gate, the simple-request classification,
//! and the CORS response gate.
//!
//! The policy is engine semantics (plan §2: "A (hyper/rustls) + our
//! policy") and stays connector-independent like the rest of the D65
//! policy core: every function is pure over [`Url`]/[`Response`] values,
//! fully unit-testable with no sockets. The enforcement points ride the
//! consumers — the windowed fetch/XHR drain (D75/D76) gates its queue
//! through these primitives; the link navigation and the (unwired)
//! subresource loads will ride them when they land.
//!
//! See docs/decisions.md D81 for the recorded shape and refinement list.

use std::fmt;

use crate::message::{Method, Response};
use crate::url::Url;

/// Whether two URLs share the same origin — the tuple comparison the
/// cross-origin policy keys off (scheme + host + port, each normalized at
/// parse: lowercase scheme/host, default ports omitted — [`Url::origin`]).
///
/// Only `http`/`https` URLs carry an origin (the D79 posture); two opaque
/// URLs are never same-origin with each other or with a real origin.
///
/// ```
/// use rowser_net::{Url, same_origin};
///
/// assert!(same_origin(
///     &Url::parse("https://a.com/x").unwrap(),
///     &Url::parse("https://a.com:443/y").unwrap(),
/// ));
/// assert!(!same_origin(
///     &Url::parse("http://a.com/").unwrap(),
///     &Url::parse("https://a.com/").unwrap(),
/// ));
/// ```
#[must_use]
pub fn same_origin(a: &Url, b: &Url) -> bool {
    match (a.origin(), b.origin()) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Whether loading `resource` from `page` is **mixed content**: the page
/// is secure (`https`) and the resource is plain (`http`) — the v0
/// policy blocks it before the wire (the N3 shape; the browser's
/// optionally-blockable/upgradable nuances are recorded refinements).
///
/// Only `http`/`https` schemes exist in the v0 URL model, so the check is
/// the scheme pair; the reverse direction (a plain page loading a secure
/// resource) is safe and admitted.
#[must_use]
pub fn is_mixed_content(page: &Url, resource: &Url) -> bool {
    page.scheme == "https" && resource.scheme == "http"
}

/// The fetch-spec safelisted request-header names (case-insensitive) —
/// the headers a simple request may carry without a preflight. Anything
/// else (e.g. `Authorization`, custom headers) makes the request
/// non-simple.
const SAFELISTED_REQUEST_HEADERS: [&str; 4] = [
    "accept",
    "accept-language",
    "content-language",
    "content-type",
];

/// The fetch-spec safelisted `Content-Type` media types (the value's
/// parameters are ignored — the media type before the first `;`).
const SAFELISTED_CONTENT_TYPES: [&str; 3] = [
    "application/x-www-form-urlencoded",
    "multipart/form-data",
    "text/plain",
];

/// Whether a request is a **simple request** (the fetch spec's
/// preflight-free class): the method is `GET`/`HEAD`/`POST`, every header
/// name is safelisted, and a `Content-Type` header (if present) carries a
/// safelisted media type. The v0 realm-side request carries no headers at
/// all (the init dict admits method + body only — D75), so the header
/// gates are future-proofing for the header-carrying shapes; the method
/// gate is the live one.
#[must_use]
pub fn is_simple_request(method: &Method, headers: &[(String, String)]) -> bool {
    if !matches!(method, Method::Get | Method::Head | Method::Post) {
        return false;
    }
    headers.iter().all(|(name, value)| {
        let lower = name.to_ascii_lowercase();
        if lower == "content-type" {
            let media_type = value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            SAFELISTED_CONTENT_TYPES.contains(&media_type.as_str())
        } else {
            SAFELISTED_REQUEST_HEADERS.contains(&lower.as_str())
        }
    })
}

/// Why a cross-origin response is not visible to the page's script (the
/// v0 gate's fail-closed taxonomy — the drain renders each variant into
/// the rejection message, the D66 string-taxonomy posture).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorsBlock {
    /// The response carried no `Access-Control-Allow-Origin` header.
    MissingAllowOrigin,
    /// The response allowed any origin (`*`) while the request carried
    /// credentials — the credentialed shape requires an explicit origin.
    WildcardWithCredentials,
    /// The `Access-Control-Allow-Origin` value does not exactly match the
    /// page origin (a comma-separated list is not an exact match in v0).
    OriginMismatch,
    /// The request carried credentials and the origin matched, but the
    /// response lacks `Access-Control-Allow-Credentials: true`.
    MissingCredentialsPermission,
}

impl fmt::Display for CorsBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingAllowOrigin => write!(
                f,
                "the cross-origin response lacks the Access-Control-Allow-Origin header"
            ),
            Self::WildcardWithCredentials => write!(
                f,
                "the cross-origin response allows any origin (*) while the request carries credentials"
            ),
            Self::OriginMismatch => write!(
                f,
                "the cross-origin response's Access-Control-Allow-Origin does not match the page origin"
            ),
            Self::MissingCredentialsPermission => write!(
                f,
                "the credentialed cross-origin response lacks Access-Control-Allow-Credentials: true"
            ),
        }
    }
}

impl std::error::Error for CorsBlock {}

/// The CORS response gate: whether a cross-origin response is visible to
/// the page's script. `page_origin` is the page's normalized origin string
/// (the [`Url::origin`] shape); `credentialed` reports whether the request
/// carried credentials (the v0 drain keys it off the cookie jar — a
/// request the jar would attach cookies to).
///
/// Rules (the v0 subset — the recorded refinement list in D81 carries the
/// rest):
///
/// - `Access-Control-Allow-Origin` must be present; a missing header
///   blocks ([`CorsBlock::MissingAllowOrigin`]).
/// - `*` admits the response only without credentials (a credentialed
///   request requires an explicit origin — [`CorsBlock::
///   WildcardWithCredentials`]).
/// - An exact match against `page_origin` admits the response; a
///   credentialed match additionally requires
///   `Access-Control-Allow-Credentials: true` (ASCII case-insensitive)
///   ([`CorsBlock::MissingCredentialsPermission`]).
/// - Anything else is [`CorsBlock::OriginMismatch`].
///
/// ```
/// use rowser_net::{CorsBlock, Response, Url, cors_response_check};
///
/// let response = Response {
///     status: 200,
///     headers: vec![("Access-Control-Allow-Origin".into(), "http://page.test".into())],
///     body: Vec::new(),
///     url: Url::parse("http://api.test/").unwrap(),
/// };
/// assert!(cors_response_check("http://page.test", &response, false).is_ok());
/// assert_eq!(
///     cors_response_check("http://page.test", &response, true),
///     Err(CorsBlock::MissingCredentialsPermission),
/// );
/// ```
pub fn cors_response_check(
    page_origin: &str,
    response: &Response,
    credentialed: bool,
) -> Result<(), CorsBlock> {
    let Some(allow_origin) = response
        .header("access-control-allow-origin")
        .map(str::trim)
    else {
        return Err(CorsBlock::MissingAllowOrigin);
    };
    if allow_origin == "*" {
        return if credentialed {
            Err(CorsBlock::WildcardWithCredentials)
        } else {
            Ok(())
        };
    }
    if allow_origin != page_origin {
        return Err(CorsBlock::OriginMismatch);
    }
    if credentialed {
        let permission = response
            .header("access-control-allow-credentials")
            .map(|value| value.trim().to_ascii_lowercase());
        if permission.as_deref() != Some("true") {
            return Err(CorsBlock::MissingCredentialsPermission);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::message::{Method, Response};
    use crate::policy::{
        CorsBlock, cors_response_check, is_mixed_content, is_simple_request, same_origin,
    };
    use crate::url::Url;

    fn url(input: &str) -> Url {
        Url::parse(input).expect("the test URL must parse")
    }

    /// A 200 response over `body` with the given header pairs — the
    /// gate's assertion surface (the wire codec is not under test here).
    fn response(headers: &[(&str, &str)]) -> Response {
        Response {
            status: 200,
            headers: headers
                .iter()
                .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
                .collect(),
            body: Vec::new(),
            url: url("http://api.test/data"),
        }
    }

    // --- same_origin ---------------------------------------------------------

    #[test]
    fn should_match_origins_ignoring_default_ports() {
        assert!(same_origin(
            &url("http://a.com/"),
            &url("http://a.com:80/other")
        ));
        assert!(same_origin(
            &url("https://a.com"),
            &url("https://a.com:443/x")
        ));
    }

    #[test]
    fn should_not_match_origins_differing_in_scheme_host_or_port() {
        assert!(!same_origin(&url("http://a.com/"), &url("https://a.com/")));
        assert!(!same_origin(&url("http://a.com/"), &url("http://b.com/")));
        assert!(!same_origin(
            &url("http://a.com:8000/"),
            &url("http://a.com:8001/")
        ));
        assert!(!same_origin(
            &url("http://a.com/"),
            &url("http://a.com:81/")
        ));
    }

    #[test]
    fn should_not_match_opaque_origins() {
        // Only http(s) URLs carry an origin (the D79 posture); two opaque
        // URLs are never same-origin with each other or with a real origin.
        assert!(!same_origin(
            &url("file://localhost/a"),
            &url("file://localhost/b")
        ));
        assert!(!same_origin(
            &url("http://a.com/"),
            &url("file://localhost/a")
        ));
    }

    // --- is_mixed_content ----------------------------------------------------

    #[test]
    fn should_flag_http_resources_on_https_pages() {
        assert!(is_mixed_content(
            &url("https://page.test/"),
            &url("http://api.test/data")
        ));
    }

    #[test]
    fn should_admit_same_scheme_and_safe_direction_combinations() {
        assert!(!is_mixed_content(
            &url("http://page.test/"),
            &url("http://api.test/data")
        ));
        assert!(!is_mixed_content(
            &url("https://page.test/"),
            &url("https://api.test/data")
        ));
        // The safe direction (a secure page loading a secure resource over
        // a plain page's scheme) is not mixed content.
        assert!(!is_mixed_content(
            &url("http://page.test/"),
            &url("https://api.test/data")
        ));
    }

    // --- is_simple_request ---------------------------------------------------

    #[test]
    fn should_admit_get_head_post_without_headers() {
        assert!(is_simple_request(&Method::Get, &[]));
        assert!(is_simple_request(&Method::Head, &[]));
        assert!(is_simple_request(&Method::Post, &[]));
    }

    #[test]
    fn should_reject_methods_outside_the_simple_set() {
        assert!(!is_simple_request(&Method::Put, &[]));
        assert!(!is_simple_request(&Method::Delete, &[]));
        assert!(!is_simple_request(&Method::Options, &[]));
        assert!(!is_simple_request(&Method::Patch, &[]));
        assert!(!is_simple_request(&Method::Other("FOO".to_owned()), &[]));
    }

    #[test]
    fn should_admit_safelisted_content_types() {
        for content_type in [
            "text/plain",
            "text/plain;charset=utf-8",
            "application/x-www-form-urlencoded",
            "multipart/form-data; boundary=x",
        ] {
            assert!(
                is_simple_request(
                    &Method::Post,
                    &[("Content-Type".to_string(), content_type.to_string())]
                ),
                "{content_type} must be safelisted"
            );
        }
    }

    #[test]
    fn should_reject_non_safelisted_content_types() {
        assert!(!is_simple_request(
            &Method::Post,
            &[("Content-Type".to_string(), "application/json".to_string())]
        ));
    }

    #[test]
    fn should_admit_safelisted_headers() {
        assert!(is_simple_request(
            &Method::Get,
            &[
                ("Accept".to_string(), "*/*".to_string()),
                ("Accept-Language".to_string(), "en".to_string()),
                ("Content-Language".to_string(), "en".to_string()),
            ]
        ));
    }

    #[test]
    fn should_reject_non_safelisted_headers() {
        assert!(!is_simple_request(
            &Method::Get,
            &[("X-Custom".to_string(), "1".to_string())]
        ));
        assert!(!is_simple_request(
            &Method::Post,
            &[("Authorization".to_string(), "Bearer x".to_string())]
        ));
    }

    // --- cors_response_check -------------------------------------------------

    #[test]
    fn should_admit_a_matching_allow_origin() {
        let result = cors_response_check(
            "http://page.test",
            &response(&[("Access-Control-Allow-Origin", "http://page.test")]),
            false,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn should_compare_the_allow_origin_exactly() {
        // Origins are normalized lowercase at parse; the gate compares
        // exactly — a differently-cased header value is a mismatch.
        let result = cors_response_check(
            "http://page.test",
            &response(&[("Access-Control-Allow-Origin", "HTTP://page.test")]),
            false,
        );
        assert_eq!(result, Err(CorsBlock::OriginMismatch));
    }

    #[test]
    fn should_block_a_missing_allow_origin() {
        let result = cors_response_check("http://page.test", &response(&[]), false);
        assert_eq!(result, Err(CorsBlock::MissingAllowOrigin));
    }

    #[test]
    fn should_admit_a_wildcard_without_credentials() {
        let result = cors_response_check(
            "http://page.test",
            &response(&[("Access-Control-Allow-Origin", "*")]),
            false,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn should_block_a_wildcard_with_credentials() {
        let result = cors_response_check(
            "http://page.test",
            &response(&[("Access-Control-Allow-Origin", "*")]),
            true,
        );
        assert_eq!(result, Err(CorsBlock::WildcardWithCredentials));
    }

    #[test]
    fn should_block_a_mismatched_allow_origin() {
        let result = cors_response_check(
            "http://page.test",
            &response(&[("Access-Control-Allow-Origin", "http://other.test")]),
            false,
        );
        assert_eq!(result, Err(CorsBlock::OriginMismatch));
        // A comma-separated list is not an exact match in v0 (recorded).
        let result = cors_response_check(
            "http://page.test",
            &response(&[(
                "Access-Control-Allow-Origin",
                "http://page.test, http://other.test",
            )]),
            false,
        );
        assert_eq!(result, Err(CorsBlock::OriginMismatch));
    }

    #[test]
    fn should_admit_a_credentialed_response_with_permission() {
        let headers = &[
            ("Access-Control-Allow-Origin", "http://page.test"),
            ("Access-Control-Allow-Credentials", "true"),
        ];
        assert!(cors_response_check("http://page.test", &response(headers), true).is_ok());
        // The permission value is ASCII case-insensitive.
        let headers = &[
            ("Access-Control-Allow-Origin", "http://page.test"),
            ("Access-Control-Allow-Credentials", "TRUE"),
        ];
        assert!(cors_response_check("http://page.test", &response(headers), true).is_ok());
    }

    #[test]
    fn should_block_a_credentialed_response_without_permission() {
        let result = cors_response_check(
            "http://page.test",
            &response(&[("Access-Control-Allow-Origin", "http://page.test")]),
            true,
        );
        assert_eq!(result, Err(CorsBlock::MissingCredentialsPermission));
        // A non-"true" permission value is no permission.
        let result = cors_response_check(
            "http://page.test",
            &response(&[
                ("Access-Control-Allow-Origin", "http://page.test"),
                ("Access-Control-Allow-Credentials", "false"),
            ]),
            true,
        );
        assert_eq!(result, Err(CorsBlock::MissingCredentialsPermission));
    }

    #[test]
    fn should_not_require_permission_for_a_non_credentialed_exact_match() {
        let result = cors_response_check(
            "http://page.test",
            &response(&[("Access-Control-Allow-Origin", "http://page.test")]),
            false,
        );
        assert!(result.is_ok());
    }
}
