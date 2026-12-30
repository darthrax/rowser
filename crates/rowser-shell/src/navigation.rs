//! Navigation behavior: the shell's navigation surface over the net stack
//! (leg 60, D68).
//!
//! The shell owns wall time and the cookie jar's lifetime (the D56
//! posture: the net stack stays host-driven for hermetic tests; the shell
//! wires the wall clock here). [`Navigation`] rides `Client::fetch` —
//! cookies and redirects included (D65/D66) — over an injected
//! [`Connector`], so the surface is testable offline against a mock
//! connector (the D66 shape) and the real transport (D67's
//! [`SocketConnector`], rowser-net) is a drop-in.

use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rowser_net::{Client, Connector, CookieJar, NetError, Request, RequestSite, Url};

/// The outcome of one navigation: the final URL after any redirects, the
/// response status, the response headers, and the document body decoded
/// as UTF-8.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationResult {
    /// The URL the response finally came from (the redirect chain's end).
    pub final_url: Url,
    /// The response status code, reported verbatim (rendering an error
    /// page is a later slice — v0 hands the body to the caller).
    pub status: u16,
    /// The response headers in wire order (leg 74, D82 — the names keep
    /// their case, the D81 posture): the document's CSP delivery reads
    /// the policy headers from here.
    pub headers: Vec<(String, String)>,
    /// The response body decoded as UTF-8 (v0 is UTF-8-only, fail-closed;
    /// encoding sniffing is a recorded refinement).
    pub html: String,
}

/// Why a navigation failed.
#[derive(Debug)]
pub enum NavError {
    /// The net stack failed (transport, codec, redirects — the D66
    /// taxonomy rides through unchanged).
    Net(NetError),
    /// The response body was not valid UTF-8. v0 decodes HTML as UTF-8
    /// fail-closed; encoding sniffing is a recorded refinement.
    InvalidEncoding,
}

impl fmt::Display for NavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Net(err) => write!(f, "the net stack failed: {err}"),
            Self::InvalidEncoding => write!(f, "the response body is not valid UTF-8"),
        }
    }
}

impl std::error::Error for NavError {}

/// The navigation surface: owns the net client — and with it the cookie
/// jar's lifetime (the jar is the shell's, D68) — and the wall clock
/// (the D56 posture: the net stack stays host-driven for hermetic tests;
/// the shell wires the wall clock here).
pub struct Navigation {
    client: Client,
}

impl Navigation {
    /// Builds a navigation surface over `connector` with a fresh, empty
    /// cookie jar.
    #[must_use]
    pub fn new(connector: Arc<dyn Connector>) -> Self {
        Self {
            client: Client::new(connector, CookieJar::new()),
        }
    }

    /// Builds a navigation surface over `connector` with an existing jar
    /// (the jar's lifetime is the shell's; a caller-held jar rides across
    /// surfaces).
    #[must_use]
    pub fn with_jar(connector: Arc<dyn Connector>, jar: CookieJar) -> Self {
        Self {
            client: Client::new(connector, jar),
        }
    }

    /// The cookie jar the surface's requests draw from and its responses
    /// feed.
    #[must_use]
    pub fn jar(&self) -> &CookieJar {
        self.client.jar()
    }

    /// The net client the surface rides (leg 67, D75 — the fetch glue):
    /// the windowed tick's drain step drives page `fetch` requests through
    /// it, so the cookie jar and the redirect policy ride unchanged
    /// (D65/D66). The client's lifetime stays the surface's (the D68
    /// posture) — callers borrow, never replace.
    ///
    /// ```
    /// use std::sync::Arc;
    ///
    /// use rowser_net::{Connector, NetError, Request, Url};
    /// use rowser_shell::Navigation;
    ///
    /// struct StaticConnector;
    /// impl Connector for StaticConnector {
    ///     fn exchange(&self, _request: &Request) -> Result<Vec<u8>, NetError> {
    ///         Ok(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nAB".to_vec())
    ///     }
    /// }
    ///
    /// let mut navigation = Navigation::new(Arc::new(StaticConnector));
    /// let response = navigation
    ///     .client_mut()
    ///     .fetch(&Request::get(Url::parse("http://example.test/").unwrap()), 0)
    ///     .unwrap();
    /// assert_eq!(response.status, 200);
    /// ```
    #[must_use]
    pub fn client_mut(&mut self) -> &mut Client {
        &mut self.client
    }

