//! The socket connector: the real-transport [`Connector`] implementation
//! (the D67 connector v0).
//!
//! [`SocketConnector`] rides the D66 seam with two transports behind the
//! URL scheme: `http:` exchanges run over a plain [`std::net::TcpStream`],
//! `https:` exchanges over the same stream wrapped in a rustls TLS client
//! connection (D11 Tier A; the ring crypto provider). The D66 HTTP/1.1
//! codec stays the single wire-format source: the connector serializes the
//! request with [`crate::serialize_request`], frames its read plan with the
//! D66 head parser, and returns the complete raw response bytes for the
//! client to re-frame (the seam contract).
//!
//! # v0 shape (recorded refinements)
//!
//! - One connection per exchange: no connection reuse, no keep-alive, no
//!   HTTP/2 (the hyper leg), no compression, no cache, no body size
//!   limits. The connect+TLS half is extracted as [`SocketConnector::open_stream`]
//!   (leg 91, D99): the live WebSocket transport rides it — the socket
//!   stays open across pumps instead of closing with the exchange.
//! - Trust anchors are caller-injected ([`rustls::RootCertStore`]); the
//!   production default is [`bundled_roots`] — Mozilla's bundled root set
//!   (the roots-source decision, docs/decisions.md D69). An explicitly
//!   empty store still fails every `https:` exchange closed (D67).
//! - Timeouts: a connect deadline plus per-read/write I/O deadlines; DNS
//!   resolution is blocking without a deadline (std limitation — recorded).
//! - The head read is bounded ([`HEAD_LIMIT`]); a head beyond it fails
//!   closed. Chunked bodies are read to the zero-size terminator (trailers
//!   ride the raw stream; the client's decoder ignores them).
//! - TLS handshake errors surface as [`NetError::Connector`] messages;
//!   named TLS error variants are recorded for the error-page leg.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use rustls::RootCertStore;

use crate::client::Connector;
use crate::http1::{ResponseHead, decode_chunked, parse_response_head, serialize_request};
use crate::message::{NetError, Request};
use crate::url::Url;

/// The default TCP connect deadline.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The default per-read/write I/O deadline.
pub const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(30);

/// The maximum response-head size the connector buffers (a head beyond it
/// fails closed; bodies have no limit in v0 — recorded). Crate-visible:
/// the WebSocket handshake's head read rides the same limit (D99).
pub(crate) const HEAD_LIMIT: usize = 64 * 1024;

/// The per-syscall read buffer size (the WebSocket pump rides it — D99).
pub(crate) const READ_CHUNK: usize = 8 * 1024;

/// The ring `CryptoProvider` for TLS exchanges (D11 Tier A).
///
/// `default_provider` is deprecated since rustls 0.23.48 for the lack of
/// post-quantum key exchange; the v0 barebones floor runs classical TLS
/// 1.3, so the allow is scoped to this constructor and the PQ migration
/// (aws-lc-rs) is a recorded refinement (docs/decisions.md D67).
#[allow(deprecated)]
fn ring_provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    std::sync::Arc::new(rustls::crypto::ring::default_provider())
}

/// The production TLS trust anchors: Mozilla's bundled root certificate
/// set (the `webpki-roots` crate), compiled into the binary.
///
/// This is the roots-source decision (docs/decisions.md D69): bundled
/// Mozilla roots — deterministic across every tier-1 platform and
/// architecture, no system-store dependency, the posture Firefox takes
/// with its own bundled root program. The system store is a recorded
/// refinement. An explicitly empty store ([`RootCertStore::empty`])
/// still fails every `https:` exchange closed (the D67 posture).
#[must_use]
pub fn bundled_roots() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots
        .roots
        .extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots
}

