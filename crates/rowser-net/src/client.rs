//! The net client: the [`Connector`] seam, the redirect policy, and the
//! cookie-jar integration (the D66 transport v0).
//!
//! The v0 [`Connector`] is **synchronous** and returns the complete raw
//! response byte stream — the policy core is connector-independent (D65), so
//! the redirect policy and cookie integration are fully testable with a mock
//! connector and no sockets. The hyper/rustls connector (D11 Tier A) rides
//! this seam in a later leg; a sync-to-async reshaping is a recorded
//! refinement of that leg, not of this one.

use std::sync::Arc;

use crate::cookies::{CookieJar, RequestSite, parse_set_cookie};
use crate::http1::{frame_body, parse_response_head};
use crate::message::{Method, NetError, Request, Response};
use crate::url::Url;

/// A transport seam: the v0 shape is synchronous and returns the complete
/// raw response byte stream (the policy core is connector-independent —
/// docs/decisions.md D65/D66).
///
/// `Send + Sync` is required so real connectors (the future hyper/rustls
/// one, D11) can be shared across threads inside the `Arc`.
pub trait Connector: Send + Sync {
    /// Exchange one request for the complete raw response bytes.
    fn exchange(&self, request: &Request) -> Result<Vec<u8>, NetError>;
}

/// The redirect hop limit (the browser-shaped cap; exceeded chains fail
/// with [`NetError::TooManyRedirects`]).
const MAX_REDIRECTS: usize = 20;

/// Headers that must not ride a redirect hop: `Host` is re-derived per URL,
/// `Cookie` is re-attached from the jar per hop, connection management and
/// content framing belong to the original request only.
const REDIRECT_DROP_HEADERS: [&str; 8] = [
    "host",
    "cookie",
    "connection",
    "keep-alive",
    "content-length",
    "content-type",
    "transfer-encoding",
    "content-encoding",
];

/// A client that rides a [`Connector`], the cookie jar, and the redirect policy.
pub struct Client {
    connector: Arc<dyn Connector>,
    jar: CookieJar,
}

impl Client {
    /// Create a client over a connector and a jar.
    pub fn new(connector: Arc<dyn Connector>, jar: CookieJar) -> Client {
        Client { connector, jar }
    }

    /// The cookie jar (the shell reads/writes it across navigations).
    pub fn jar(&self) -> &CookieJar {
        &self.jar
    }

    /// The cookie jar, mutably.
    pub fn jar_mut(&mut self) -> &mut CookieJar {
        &mut self.jar
    }

    /// Fetch a request: attach cookies, exchange over the connector, store
    /// `Set-Cookie` headers, and follow redirects (the v0 policy below).
    ///
    /// `now_ms` is the host-driven clock (the D56 virtual-clock posture —
    /// the shell wires wall time later): it filters cookie expiry on read
    /// and anchors `Set-Cookie` insertion on every hop.
    ///
    /// No request-site context rides this entry: the cookie attachment is
    /// unrestricted (the D66 posture — the site gate rides
    /// [`Client::fetch_with_site`]).
    ///
    /// # Redirect policy (v0 subset)
    ///
    /// - Followed statuses: 301/302/303/307/308 **with** a `Location`;
    ///   without one the redirect response is returned as-is (browser shape).
    /// - 303 always becomes `GET` with no body; 301/302 convert `POST` to
    ///   `GET` with no body; 307/308 (and other statuses) preserve method
    ///   and body.
    /// - `Location` resolves against the current URL ([`Url::resolve`]); an
    ///   unresolvable location is a [`NetError::Url`].
    /// - Chains longer than [`MAX_REDIRECTS`] fail with
    ///   [`NetError::TooManyRedirects`].
    /// - Cookies are attached from the jar **before every hop** (a cookie
    ///   set on hop one rides hop two) and `Set-Cookie` headers are stored
    ///   on every response; malformed `Set-Cookie` headers are ignored and
    ///   cookies whose `Domain` does not suffix-match the request host are
    ///   ignored too (the browser shape — leg 78, D86; the jar's
    ///   [`CookieJar::insert_from_response`] carries the rule).
    /// - Hop-specific headers ([`REDIRECT_DROP_HEADERS`]) do not ride the
    ///   next hop.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use rowser_net::{Client, Connector, CookieJar, NetError, Request, Url};
    ///
    /// struct StaticConnector;
    /// impl Connector for StaticConnector {
    ///     fn exchange(&self, _request: &Request) -> Result<Vec<u8>, NetError> {
    ///         Ok(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi".to_vec())
    ///     }
    /// }
    ///
    /// let mut client = Client::new(Arc::new(StaticConnector), CookieJar::new());
    /// let request = Request::get(Url::parse("http://example.com/").unwrap());
    /// let response = client.fetch(&request, 0).unwrap();
    /// assert_eq!(response.status, 200);
    /// assert_eq!(response.body, b"hi");
    /// ```
    pub fn fetch(&mut self, request: &Request, now_ms: u64) -> Result<Response, NetError> {
        self.fetch_inner(request, now_ms, None)
    }