    /// Fetches `url` as a GET document and decodes the body as UTF-8.
    ///
    /// Cookies and redirects ride the client unchanged (D65/D66); the
    /// clock is the shell's wall time (D56 posture — the net stack's
    /// host-driven `now_ms` is fed from here). The status is reported
    /// verbatim: v0 hands non-success bodies to the caller; rendering an
    /// error page is a later slice.
    ///
    /// # Errors
    ///
    /// Returns [`NavError::Net`] when the net stack fails (the D66
    /// taxonomy rides through) and [`NavError::InvalidEncoding`] when the
    /// body is not valid UTF-8 (v0 is UTF-8-only, fail-closed).
    ///
    /// ```
    /// use std::sync::Arc;
    ///
    /// use rowser_net::{Connector, NetError, Request, Url};
    /// use rowser_shell::Navigation;
    ///
    /// struct StaticConnector;
    /// impl Connector for StaticConnector {
    ///     fn exchange(&self, _request: &Request) -> Result<Vec<u8>, NetError> {
    ///         Ok(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nAB".to_vec())
    ///     }
    /// }
    ///
    /// let mut navigation = Navigation::new(Arc::new(StaticConnector));
    /// let result = navigation
    ///     .navigate(&Url::parse("http://example.test/").unwrap())
    ///     .unwrap();
    /// assert_eq!(result.status, 200);
    /// assert_eq!(result.html, "AB");
    /// ```
    pub fn navigate(&mut self, url: &Url) -> Result<NavigationResult, NavError> {
        self.fetch_request(Request::get(url.clone()), None)
    }

    /// Navigates to `url` under the SameSite site gate (leg 77, D85): the
    /// cookie attachment rides [`Client::fetch_with_site`] — the stored
    /// `SameSite` attribute gates the outgoing header per the request's
    /// site (the [`RequestSite`] context the caller's page shape builds).
    ///
    /// [`Client::fetch_with_site`]: rowser_net::Client::fetch_with_site
    pub fn navigate_with_site(
        &mut self,
        url: &Url,
        site: &RequestSite,
    ) -> Result<NavigationResult, NavError> {
        self.fetch_request(Request::get(url.clone()), Some(site))
    }

    /// Fetches `url` with a POST carrying `body` as
    /// `application/x-www-form-urlencoded` (leg 63, D71 — the form
    /// submission seam): the request shape the app's form path rides for
    /// `method=post` forms.
    ///
    /// Cookies and redirects ride the client unchanged (D65/D66); the
    /// clock is the shell's wall time (the D56 posture). The status is
    /// reported verbatim (the D68 posture — error pages are a later
    /// slice).
    ///
    /// # Errors
    ///
    /// Returns [`NavError::Net`] when the net stack fails (the D66
    /// taxonomy rides through) and [`NavError::InvalidEncoding`] when the
    /// body is not valid UTF-8 (v0 is UTF-8-only, fail-closed).
    pub fn submit(&mut self, url: &Url, body: &[u8]) -> Result<NavigationResult, NavError> {
        let mut request = Request::post(url.clone(), body.to_vec());
        request.set_header("Content-Type", "application/x-www-form-urlencoded");
        self.fetch_request(request, None)
    }