/// A live transport stream: plain TCP (`http:`) or rustls TLS over TCP
/// (`https:` / `wss:`) — the D67 two-transpose shape behind one stream
/// type. The live WebSocket transport (D99) owns one across pumps: the
/// socket stays open for the connection's lifetime instead of closing
/// with a single exchange.
#[derive(Debug)]
pub(crate) enum TransportStream {
    /// Plain TCP (`http:` / `ws:`).
    Plain(TcpStream),
    /// rustls TLS over TCP (`https:` / `wss:`) — boxed (the variant-size
    /// balance the `large_enum_variant` lint names; the stream is one per
    /// connection, so the indirection is free).
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl TransportStream {
    /// Set the read deadline (the D67 timeout posture). A zero duration
    /// puts the stream in non-blocking mode — the pump shape: an empty
    /// socket reads as `WouldBlock` instead of blocking (D99). (std rejects
    /// a zero `set_read_timeout`, so the zero shape rides `set_nonblocking`.)
    pub(crate) fn set_read_deadline(&mut self, timeout: Duration) -> std::io::Result<()> {
        if timeout == Duration::ZERO {
            return self.set_nonblocking(true);
        }
        self.set_read_timeout(Some(timeout))
    }

    /// Put the stream in (or out of) non-blocking mode (the zero-deadline
    /// shape rides it — D99).
    pub(crate) fn set_nonblocking(&mut self, nonblocking: bool) -> std::io::Result<()> {
        match self {
            Self::Plain(tcp) => tcp.set_nonblocking(nonblocking),
            Self::Tls(tls) => tls.sock.set_nonblocking(nonblocking),
        }
    }

    pub(crate) fn set_read_timeout(&mut self, timeout: Option<Duration>) -> std::io::Result<()> {
        match self {
            Self::Plain(tcp) => tcp.set_read_timeout(timeout),
            Self::Tls(tls) => tls.sock.set_read_timeout(timeout),
        }
    }
}

impl Read for TransportStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(tcp) => tcp.read(buf),
            Self::Tls(tls) => tls.read(buf),
        }
    }
}

impl Write for TransportStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(tcp) => tcp.write(buf),
            Self::Tls(tls) => tls.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(tcp) => tcp.flush(),
            Self::Tls(tls) => tls.flush(),
        }
    }
}

/// Read until the response head completes (the D66 read plan's head half —
/// the HTTP exchange rides it (D67) and the WebSocket handshake rides the
/// same loop (D99)): an incomplete head keeps reading; the limit fails
/// closed; EOF before the head completes is [`NetError::IncompleteMessage`]
/// (the caller's parse would fail closed on the partial bytes anyway).
pub(crate) fn read_head<S: Read>(
    stream: &mut S,
    buf: &mut Vec<u8>,
    head_limit: usize,
) -> Result<(ResponseHead, usize), NetError> {
    let mut chunk = [0u8; READ_CHUNK];
    loop {
        match parse_response_head(buf) {
            Ok((head, consumed)) => return Ok((head, consumed)),
            // An incomplete head is not yet an error: keep reading.
            Err(NetError::IncompleteMessage) => {}
            Err(error) => return Err(error),
        }
        if buf.len() > head_limit {
            return Err(NetError::Connector(format!(
                "response head exceeds the {head_limit}-byte limit"
            )));
        }
        if read_chunk(stream, &mut chunk, buf)? == 0 {
            return Err(NetError::IncompleteMessage);
        }
    }
}

/// A [`Connector`] over real sockets: plain TCP for `http:`, rustls TLS for
/// `https:` (D11 Tier A). One connection per exchange in v0 (no reuse —
/// recorded).
pub struct SocketConnector {
    connect_timeout: Duration,
    io_timeout: Duration,
    roots: RootCertStore,
}

impl SocketConnector {
    /// A new connector. `roots` is the TLS trust-anchor store for `https:`
    /// exchanges (an empty store fails every TLS exchange closed); the
    /// deadlines are [`DEFAULT_CONNECT_TIMEOUT`] / [`DEFAULT_IO_TIMEOUT`].
    pub fn new(roots: RootCertStore) -> Self {
        Self {
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            io_timeout: DEFAULT_IO_TIMEOUT,
            roots,
        }
    }

    /// Override the connect and I/O deadlines.
    pub fn with_timeouts(mut self, connect_timeout: Duration, io_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self.io_timeout = io_timeout;
        self
    }