    /// Fetch a request with the SameSite site gate (leg 77, D85): the
    /// cookie attachment rides [`CookieJar::header_with_site`] — the
    /// stored `SameSite` attribute gates the outgoing header per the
    /// request's site (the [`RequestSite`] context: the initiator host,
    /// the top-level flag, the method's safety). The context rides every
    /// redirect hop unchanged (the initiator never changes mid-chain —
    /// the redirect method conversion does not re-gate).
    ///
    /// [`CookieJar::header_with_site`]: CookieJar::header_with_site
    pub fn fetch_with_site(
        &mut self,
        request: &Request,
        now_ms: u64,
        site: &RequestSite,
    ) -> Result<Response, NetError> {
        self.fetch_inner(request, now_ms, Some(site))
    }

    /// The shared fetch-and-redirect loop: `site` is the request-site
    /// context for the cookie attachment (`None` — unrestricted,
    /// [`Client::fetch`]).
    fn fetch_inner(
        &mut self,
        request: &Request,
        now_ms: u64,
        site: Option<&RequestSite>,
    ) -> Result<Response, NetError> {
        let mut current = request.clone();
        let mut hops = 0usize;
        loop {
            // Attach the jar's cookies for this hop's URL (the jar filters
            // expiry/secure/path/domain against the host-driven clock;
            // with a request-site context the SameSite rules gate the
            // outgoing header — leg 77, D85).
            let header = match site {
                Some(site) => self.jar.header_with_site(&current.url, now_ms, site),
                None => self.jar.header(&current.url, now_ms),
            };
            if let Some(header) = header {
                current.set_header("Cookie", header);
            }
            let raw = self.connector.exchange(&current)?;
            let (head, consumed) = parse_response_head(&raw)?;
            let body = frame_body(&head, &raw[consumed..])?;
            // Store the response's cookies (malformed headers are ignored
            // and Domain-mismatched writes never land — the browser shape;
            // the jar's rule-carrying insert rides — leg 78, D86).
            for value in head
                .headers
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
                .map(|(_, value)| value.clone())
            {
                if let Ok(cookie) = parse_set_cookie(&value, now_ms) {
                    self.jar
                        .insert_from_response(current.url.host.as_str(), cookie);
                }
            }
            let response = Response {
                status: head.status,
                headers: head.headers,
                body,
                url: current.url.clone(),
            };
            if !response.is_redirect() {
                return Ok(response);
            }
            let Some(location) = response.header("location").map(str::to_string) else {
                // A redirect without a usable Location is the final response
                // (the browser shape).
                return Ok(response);
            };
            let next_url = current.url.resolve(&location).map_err(NetError::Url)?;
            hops += 1;
            if hops > MAX_REDIRECTS {
                return Err(NetError::TooManyRedirects {
                    limit: MAX_REDIRECTS,
                });
            }
            current = redirect_request(request, &response, &next_url);
        }
    }
}