    /// Submits `body` to `url` under the SameSite site gate (leg 77,
    /// D85): the POST shape of [`Self::submit_with_site`] — the cookie
    /// attachment rides [`Client::fetch_with_site`] per the [`RequestSite`]
    /// context (the form-submission path carries the unsafe-method flag).
    ///
    /// [`Self::submit_with_site`]: Self::submit_with_site
    pub fn submit_with_site(
        &mut self,
        url: &Url,
        body: &[u8],
        site: &RequestSite,
    ) -> Result<NavigationResult, NavError> {
        let mut request = Request::post(url.clone(), body.to_vec());
        request.set_header("Content-Type", "application/x-www-form-urlencoded");
        self.fetch_request(request, Some(site))
    }

    /// The shared fetch-and-decode half of [`Self::navigate`],
    /// [`Self::navigate_with_site`], [`Self::submit`], and
    /// [`Self::submit_with_site`]: the client fetches with the shell's
    /// wall time (the D56 posture) — the site context (`None` —
    /// unrestricted, the D66 posture) rides [`Client::fetch_with_site`]
    /// when present — and the body decodes as UTF-8 fail-closed (the D68
    /// posture — v0 is UTF-8-only; encoding sniffing is a recorded
    /// refinement).
    fn fetch_request(
        &mut self,
        request: Request,
        site: Option<&RequestSite>,
    ) -> Result<NavigationResult, NavError> {
        let response = match site {
            Some(site) => self.client.fetch_with_site(&request, wall_now_ms(), site),
            None => self.client.fetch(&request, wall_now_ms()),
        }
        .map_err(NavError::Net)?;
        let html = String::from_utf8(response.body).map_err(|_| NavError::InvalidEncoding)?;
        Ok(NavigationResult {
            final_url: response.url,
            status: response.status,
            headers: response.headers,
            html,
        })
    }
}