    /// Open a transport stream for a URL (the D67 connect shape): plain TCP
    /// for `http:`, rustls TLS for `https:`; other schemes fail closed. The
    /// I/O deadlines ride the stream. The live WebSocket transport (D99)
    /// rides this seam — the socket stays open across pumps instead of
    /// closing with a single exchange.
    pub(crate) fn open_stream(&self, url: &Url) -> Result<TransportStream, NetError> {
        let tls = match url.scheme.as_str() {
            "http" => false,
            "https" => true,
            other => {
                return Err(NetError::Connector(format!(
                    "unsupported scheme for transport: {other:?}"
                )));
            }
        };
        let port = url
            .port
            .or_else(|| Url::default_port_for_scheme(&url.scheme))
            .ok_or_else(|| NetError::Connector(format!("no port for scheme {:?}", url.scheme)))?;
        let addrs = (url.host.as_str(), port)
            .to_socket_addrs()
            .map_err(|error| {
                NetError::Connector(format!(
                    "address resolution for {:?} failed: {error}",
                    url.host
                ))
            })?
            .collect::<Vec<_>>();
        if addrs.is_empty() {
            return Err(NetError::Connector(format!(
                "no address for host {:?}",
                url.host
            )));
        }
        // Try each resolved address in order: a multi-homed host (or an
        // IPv6-first `localhost`) must not mask a reachable address.
        let mut tcp = None;
        let mut last_error = None;
        for addr in &addrs {
            match TcpStream::connect_timeout(addr, self.connect_timeout) {
                Ok(stream) => {
                    tcp = Some(stream);
                    break;
                }
                Err(error) => last_error = Some(error),
            }
        }
        let Some(tcp) = tcp else {
            let detail = last_error
                .map(|error| error.to_string())
                .unwrap_or_else(|| "no addresses tried".to_string());
            return Err(NetError::Connector(format!(
                "connect to {:?}:{port} failed: {detail}",
                url.host
            )));
        };
        tcp.set_read_timeout(Some(self.io_timeout))
            .map_err(|error| NetError::Connector(format!("read-timeout setup failed: {error}")))?;
        tcp.set_write_timeout(Some(self.io_timeout))
            .map_err(|error| NetError::Connector(format!("write-timeout setup failed: {error}")))?;
        if tls {
            let config = std::sync::Arc::new(
                rustls::ClientConfig::builder_with_provider(ring_provider())
                    .with_safe_default_protocol_versions()
                    .map_err(|error| NetError::Connector(format!("TLS config failed: {error}")))?
                    .with_root_certificates(self.roots.clone())
                    .with_no_client_auth(),
            );
            let server_name =
                rustls::pki_types::ServerName::try_from(url.host.clone()).map_err(|_| {
                    NetError::Connector(format!("invalid TLS server name: {:?}", url.host))
                })?;
            let conn = rustls::ClientConnection::new(config, server_name)
                .map_err(|error| NetError::Connector(format!("TLS setup failed: {error}")))?;
            Ok(TransportStream::Tls(Box::new(rustls::StreamOwned::new(
                conn, tcp,
            ))))
        } else {
            Ok(TransportStream::Plain(tcp))
        }
    }
}

impl Connector for SocketConnector {
    fn exchange(&self, request: &Request) -> Result<Vec<u8>, NetError> {
        let mut stream = self.open_stream(&request.url)?;
        exchange_on(&mut stream, request)
    }
}

/// Write the serialized request and read the complete raw response. The
/// framing read plan mirrors the D66 codec's precedence: chunked TE wins
/// over Content-Length, read-until-close otherwise. The client re-frames
/// the returned bytes (the seam contract).
fn exchange_on<S: Read + Write>(stream: &mut S, request: &Request) -> Result<Vec<u8>, NetError> {
    let raw_request = serialize_request(request)?;
    stream
        .write_all(&raw_request)
        .map_err(|error| NetError::Connector(format!("request write failed: {error}")))?;
    stream
        .flush()
        .map_err(|error| NetError::Connector(format!("request flush failed: {error}")))?;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; READ_CHUNK];
    let (head, consumed) = read_head(stream, &mut buf, HEAD_LIMIT)?;
    let chunked = head.headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked")
    });
    if chunked {
        // Read to the zero-size terminator: the raw chunked stream rides to
        // the client, which decodes it (D66). EOF ends the loop (a truncated
        // stream fails closed in the client's decoder).
        while decode_chunked(&buf[consumed..]).is_err() {
            if read_chunk(stream, &mut chunk, &mut buf)? == 0 {
                break;
            }
        }
    } else if let Some(length) = content_length_of(&head) {
        // A length beyond `usize` can never be satisfied: hand back what was
        // read; the client fails closed (the D66 32-bit rule).
        let Ok(expected) = usize::try_from(length) else {
            return Ok(buf);
        };
        while buf.len().saturating_sub(consumed) < expected {
            if read_chunk(stream, &mut chunk, &mut buf)? == 0 {
                break;
            }
        }
    } else {
        // No usable framing: read until close.
        while read_chunk(stream, &mut chunk, &mut buf)? > 0 {}
    }
    Ok(buf)
}

/// The `Content-Length` value when the head carries a parseable one.
fn content_length_of(head: &ResponseHead) -> Option<u64> {
    head.headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<u64>().ok())
}