/// Build the next hop's request from the original request, the redirect
/// response, and the resolved `Location` (the v0 policy documented on
/// [`Client::fetch`]).
fn redirect_request(original: &Request, response: &Response, next_url: &Url) -> Request {
    let (method, body) = match response.status {
        // 303 always becomes GET with no body.
        303 => (Method::Get, Vec::new()),
        // 301/302 convert POST to GET with no body (the classic browser
        // shape); other methods preserve method and body.
        301 | 302 if original.method == Method::Post => (Method::Get, Vec::new()),
        _ => (original.method.clone(), original.body.clone()),
    };
    let mut headers = original.headers.clone();
    headers.retain(|(name, _)| {
        !REDIRECT_DROP_HEADERS
            .iter()
            .any(|drop| name.eq_ignore_ascii_case(drop))
    });
    Request {
        method,
        url: next_url.clone(),
        headers,
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    use crate::{CookieJar, RequestSite, Url, UrlError, parse_set_cookie};

    /// A mock connector: canned raw response bytes, capturing each request.
    struct MockConnector {
        responses: std::sync::Mutex<VecDeque<Vec<u8>>>,
        captured: std::sync::Mutex<Vec<Request>>,
    }

    impl MockConnector {
        fn new(responses: Vec<Vec<u8>>) -> Arc<Self> {
            Arc::new(Self {
                responses: std::sync::Mutex::new(VecDeque::from(responses)),
                captured: std::sync::Mutex::new(Vec::new()),
            })
        }

        fn requests(&self) -> Vec<Request> {
            self.captured.lock().expect("mock not poisoned").clone()
        }
    }

    impl Connector for MockConnector {
        fn exchange(&self, request: &Request) -> Result<Vec<u8>, crate::message::NetError> {
            self.captured
                .lock()
                .expect("mock not poisoned")
                .push(request.clone());
            self.responses
                .lock()
                .expect("mock not poisoned")
                .pop_front()
                .ok_or_else(|| {
                    crate::message::NetError::Connector("no canned response".to_string())
                })
        }
    }

    fn response_bytes(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status} X\r\n").into_bytes();
        for (name, value) in headers {
            out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(body);
        out
    }

    fn ok_html(body: &[u8]) -> Vec<u8> {
        response_bytes(200, &[("Content-Length", &body.len().to_string())], body)
    }

    fn client_with(responses: Vec<Vec<u8>>) -> (Arc<MockConnector>, Client) {
        let connector = MockConnector::new(responses);
        let client = Client::new(connector.clone(), CookieJar::new());
        (connector, client)
    }

    fn url(s: &str) -> Url {
        Url::parse(s).expect("test URL must parse")
    }

    #[test]
    fn should_fetch_simple_response() {
        let (connector, mut client) = client_with(vec![ok_html(b"<hi>")]);
        let request = Request::get(url("http://example.com/page"));
        let response = client.fetch(&request, 0).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"<hi>");
        assert_eq!(response.url, url("http://example.com/page"));
        let captured = connector.requests();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].url, url("http://example.com/page"));
    }

    #[test]
    fn should_attach_cookie_header_from_jar() {
        let (connector, mut client) = client_with(vec![ok_html(b"ok")]);
        let cookie = parse_set_cookie("a=1", 0).unwrap();
        client.jar_mut().insert("example.com", cookie);
        let request = Request::get(url("http://example.com/"));
        client.fetch(&request, 0).unwrap();
        let captured = connector.requests();
        assert_eq!(captured[0].header("cookie"), Some("a=1"));
    }

    #[test]
    fn should_not_attach_cookie_header_when_jar_empty() {
        let (connector, mut client) = client_with(vec![ok_html(b"ok")]);
        let request = Request::get(url("http://example.com/"));
        client.fetch(&request, 0).unwrap();
        assert_eq!(connector.requests()[0].header("cookie"), None);
    }

    // --- SameSite attachment (leg 77, D85) --------------------------------

    /// The request-site shape the client tests drive (the D85 subset).
    fn site(initiator: Option<&str>, top_level: bool, safe_method: bool) -> RequestSite {
        RequestSite {
            initiator_host: initiator.map(str::to_string),
            top_level_navigation: top_level,
            safe_method,
        }
    }

    #[test]
    fn should_attach_cookies_with_site_context_under_fetch_with_site() {
        // The same-site shape: the Strict cookie rides the wire.
        let (connector, mut client) = client_with(vec![ok_html(b"ok")]);
        client.jar_mut().insert(
            "example.test",
            parse_set_cookie("sid=1; SameSite=Strict", 0).unwrap(),
        );
        let request = Request::get(url("http://example.test/"));
        client
            .fetch_with_site(&request, 0, &site(Some("example.test"), false, true))
            .unwrap();
        assert_eq!(connector.requests()[0].header("cookie"), Some("sid=1"));
    }

    #[test]
    fn should_not_attach_a_strict_cookie_cross_site_under_fetch_with_site() {
        // The cross-site shape: the Strict cookie stays off the wire.
        // The cookie must match the request URL for the gate to be the
        // blocker: a domain cookie spans `www.example.test`, and the
        // initiator `other.test` is cross-site from it.
        let (connector, mut client) = client_with(vec![ok_html(b"ok")]);
        client.jar_mut().insert(
            "example.test",
            parse_set_cookie("sid=1; Domain=example.test; SameSite=Strict", 0).unwrap(),
        );
        let request = Request::get(url("http://www.example.test/"));
        client
            .fetch_with_site(&request, 0, &site(Some("other.test"), true, true))
            .unwrap();
        assert_eq!(connector.requests()[0].header("cookie"), None);
    }

    #[test]
    fn should_ride_the_site_context_across_redirect_hops() {
        // The redirect shape: the site context rides every hop — the
        // cross-site hop's Strict cookie stays off the wire even though
        // the first hop set it (the initiator never changes mid-chain).
        let (connector, mut client) = client_with(vec![
            response_bytes(302, &[("Location", "http://b.test/next")], b""),
            ok_html(b"final"),
        ]);
        client.jar_mut().insert(
            "b.test",
            parse_set_cookie("sid=1; SameSite=Strict", 0).unwrap(),
        );
        let request = Request::get(url("http://a.test/start"));
        client
            .fetch_with_site(&request, 0, &site(Some("a.test"), true, true))
            .unwrap();
        let captured = connector.requests();
        assert_eq!(captured.len(), 2, "both hops rode");
        assert_eq!(
            captured[1].header("cookie"),
            None,
            "the cross-site hop carries no Strict cookie"
        );
    }

    #[test]
    fn should_keep_plain_fetch_unrestricted_without_site_context() {
        // The D66 posture pin: `fetch` carries no page context, so the
        // cookie rides unrestricted — the Strict cookie rides a `fetch`
        // to its own host, where `fetch_with_site` under a cross-site
        // initiator blocks the very same cookie.
        let (connector, mut client) = client_with(vec![ok_html(b"ok")]);
        client.jar_mut().insert(
            "example.test",
            parse_set_cookie("sid=1; SameSite=Strict", 0).unwrap(),
        );
        let request = Request::get(url("http://example.test/"));
        client.fetch(&request, 0).unwrap();
        assert_eq!(
            connector.requests()[0].header("cookie"),
            Some("sid=1"),
            "plain fetch attaches without the site gate"
        );
        let (connector, mut client) = client_with(vec![ok_html(b"ok")]);
        client.jar_mut().insert(
            "example.test",
            parse_set_cookie("sid=1; SameSite=Strict", 0).unwrap(),
        );
        let request = Request::get(url("http://example.test/"));
        client
            .fetch_with_site(&request, 0, &site(Some("other.test"), false, true))
            .unwrap();
        assert_eq!(
            connector.requests()[0].header("cookie"),
            None,
            "the site gate blocks the same cookie under a cross-site initiator"
        );
    }

    #[test]
    fn should_store_set_cookie_from_response() {
        let (_connector, mut client) = client_with(vec![response_bytes(
            200,
            &[("Content-Length", "0"), ("Set-Cookie", "s=1; Path=/")],
            b"",
        )]);
        let request = Request::get(url("http://example.com/"));
        client.fetch(&request, 1000).unwrap();
        assert_eq!(
            client
                .jar()
                .header(&url("http://example.com/"), 1000)
                .as_deref(),
            Some("s=1")
        );
    }

    #[test]
    fn should_ignore_malformed_set_cookie() {
        let (_connector, mut client) = client_with(vec![response_bytes(
            200,
            &[("Content-Length", "0"), ("Set-Cookie", "garbage-no-equals")],
            b"",
        )]);
        let request = Request::get(url("http://example.com/"));
        client.fetch(&request, 0).unwrap();
        assert_eq!(
            client
                .jar()
                .header(&url("http://example.com/"), 0)
                .as_deref(),
            None
        );
    }

    #[test]
    fn should_follow_302_redirect() {
        let (connector, mut client) = client_with(vec![
            response_bytes(302, &[("Location", "http://b.com/next")], b""),
            ok_html(b"final"),
        ]);
        let request = Request::get(url("http://a.com/start"));
        let response = client.fetch(&request, 0).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"final");
        assert_eq!(response.url, url("http://b.com/next"));
        let captured = connector.requests();
        assert_eq!(captured.len(), 2);
        assert_eq!(captured[1].url, url("http://b.com/next"));
    }

    #[test]
    fn should_resolve_relative_location() {
        let (connector, mut client) = client_with(vec![
            response_bytes(302, &[("Location", "/rel")], b""),
            ok_html(b"x"),
        ]);
        let request = Request::get(url("http://a.com/dir/page"));
        client.fetch(&request, 0).unwrap();
        assert_eq!(connector.requests()[1].url, url("http://a.com/rel"));
    }

    #[test]
    fn should_convert_post_to_get_on_302() {
        let (connector, mut client) = client_with(vec![
            response_bytes(302, &[("Location", "http://b.com/next")], b""),
            ok_html(b"x"),
        ]);
        let request = Request::post(url("http://a.com/form"), b"a=1".to_vec());
        client.fetch(&request, 0).unwrap();
        let captured = connector.requests();
        assert_eq!(captured[1].method, Method::Get);
        assert!(captured[1].body.is_empty());
    }

    #[test]
    fn should_preserve_method_and_body_on_307() {
        let (connector, mut client) = client_with(vec![
            response_bytes(307, &[("Location", "http://b.com/next")], b""),
            ok_html(b"x"),
        ]);
        let request = Request::post(url("http://a.com/form"), b"a=1".to_vec());
        client.fetch(&request, 0).unwrap();
        let captured = connector.requests();
        assert_eq!(captured[1].method, Method::Post);
        assert_eq!(captured[1].body, b"a=1");
    }

    #[test]
    fn should_convert_any_method_to_get_on_303() {
        let (connector, mut client) = client_with(vec![
            response_bytes(303, &[("Location", "http://b.com/done")], b""),
            ok_html(b"x"),
        ]);
        let request = Request {
            method: Method::Put,
            url: url("http://a.com/res"),
            headers: Vec::new(),
            body: b"payload".to_vec(),
        };
        client.fetch(&request, 0).unwrap();
        let captured = connector.requests();
        assert_eq!(captured[1].method, Method::Get);
        assert!(captured[1].body.is_empty());
    }

    #[test]
    fn should_not_follow_redirect_without_location() {
        let (connector, mut client) = client_with(vec![response_bytes(302, &[], b"no location")]);
        let request = Request::get(url("http://a.com/"));
        let response = client.fetch(&request, 0).unwrap();
        assert_eq!(response.status, 302);
        assert_eq!(response.body, b"no location");
        assert_eq!(connector.requests().len(), 1);
    }

    #[test]
    fn should_error_on_too_many_redirects() {
        let redirect = response_bytes(302, &[("Location", "http://a.com/loop")], b"");
        let (_connector, mut client) = client_with(vec![redirect.clone(); 25]);
        let request = Request::get(url("http://a.com/loop"));
        let error = client.fetch(&request, 0).unwrap_err();
        assert_eq!(
            error,
            crate::message::NetError::TooManyRedirects { limit: 20 }
        );
    }

    #[test]
    fn should_error_on_unresolvable_location() {
        let (_connector, mut client) =
            client_with(vec![response_bytes(302, &[("Location", "http://")], b"")]);
        let request = Request::get(url("http://a.com/"));
        let error = client.fetch(&request, 0).unwrap_err();
        assert!(matches!(
            error,
            crate::message::NetError::Url(UrlError::InvalidHost)
        ));
    }

    #[test]
    fn should_strip_hop_specific_headers_on_redirect() {
        let (connector, mut client) = client_with(vec![
            response_bytes(302, &[("Location", "http://b.com/next")], b""),
            ok_html(b"x"),
        ]);
        let mut request = Request::post(url("http://a.com/form"), b"a=1".to_vec());
        request.set_header(
            "Content-Type",
            "application/x-www-form-urlencoded".to_string(),
        );
        request.set_header("Connection", "keep-alive".to_string());
        client.fetch(&request, 0).unwrap();
        let captured = connector.requests();
        for name in ["content-type", "connection", "content-length", "cookie"] {
            assert!(
                captured[1].header(name).is_none(),
                "hop-specific header {name:?} must not ride the redirect"
            );
        }
    }

    #[test]
    fn should_send_cookies_across_hops() {
        let (connector, mut client) = client_with(vec![
            response_bytes(
                302,
                &[
                    ("Location", "http://a.com/after"),
                    ("Set-Cookie", "s=1; Path=/"),
                ],
                b"",
            ),
            ok_html(b"x"),
        ]);
        let request = Request::get(url("http://a.com/before"));
        client.fetch(&request, 0).unwrap();
        let captured = connector.requests();
        assert_eq!(captured.len(), 2);
        assert_eq!(captured[1].header("cookie"), Some("s=1"));
    }

    #[test]
    fn should_propagate_connector_failure() {
        // No canned responses: the mock's exchange fails.
        let (_connector, mut client) = client_with(vec![]);
        let request = Request::get(url("http://a.com/"));
        let error = client.fetch(&request, 0).unwrap_err();
        assert!(matches!(error, crate::message::NetError::Connector(_)));
    }

    #[test]
    fn should_propagate_malformed_status_line() {
        let (_connector, mut client) = client_with(vec![b"not an http response\r\n\r\n".to_vec()]);
        let request = Request::get(url("http://a.com/"));
        let error = client.fetch(&request, 0).unwrap_err();
        assert_eq!(error, crate::message::NetError::MalformedStatusLine);
    }

    #[test]
    fn should_frame_chunked_response_body() {
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n".to_vec();
        let (_connector, mut client) = client_with(vec![chunked]);
        let request = Request::get(url("http://a.com/"));
        let response = client.fetch(&request, 0).unwrap();
        assert_eq!(response.body, b"Wikipedia");
    }

    #[test]
    fn should_expose_jar_accessors() {
        let connector = MockConnector::new(vec![]);
        let mut client = Client::new(connector, CookieJar::new());
        client
            .jar_mut()
            .insert("example.com", parse_set_cookie("a=1", 0).unwrap());
        assert_eq!(
            client
                .jar()
                .header(&url("http://example.com/"), 0)
                .as_deref(),
            Some("a=1")
        );
    }

    // --- HTTP-path Domain validation (leg 78, D86) --------------------------
    //
    // The client's response-storage path rides the jar's rule-carrying
    // insert: a `Set-Cookie` whose `Domain` does not suffix-match the
    // request host never lands (the browser ignore shape — the same
    // rule the script-write path carries since D84).

    #[test]
    fn should_not_store_a_set_cookie_whose_domain_does_not_suffix_match_the_request_host() {
        let (_connector, mut client) = client_with(vec![response_bytes(
            200,
            &[
                ("Content-Length", "0"),
                ("Set-Cookie", "sid=1; Domain=other.test"),
            ],
            b"",
        )]);
        let request = Request::get(url("http://example.test/"));
        client.fetch(&request, 0).unwrap();
        assert_eq!(
            client.jar().header(&url("http://other.test/"), 0),
            None,
            "the unrelated origin carries no cookie — the write never landed"
        );
        assert_eq!(
            client.jar().header(&url("http://example.test/"), 0),
            None,
            "the setting host carries nothing either"
        );
    }

    #[test]
    fn should_store_a_set_cookie_whose_domain_suffix_matches_and_ride_the_next_request() {
        let (connector, mut client) = client_with(vec![
            response_bytes(
                200,
                &[
                    ("Content-Length", "0"),
                    ("Set-Cookie", "sid=1; Domain=example.test"),
                ],
                b"",
            ),
            ok_html(b"ok"),
        ]);
        let request = Request::get(url("http://www.example.test/"));
        client.fetch(&request, 0).unwrap();
        let request = Request::get(url("http://example.test/"));
        client.fetch(&request, 0).unwrap();
        let captured = connector.requests();
        assert_eq!(
            captured[1].header("cookie"),
            Some("sid=1"),
            "the suffix-matching domain cookie rides the next request"
        );
    }
}