/// The shell's wall clock in ms since the Unix epoch (the D56 posture:
/// the host owns time). A clock reading before the epoch is a broken
/// system clock; 0 is the harmless floor.
fn wall_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// The shared request recorder: request facts in request order —
    /// `(url, Cookie header, method, body, Content-Type header)` (leg 63,
    /// D71 extended the tuple with the request shape the form-submission
    /// tests read; the D68 link tests read the first two). The handle
    /// lives outside the mock so a test can read it while the navigation
    /// surface owns the connector.
    type Captured = Arc<Mutex<Vec<(String, Option<String>, String, Vec<u8>, Option<String>)>>>;

    /// A canned-response connector + request recorder (the D66/D67 mock
    /// shape): responses keyed by the exact request URL; every request's
    /// URL, `Cookie` header, method, body, and `Content-Type` header
    /// captured through a mutex (the seam is `Send + Sync`).
    struct MockConnector {
        responses: BTreeMap<String, Vec<u8>>,
        captured: Captured,
    }

    impl MockConnector {
        /// Builds the mock; the second element is the recorder handle.
        fn new(responses: &[(&str, Vec<u8>)]) -> (Arc<Self>, Captured) {
            let captured: Captured = Arc::new(Mutex::new(Vec::new()));
            let mock = Arc::new(Self {
                responses: responses
                    .iter()
                    .map(|(url, body)| ((*url).to_string(), body.clone()))
                    .collect(),
                captured: captured.clone(),
            });
            (mock, captured)
        }
    }

    impl Connector for MockConnector {
        fn exchange(&self, request: &Request) -> Result<Vec<u8>, NetError> {
            let url = request.url.to_string();
            let cookie = request.header("cookie").map(str::to_string);
            let method = request.method.to_string();
            let body = request.body.clone();
            let content_type = request.header("content-type").map(str::to_string);
            self.captured
                .lock()
                .expect("the recorder mutex is not poisoned")
                .push((url.clone(), cookie, method, body, content_type));
            self.responses
                .get(&url)
                .cloned()
                .ok_or_else(|| NetError::Connector(format!("no canned response for {url}")))
        }
    }

    /// Builds one raw HTTP response: the status line, the extra headers,
    /// a `Content-Length` head, and the body.
    fn response(status: u16, reason: &str, extra: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status} {reason}\r\n").into_bytes();
        for (name, value) in extra {
            out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn should_fetch_the_document_and_report_the_final_url() {
        let (connector, _captured) = MockConnector::new(&[(
            "http://nav.test/page",
            response(200, "OK", &[], b"<b>AB</b>"),
        )]);
        let mut navigation = Navigation::new(connector);
        let result = navigation
            .navigate(&Url::parse("http://nav.test/page").unwrap())
            .expect("the canned page must fetch");
        assert_eq!(result.final_url.to_string(), "http://nav.test/page");
        assert_eq!(result.status, 200);
        assert_eq!(result.html, "<b>AB</b>");
    }

    #[test]
    fn should_carry_the_response_headers_into_the_result() {
        // Leg 74 (D82): the document's response headers ride the
        // result — the CSP delivery reads them from the navigation
        // surface. The wire order and the header case stay verbatim.
        let (connector, _captured) = MockConnector::new(&[(
            "http://nav.test/page",
            response(
                200,
                "OK",
                &[
                    ("Content-Security-Policy", "default-src 'self'"),
                    ("X-Custom", "1"),
                ],
                b"<b>AB</b>",
            ),
        )]);
        let mut navigation = Navigation::new(connector);
        let result = navigation
            .navigate(&Url::parse("http://nav.test/page").unwrap())
            .expect("the canned page must fetch");
        assert_eq!(
            result.headers,
            vec![
                (
                    "Content-Security-Policy".to_owned(),
                    "default-src 'self'".to_owned()
                ),
                ("X-Custom".to_owned(), "1".to_owned()),
                ("Content-Length".to_owned(), "9".to_owned()),
            ],
            "the response headers ride the result in wire order"
        );
    }

    #[test]
    fn should_follow_redirects_and_report_the_final_url() {
        // The D66 redirect policy rides the client unchanged: a 302 with
        // a Location resolves against the request URL and the chain ends
        // at the 200.
        let (connector, _captured) = MockConnector::new(&[
            (
                "http://nav.test/old",
                response(302, "Found", &[("Location", "/new")], b""),
            ),
            (
                "http://nav.test/new",
                response(200, "OK", &[], b"<i>AB</i>"),
            ),
        ]);
        let mut navigation = Navigation::new(connector);
        let result = navigation
            .navigate(&Url::parse("http://nav.test/old").unwrap())
            .expect("the redirect chain must complete");
        assert_eq!(result.final_url.to_string(), "http://nav.test/new");
        assert_eq!(result.status, 200);
        assert_eq!(result.html, "<i>AB</i>");
    }

    #[test]
    fn should_keep_cookies_across_navigations() {
        // The jar's lifetime is the shell's (D68): a session cookie set
        // by page one rides page two's request. Session cookies carry no
        // expiry, so the wall clock never enters the assertion.
        let (connector, captured) = MockConnector::new(&[
            (
                "http://nav.test/a",
                response(200, "OK", &[("Set-Cookie", "sess=1")], b"AA"),
            ),
            ("http://nav.test/b", response(200, "OK", &[], b"BB")),
        ]);
        let mut navigation = Navigation::new(connector);
        navigation
            .navigate(&Url::parse("http://nav.test/a").unwrap())
            .expect("page one must fetch");
        navigation
            .navigate(&Url::parse("http://nav.test/b").unwrap())
            .expect("page two must fetch");
        let requests = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].0, "http://nav.test/b");
        assert_eq!(
            requests[1].1.as_deref(),
            Some("sess=1"),
            "the session cookie rides page two's request"
        );
    }

    #[test]
    fn should_fail_closed_on_a_non_utf8_body() {
        // v0 decodes HTML as UTF-8, fail-closed: encoding sniffing is a
        // recorded refinement.
        let (connector, _captured) = MockConnector::new(&[(
            "http://nav.test/bad",
            response(200, "OK", &[], &[b'<', b'b', 0xFF, b'>', b'>']),
        )]);
        let mut navigation = Navigation::new(connector);
        let err = navigation
            .navigate(&Url::parse("http://nav.test/bad").unwrap())
            .expect_err("a non-UTF-8 body must fail closed");
        assert!(matches!(err, NavError::InvalidEncoding), "got {err:?}");
    }

    #[test]
    fn should_propagate_net_stack_errors() {
        // The mock serves nothing: the connector failure rides the D66
        // taxonomy into `NavError::Net`.
        let (connector, _captured) = MockConnector::new(&[]);
        let mut navigation = Navigation::new(connector);
        let err = navigation
            .navigate(&Url::parse("http://nav.test/missing").unwrap())
            .expect_err("an unserved URL must fail");
        assert!(
            matches!(err, NavError::Net(NetError::Connector(_))),
            "got {err:?}"
        );
    }

    #[test]
    fn should_report_a_non_success_status_verbatim() {
        // v0 pins the error-page question out: the shell reports the
        // status and body verbatim; rendering an error page is a later
        // slice (features.md N4).
        let (connector, _captured) = MockConnector::new(&[(
            "http://nav.test/gone",
            response(404, "Not Found", &[], b"AB"),
        )]);
        let mut navigation = Navigation::new(connector);
        let result = navigation
            .navigate(&Url::parse("http://nav.test/gone").unwrap())
            .expect("the 404 body must still decode");
        assert_eq!(result.status, 404);
        assert_eq!(result.html, "AB");
    }

    // Leg 63 (D71): the form-submission seam — `submit` POSTs the body
    // with the application/x-www-form-urlencoded content type; the
    // request shape rides the client unchanged (D65/D66: cookies,
    // redirects, automatic Content-Length framing).

    #[test]
    fn should_submit_a_post_with_the_urlencoded_content_type() {
        let (connector, captured) = MockConnector::new(&[(
            "http://nav.test/search",
            response(200, "OK", &[], b"<b>AB</b>"),
        )]);
        let mut navigation = Navigation::new(connector);
        let result = navigation
            .submit(
                &Url::parse("http://nav.test/search").unwrap(),
                b"q=ada+lovelace",
            )
            .expect("the canned page must fetch");
        assert_eq!(result.status, 200);
        assert_eq!(result.html, "<b>AB</b>");
        let requests = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].2, "POST", "the method is POST");
        assert_eq!(requests[0].3, b"q=ada+lovelace", "the body rides");
        assert_eq!(
            requests[0].4.as_deref(),
            Some("application/x-www-form-urlencoded"),
            "the content type names the encoding"
        );
    }

    #[test]
    fn should_ride_redirects_and_cookies_on_submit() {
        // The D66 policy rides the submit unchanged: a 302 redirects (the
        // classic browser shape converts the POST to a GET) and the jar's
        // cookies ride the chain's next request.
        let (connector, captured) = MockConnector::new(&[
            (
                "http://nav.test/submit",
                response(
                    302,
                    "Found",
                    &[("Location", "/done"), ("Set-Cookie", "sess=1")],
                    b"",
                ),
            ),
            ("http://nav.test/done", response(200, "OK", &[], b"BB")),
        ]);
        let mut navigation = Navigation::new(connector);
        let result = navigation
            .submit(&Url::parse("http://nav.test/submit").unwrap(), b"q=1")
            .expect("the redirect chain must complete");
        assert_eq!(result.final_url.to_string(), "http://nav.test/done");
        assert_eq!(result.html, "BB");
        let requests = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].1.as_deref(),
            Some("sess=1"),
            "the jar rides the redirect's next request"
        );
    }

    // --- SameSite navigation gating (leg 77, D85) --------------------------
    //
    // The site-aware navigation seam: `navigate_with_site`/`submit_with_site`
    // carry the request-site context into the client's cookie attachment
    // (the D65 jar policy rides; the context is the caller's page shape).

    /// Builds a jar carrying one SameSite cookie for `host`.
    fn jar_with(host: &str, header: &str) -> CookieJar {
        let mut jar = CookieJar::new();
        jar.insert(
            host,
            rowser_net::parse_set_cookie(header, 0).expect("the test cookie must parse"),
        );
        jar
    }

    /// The request-site shape the navigation tests drive (the D85 subset).
    fn site(initiator: &str, top_level: bool, safe_method: bool) -> RequestSite {
        RequestSite {
            initiator_host: Some(initiator.to_string()),
            top_level_navigation: top_level,
            safe_method,
        }
    }

    #[test]
    fn should_not_ride_a_strict_cookie_on_a_cross_site_navigation() {
        // The link-click shape: a cross-site top-level navigation never
        // carries the Strict cookie (the login-cookie protection).
        let (connector, captured) =
            MockConnector::new(&[("http://example.test/page", response(200, "OK", &[], b"AA"))]);
        let mut navigation = Navigation::with_jar(
            connector,
            jar_with("example.test", "sid=1; SameSite=Strict"),
        );
        navigation
            .navigate_with_site(
                &Url::parse("http://example.test/page").unwrap(),
                &site("other.test", true, true),
            )
            .expect("the page must fetch");
        let requests = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone();
        assert_eq!(
            requests[0].1, None,
            "the cross-site Strict cookie stays off the wire"
        );
    }

    #[test]
    fn should_ride_a_lax_cookie_on_a_cross_site_top_level_navigation() {
        // The Lax defining behavior: a cross-site top-level GET navigation
        // carries the cookie.
        let (connector, captured) =
            MockConnector::new(&[("http://example.test/page", response(200, "OK", &[], b"AA"))]);
        let mut navigation =
            Navigation::with_jar(connector, jar_with("example.test", "sid=1; SameSite=Lax"));
        navigation
            .navigate_with_site(
                &Url::parse("http://example.test/page").unwrap(),
                &site("other.test", true, true),
            )
            .expect("the page must fetch");
        let requests = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone();
        assert_eq!(requests[0].1.as_deref(), Some("sid=1"));
    }

    #[test]
    fn should_block_a_lax_cookie_on_a_cross_site_form_post() {
        // The form-submission shape: a cross-site top-level POST does not
        // carry the Lax cookie (the unsafe-method gate).
        let (connector, captured) = MockConnector::new(&[(
            "http://example.test/search",
            response(200, "OK", &[], b"AA"),
        )]);
        let mut navigation =
            Navigation::with_jar(connector, jar_with("example.test", "sid=1; SameSite=Lax"));
        navigation
            .submit_with_site(
                &Url::parse("http://example.test/search").unwrap(),
                b"q=1",
                &site("other.test", true, false),
            )
            .expect("the form must fetch");
        let requests = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone();
        assert_eq!(
            requests[0].1, None,
            "the cross-site POST carries no Lax cookie"
        );
    }

    #[test]
    fn should_keep_contextless_navigation_unrestricted() {
        // The D66 posture pin: `navigate` carries no page context, so the
        // cookie rides unrestricted (the site gate rides the `_with_site`
        // seam — the URL-entry/address-bar shape).
        let (connector, captured) =
            MockConnector::new(&[("http://example.test/page", response(200, "OK", &[], b"AA"))]);
        let mut navigation = Navigation::with_jar(
            connector,
            jar_with("example.test", "sid=1; SameSite=Strict"),
        );
        navigation
            .navigate(&Url::parse("http://example.test/page").unwrap())
            .expect("the page must fetch");
        let requests = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone();
        assert_eq!(
            requests[0].1.as_deref(),
            Some("sid=1"),
            "the contextless navigation attaches without the site gate"
        );
    }
}