/// Read one chunk from the stream into the buffer; 0 means EOF.
fn read_chunk<S: Read>(
    stream: &mut S,
    chunk: &mut [u8],
    buf: &mut Vec<u8>,
) -> Result<usize, NetError> {
    let read = stream
        .read(chunk)
        .map_err(|error| NetError::Connector(format!("response read failed: {error}")))?;
    buf.extend_from_slice(&chunk[..read]);
    Ok(read)
}

// Socket-connector tests (D67): real localhost sockets, offline and
// deterministic — a plain `TcpListener` for `http:` exchanges and a
// rustls/TLS server over an `rcgen`-generated certificate for `https:`
// exchanges. No external network; `localhost` resolution stays local.

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use crate::SocketConnector;
    use crate::bundled_roots;
    use crate::client::{Client, Connector};
    use crate::cookies::CookieJar;
    use crate::message::{NetError, Request};
    use crate::url::Url;
    // The ring-provider helper is private to the module; the glob import
    // does not carry private items.
    use super::ring_provider;

    /// Spawn a localhost test server. Each accepted connection is handed to
    /// `handle` together with its connection index; the server thread ends
    /// when `handle` returns `false`. Returns the bound port.
    fn spawn_server<F>(handle: F) -> u16
    where
        F: Fn(usize, &mut TcpStream) -> bool + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("test server bind");
        let port = listener
            .local_addr()
            .expect("test server local addr")
            .port();
        std::thread::spawn(move || {
            let mut index = 0;
            while let Ok((mut stream, _peer)) = listener.accept() {
                if !handle(index, &mut stream) {
                    break;
                }
                index += 1;
            }
        });
        port
    }

    /// A canned HTTP/1.1 response (status + headers + body).
    fn response(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status} X\r\n").into_bytes();
        for (name, value) in headers {
            out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(body);
        out
    }

    /// Read one request head (up to the blank line) from the stream.
    fn read_request_head(stream: &mut TcpStream) -> Vec<u8> {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set read timeout");
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while stream.read(&mut byte).map(|n| n > 0).unwrap_or(false) {
            buf.push(byte[0]);
            if buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        buf
    }

    /// A self-signed CA plus a `localhost` leaf it signed (test-only key
    /// material, regenerated per call — never committed). webpki rejects a
    /// CA certificate as the end-entity, so the trust anchor (the CA) and
    /// the served leaf are separate certificates.
    struct TestCert {
        ca_der: Vec<u8>,
        leaf_der: Vec<u8>,
        leaf_key_der: Vec<u8>,
    }

    fn test_cert() -> TestCert {
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).expect("ca params");
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca_key = rcgen::KeyPair::generate().expect("ca key");
        let ca_cert = ca_params.self_signed(&ca_key).expect("ca cert");
        let issuer = rcgen::Issuer::new(ca_params, ca_key);
        let leaf_params =
            rcgen::CertificateParams::new(vec!["localhost".to_string()]).expect("leaf params");
        let leaf_key = rcgen::KeyPair::generate().expect("leaf key");
        let leaf = leaf_params
            .signed_by(&leaf_key, &issuer)
            .expect("leaf cert");
        TestCert {
            ca_der: ca_cert.der().to_vec(),
            leaf_der: leaf.der().to_vec(),
            leaf_key_der: leaf_key.serialize_der(),
        }
    }

    /// A `ResolvesServerCert` that always answers with one certificate.
    #[derive(Debug)]
    struct FixedCert(Arc<rustls::sign::CertifiedKey>);

    impl rustls::server::ResolvesServerCert for FixedCert {
        fn resolve(
            &self,
            _client_hello: rustls::server::ClientHello<'_>,
        ) -> Option<Arc<rustls::sign::CertifiedKey>> {
            Some(Arc::clone(&self.0))
        }
    }

    /// Spawn a localhost TLS server answering one connection with `response`.
    fn spawn_tls_server(response: Vec<u8>, test_cert: TestCert) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("tls server bind");
        let port = listener.local_addr().expect("tls server local addr").port();
        std::thread::spawn(move || {
            let Ok((mut tcp, _peer)) = listener.accept() else {
                return;
            };
            let certified = rustls::sign::CertifiedKey::from_der(
                vec![rustls::pki_types::CertificateDer::from(test_cert.leaf_der)],
                rustls::pki_types::PrivateKeyDer::try_from(test_cert.leaf_key_der)
                    .expect("private key DER"),
                &ring_provider(),
            )
            .expect("certified key");
            let config = rustls::server::ServerConfig::builder_with_provider(ring_provider())
                .with_safe_default_protocol_versions()
                .expect("server protocol versions")
                .with_no_client_auth()
                .with_cert_resolver(Arc::new(FixedCert(Arc::new(certified))));
            let mut conn =
                rustls::ServerConnection::new(Arc::new(config)).expect("server connection");
            let mut stream = rustls::Stream::new(&mut conn, &mut tcp);
            // Lenient: an untrusted-client test aborts the handshake here.
            let _ = stream.write_all(&response);
            let _ = stream.flush();
            // Dropping the stream closes the connection.
        });
        port
    }

    fn empty_connector() -> SocketConnector {
        SocketConnector::new(rustls::RootCertStore::empty())
    }

    #[test]
    fn should_exchange_over_tcp_when_http_url() {
        let body = b"hello";
        let response = response(200, &[("Content-Length", &body.len().to_string())], body);
        let port = spawn_server(move |_index, stream| {
            stream.write_all(&response).expect("write response");
            false
        });
        let mut client = Client::new(Arc::new(empty_connector()), CookieJar::new());
        let request = Request::get(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap());
        let response = client.fetch(&request, 0).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, body);
    }

    #[test]
    fn should_send_request_line_and_derived_host_when_exchanging() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&captured);
        let response = response(200, &[("Content-Length", "0")], b"");
        let port = spawn_server(move |_index, stream| {
            let head = read_request_head(stream);
            sink.lock().expect("capture not poisoned").push(head);
            stream.write_all(&response).expect("write response");
            false
        });
        let mut client = Client::new(Arc::new(empty_connector()), CookieJar::new());
        let request = Request::get(Url::parse(&format!("http://127.0.0.1:{port}/a")).unwrap());
        client.fetch(&request, 0).unwrap();
        let captured = captured.lock().expect("capture not poisoned");
        assert_eq!(
            captured[0],
            format!("GET /a HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").into_bytes()
        );
    }

    #[test]
    fn should_read_chunked_body_when_transfer_encoding_chunked() {
        // "Wikipedia" split as 4+5 bytes, chunked-framed.
        let mut response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        response.extend_from_slice(b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n");
        let port = spawn_server(move |_index, stream| {
            stream.write_all(&response).expect("write response");
            false
        });
        let mut client = Client::new(Arc::new(empty_connector()), CookieJar::new());
        let request = Request::get(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap());
        let response = client.fetch(&request, 0).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"Wikipedia");
    }

    #[test]
    fn should_read_until_close_when_no_framing_headers() {
        let response = b"HTTP/1.1 200 OK\r\n\r\nplain-until-close".to_vec();
        let port = spawn_server(move |_index, stream| {
            // Drain the request first: closing with unread data would RST
            // the connection instead of a clean FIN (the read-until-close
            // path needs the EOF, not a reset).
            read_request_head(stream);
            stream.write_all(&response).expect("write response");
            false
        });
        let mut client = Client::new(Arc::new(empty_connector()), CookieJar::new());
        let request = Request::get(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap());
        let response = client.fetch(&request, 0).unwrap();
        assert_eq!(response.body, b"plain-until-close");
    }

    #[test]
    fn should_tls_when_https_and_root_is_trusted() {
        let test_cert = test_cert();
        let mut roots = rustls::RootCertStore::empty();
        let (added, _ignored) =
            roots.add_parsable_certificates([rustls::pki_types::CertificateDer::from(
                test_cert.ca_der.clone(),
            )]);
        assert_eq!(added, 1);
        let response = response(200, &[("Content-Length", "2")], b"hi");
        let port = spawn_tls_server(response, test_cert);
        let connector = SocketConnector::new(roots)
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(5));
        let mut client = Client::new(Arc::new(connector), CookieJar::new());
        let request = Request::get(Url::parse(&format!("https://localhost:{port}/")).unwrap());
        let response = client.fetch(&request, 0).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hi");
    }

    #[test]
    fn should_fail_when_https_root_is_not_trusted() {
        let test_cert = test_cert();
        let response = response(200, &[("Content-Length", "2")], b"hi");
        let port = spawn_tls_server(response, test_cert);
        let connector =
            empty_connector().with_timeouts(Duration::from_secs(5), Duration::from_secs(5));
        let mut client = Client::new(Arc::new(connector), CookieJar::new());
        let request = Request::get(Url::parse(&format!("https://localhost:{port}/")).unwrap());
        let result = client.fetch(&request, 0);
        assert!(matches!(result, Err(NetError::Connector(_))), "{result:?}");
    }

    #[test]
    fn should_bundle_a_nonempty_mozilla_root_store() {
        // The roots-source decision (docs/decisions.md D69): the
        // production trust anchors are Mozilla's bundled root set,
        // compiled in — deterministic across every tier-1 platform and
        // architecture, with no system-store dependency.
        let roots = bundled_roots();
        assert!(
            !roots.is_empty(),
            "the bundled root store must not be empty"
        );
        assert!(
            roots.len() >= 100,
            "Mozilla's root set spans well over a hundred roots (got {})",
            roots.len()
        );
    }

    #[test]
    fn should_fail_closed_on_an_untrusted_ca_even_with_bundled_roots() {
        // The bundled Mozilla roots must not trust throwaway test CAs:
        // the D67 untrusted shape, now against the production store. The
        // handshake reaching certificate verification proves the store
        // is wired into a real TLS exchange (not merely constructed).
        let test_cert = test_cert();
        let response = response(200, &[("Content-Length", "2")], b"hi");
        let port = spawn_tls_server(response, test_cert);
        let connector = SocketConnector::new(bundled_roots())
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(5));
        let mut client = Client::new(Arc::new(connector), CookieJar::new());
        let request = Request::get(Url::parse(&format!("https://localhost:{port}/")).unwrap());
        let result = client.fetch(&request, 0);
        assert!(matches!(result, Err(NetError::Connector(_))), "{result:?}");
    }

    #[test]
    fn should_fail_closed_when_scheme_is_not_http_or_https() {
        // No server is contacted: the scheme check precedes any resolution.
        let request = Request::get(Url::parse("ftp://example.com/").unwrap());
        let result = empty_connector().exchange(&request);
        match result {
            Err(NetError::Connector(message)) => {
                assert!(message.contains("ftp"), "{message}");
            }
            other => panic!("expected a connector failure, got {other:?}"),
        }
    }

    #[test]
    fn should_fail_when_connect_is_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        let request = Request::get(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap());
        let result = empty_connector().exchange(&request);
        assert!(matches!(result, Err(NetError::Connector(_))), "{result:?}");
    }

    #[test]
    fn should_fail_when_read_times_out() {
        let port = spawn_server(|_index, stream| {
            std::thread::sleep(Duration::from_secs(2));
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\nlate").ok();
            false
        });
        let connector = SocketConnector::new(rustls::RootCertStore::empty())
            .with_timeouts(Duration::from_secs(5), Duration::from_millis(150));
        let request = Request::get(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap());
        let result = connector.exchange(&request);
        assert!(matches!(result, Err(NetError::Connector(_))), "{result:?}");
    }

    #[test]
    fn should_attach_cookies_and_follow_redirects_over_real_sockets() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&captured);
        let responses = [
            response(
                302,
                &[
                    ("Location", "/b"),
                    ("Set-Cookie", "sess=abc"),
                    ("Content-Length", "0"),
                ],
                b"",
            ),
            response(200, &[("Content-Length", "4")], b"done"),
        ];
        let hop_count = responses.len();
        let port = spawn_server(move |index, stream| {
            let head = read_request_head(stream);
            sink.lock().expect("capture not poisoned").push(head);
            stream.write_all(&responses[index]).expect("write response");
            index + 1 < hop_count
        });
        let mut client = Client::new(Arc::new(empty_connector()), CookieJar::new());
        let request = Request::get(Url::parse(&format!("http://127.0.0.1:{port}/a")).unwrap());
        let response = client.fetch(&request, 0).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"done");
        let captured = captured.lock().expect("capture not poisoned");
        assert_eq!(captured.len(), 2);
        let hop_two = String::from_utf8(captured[1].clone()).expect("utf8 request");
        assert!(hop_two.starts_with("GET /b HTTP/1.1\r\n"), "{hop_two}");
        assert!(hop_two.contains("Cookie: sess=abc"), "{hop_two}");
    }

    #[test]
    fn should_fail_when_response_head_exceeds_the_limit() {
        let mut response = b"HTTP/1.1 200 OK\r\n".to_vec();
        while response.len() < 70 * 1024 {
            response.extend_from_slice(b"X-Pad: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n");
        }
        // No blank-line terminator: the head never completes.
        let port = spawn_server(move |_index, stream| {
            stream.write_all(&response).ok();
            false
        });
        let request = Request::get(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap());
        let result = empty_connector().exchange(&request);
        assert!(matches!(result, Err(NetError::Connector(_))), "{result:?}");
    }
}
