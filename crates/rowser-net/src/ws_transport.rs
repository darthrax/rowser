//! WebSocket live-connection transport: the session layer (leg 91, D99).
//!
//! The transport is the fourth layer of the WebSocket workstream: the frame
//! codec landed at leg 88 (D96 — [`crate::websocket`]), the opening
//! handshake at leg 89 (D97 — [`crate::ws_handshake`]), and the connection
//! state machine at leg 90 (D98 — [`crate::ws_connection`]). Those layers are
//! **pure**; this one owns the **socket**: the D66/D67 seams are
//! request/response-shaped (one exchange, one stream), but a WebSocket
//! connection must stay open across pumps — the transport reshape (D99) is
//! what lets the socket survive between ticks.
//!
//! # The composed shape
//!
//! - **The ws/wss → http/https mapping** ([`map_ws_scheme`]): `ws:` maps to
//!   `http:`, `wss:` to `https:` (the D65/D67 stack speaks http/https); every
//!   other scheme fails closed before any I/O. The port rides as given — the
//!   defaults derive from the mapped scheme (80/443), and the `Host` header
//!   follows the mapped URL through `serialize_request`.
//! - **The client-key RNG** (the D99 source decision — `getrandom`): the
//!   opening handshake's client key is 16 OS-random bytes, base64-encoded
//!   (RFC 6455 §5.2 — the canonical-nonce shape the D97 builder's gate
//!   rides). The pure layers hold no RNG (the D97 posture); the transport
//!   supplies it.
//! - **The frame masking** (RFC 6455 §5.3): every outgoing frame intent
//!   ([`WsOutgoing`]) is encoded with a **fresh random 4-byte mask key**
//!   (the client→server shape — the D98 intent split: the state machine
//!   decides what, the transport decides how).
//! - **The handshake composition** ([`handshake_on`]): the D97 pieces ride
//!   the socket — build the request, write it (driving the TLS handshake
//!   for `wss:`), read the head with the D66 read plan ([`crate::socket`]'s
//!   `read_head`), validate the 101 upgrade, and hand back the post-head
//!   bytes (the server may pipeline frames immediately after the 101 —
//!   they ride the first pump as the session's seed).
//! - **The pump** ([`LiveWebSocket::pump`]): the event-loop shape — the
//!   caller pumps when it has work; the session carries the socket between
//!   pumps. A pump drains the readable bytes (the non-blocking deadline —
//!   an empty socket reads as `WouldBlock`, never an error), feeds them to
//!   the D98 state machine, writes the outgoing intents (masked), and
//!   closes the socket when the close handshake completes (the D98
//!   post-close posture). An abnormal TCP closure (EOF without the close
//!   handshake) fails the pump (the 1006 territory — v0: an I/O error,
//!   recorded).

use std::io::{Read, Write};
use std::time::Duration;

use crate::message::NetError;
use crate::serialize_request;
use crate::socket::{HEAD_LIMIT, READ_CHUNK, SocketConnector, TransportStream, read_head};
use crate::url::Url;
use crate::websocket::encode_frame;
use crate::ws_connection::{WsConnection, WsConnectionError, WsConnectionState, WsEvent};
use crate::ws_handshake::{
    WsHandshakeError, base64_encode, build_handshake_request, validate_handshake_response,
};

/// Why a live WebSocket connection could not be established or pumped
/// (fail-closed). The per-concern-enum posture — the [`WsError`] (codec) /
/// [`WsHandshakeError`] (handshake) / [`WsConnectionError`] (state machine)
/// siblings; the transport carries those taxonomies rather than
/// re-inventing them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsTransportError {
    /// The URL's scheme is not `ws`/`wss` (the value is carried for
    /// reporting — the fail-closed gate rides before any I/O).
    UnsupportedScheme(String),
    /// The OS randomness source failed (the detail is carried for
    /// reporting — the client key + the mask keys are RFC 6455 §5.2/§5.3
    /// randomness; the D99 source decision: `getrandom`).
    Random(String),
    /// The opening handshake failed (the D97 taxonomy is carried — the
    /// status/Upgrade/Connection/Accept checks or the key gate).
    Handshake(WsHandshakeError),
    /// The connection-level protocol failed (the D98 taxonomy is carried —
    /// the state machine has already failed the connection closed; the
    /// transport closes the socket).
    Connection(WsConnectionError),
    /// The D66/D67 wire/transport stack failed (the head parse, the request
    /// serialization, or the connector open — the [`NetError`] is carried).
    Wire(NetError),
    /// Socket I/O failed outside the validated layers (the detail is
    /// carried — the D67 Connector-string posture; includes the abnormal
    /// TCP closure — EOF without the close handshake).
    Io(String),
}

impl std::fmt::Display for WsTransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WsTransportError::UnsupportedScheme(scheme) => {
                write!(
                    f,
                    "unsupported WebSocket URL scheme: {scheme:?} (expected ws/wss)"
                )
            }
            WsTransportError::Random(detail) => {
                write!(f, "WebSocket randomness source failed: {detail}")
            }
            WsTransportError::Handshake(error) => {
                write!(f, "WebSocket handshake failed: {error}")
            }
            WsTransportError::Connection(error) => {
                write!(f, "WebSocket connection failed: {error}")
            }
            WsTransportError::Wire(error) => {
                write!(f, "WebSocket wire/transport failure: {error}")
            }
            WsTransportError::Io(detail) => {
                write!(f, "WebSocket socket I/O failure: {detail}")
            }
        }
    }
}

impl std::error::Error for WsTransportError {}

/// Map a ws/wss URL to its http/https transport twin (the scheme the
/// D66/D67 stack speaks): `ws:` → `http:`, `wss:` → `https:`; every other
/// scheme fails closed. The port rides as given — the defaults derive from
/// the mapped scheme (80/443, the D65 rule), and the `Host` header follows
/// the mapped URL through `serialize_request`.
pub(crate) fn map_ws_scheme(url: &Url) -> Result<Url, WsTransportError> {
    let mut mapped = url.clone();
    mapped.scheme = match url.scheme.as_str() {
        "ws" => "http".to_string(),
        "wss" => "https".to_string(),
        other => return Err(WsTransportError::UnsupportedScheme(other.to_string())),
    };
    Ok(mapped)
}

/// The client key's nonce length (RFC 6455 §5.2 — 16 random bytes, 24
/// base64 characters with `==` padding).
const CLIENT_KEY_NONCE_LEN: usize = 16;

/// Generate the opening-handshake client key: 16 OS-random bytes,
/// base64-encoded (RFC 6455 §5.2 — the canonical-nonce shape the D97
/// builder's gate rides). The randomness source is the OS CSPRNG
/// (`getrandom` — the D99 source decision: already locked in the tree via
/// ring 0.17.14, cross-platform across the tier-1 targets).
fn generate_client_key() -> Result<String, WsTransportError> {
    let mut nonce = [0u8; CLIENT_KEY_NONCE_LEN];
    getrandom::getrandom(&mut nonce)
        .map_err(|error| WsTransportError::Random(error.to_string()))?;
    Ok(base64_encode(&nonce))
}

/// A fresh 4-byte frame mask key (RFC 6455 §5.3 — the mask key is random
/// per frame; the D97 randomness posture: the pure state machine holds no
/// RNG, the transport supplies it).
fn random_mask_key() -> Result<[u8; 4], WsTransportError> {
    let mut key = [0u8; 4];
    getrandom::getrandom(&mut key).map_err(|error| WsTransportError::Random(error.to_string()))?;
    Ok(key)
}

/// The opening-handshake composition over any stream (the hermetic shape —
/// the mock-stream tests ride it): map the scheme (fail closed before any
/// I/O), generate the client key, write the D97 handshake request, read
/// the response head (the D66 read plan), validate the 101 upgrade (the
/// D97 checks), and hand back the post-head bytes — the server may
/// pipeline frames immediately after the 101 (they ride the session's
/// first pump).
fn handshake_on<S: Read + Write>(
    stream: &mut S,
    url: &Url,
    head_limit: usize,
) -> Result<Vec<u8>, WsTransportError> {
    // The scheme map fail-closes before any I/O (the ftp/file shape).
    let mapped = map_ws_scheme(url)?;
    let client_key = generate_client_key()?;
    let request =
        build_handshake_request(&mapped, &client_key).map_err(WsTransportError::Handshake)?;
    let raw = serialize_request(&request).map_err(WsTransportError::Wire)?;
    stream
        .write_all(&raw)
        .map_err(|error| WsTransportError::Io(format!("handshake write failed: {error}")))?;
    stream
        .flush()
        .map_err(|error| WsTransportError::Io(format!("handshake flush failed: {error}")))?;
    let mut buf: Vec<u8> = Vec::new();
    let (head, consumed) =
        read_head(stream, &mut buf, head_limit).map_err(WsTransportError::Wire)?;
    validate_handshake_response(&head, &client_key).map_err(WsTransportError::Handshake)?;
    // The post-head bytes: the server may pipeline frames immediately after
    // the 101 — they ride the session's first pump.
    Ok(buf[consumed..].to_vec())
}

/// One pump pass over any stream (the hermetic shape): feed the seed bytes
/// (the handshake's post-head leftovers), drain the readable bytes (the
/// non-blocking deadline — `WouldBlock`/`TimedOut` is "no data now", never
/// an error), feed them to the state machine, encode the outgoing frame
/// intents under fresh random mask keys (RFC 6455 §5.3), and write them in
/// one pass. Returns the events + whether the socket must close now (the
/// close handshake completed — the D98 post-close posture — or the peer
/// closed the TCP connection).
fn pump_on<S: Read + Write>(
    stream: &mut S,
    connection: &mut WsConnection,
    seed: &mut Vec<u8>,
) -> Result<(Vec<WsEvent>, bool), WsTransportError> {
    let mut events = Vec::new();
    // 1. The handshake's post-head bytes ride first (the D98 feed).
    if !seed.is_empty() {
        let seed = std::mem::take(seed);
        events.extend(
            connection
                .feed(&seed)
                .map_err(WsTransportError::Connection)?,
        );
    }
    // 2. Drain the readable bytes (the non-blocking deadline — an empty
    //    socket is "no data now", never an error).
    let mut chunk = [0u8; READ_CHUNK];
    let mut eof = false;
    loop {
        if connection.state() == WsConnectionState::Closed {
            // Post-close bytes are ignored (the D98 posture) — the socket
            // closes; stop draining.
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                eof = true;
                break;
            }
            Ok(n) => {
                events.extend(
                    connection
                        .feed(&chunk[..n])
                        .map_err(WsTransportError::Connection)?,
                );
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                // The deadline elapsed with no data — "no data now".
                break;
            }
            Err(error) => {
                return Err(WsTransportError::Io(format!("socket read failed: {error}")));
            }
        }
    }
    // 3. Write the outgoing intents (fresh random mask keys per frame —
    //    RFC 6455 §5.3; the D98 intent split: the state machine decides
    //    what, the transport decides how).
    let outgoing = connection.take_outgoing();
    if !outgoing.is_empty() {
        let mut wire: Vec<u8> = Vec::new();
        for intent in &outgoing {
            let key = random_mask_key()?;
            wire.extend_from_slice(
                &encode_frame(intent.opcode, &intent.payload, Some(key)).map_err(|error| {
                    WsTransportError::Io(format!("frame encode failed: {error}"))
                })?,
            );
        }
        stream
            .write_all(&wire)
            .map_err(|error| WsTransportError::Io(format!("frame write failed: {error}")))?;
        stream
            .flush()
            .map_err(|error| WsTransportError::Io(format!("frame flush failed: {error}")))?;
    }
    // 4. The close decision.
    if eof {
        if connection.state() == WsConnectionState::Closed {
            return Ok((events, true));
        }
        // The peer closed the TCP connection without completing the close
        // handshake — an abnormal closure (RFC 6455 §7.1.4 — the 1006
        // territory; v0 surfaces it as an I/O failure, recorded).
        return Err(WsTransportError::Io(
            "peer closed the connection without a close handshake".to_string(),
        ));
    }
    if connection.state() == WsConnectionState::Closed {
        return Ok((events, true));
    }
    Ok((events, false))
}

/// The live WebSocket connection: the session object the D96 codec + D97
/// handshake + D98 state machine compose into. It owns the socket across
/// pumps — the D66/D67 seams are request/response-shaped, so the transport
/// reshape (D99) is what lets the socket stay open across ticks: the
/// caller pumps the connection when it has work (the event-loop shape),
/// and the session carries the lifecycle between pumps.
///
/// # v0 shape (recorded refinements)
///
/// - The pump deadline is non-blocking (the event-loop shape — an empty
///   socket reads as `WouldBlock` instead of blocking the tick); a
///   configurable deadline rides the realm-side leg.
/// - The post-head handshake bytes ride the first pump as the session's
///   seed (the server may pipeline frames immediately after the 101).
/// - An abnormal TCP closure (EOF without the close handshake) fails the
///   pump with an I/O error and closes the socket (the 1006 territory —
///   the realm-side `onclose`/`onerror` mapping rides the realm leg).
/// - No app/shell wiring: the realm-side `WebSocket` global (the D75
///   fetch-queue precedent) + the tick integration ride later legs.
#[derive(Debug)]
pub struct LiveWebSocket {
    stream: Option<TransportStream>,
    connection: WsConnection,
    seed: Vec<u8>,
    done: bool,
}

impl LiveWebSocket {
    /// Connect: map the ws/wss scheme, generate the client key (the D99
    /// randomness source), open the socket through the connector (the D67
    /// connect shape — TCP for `ws:`, TLS for `wss:`), ride the opening
    /// handshake (the D97 pieces over the D66 head read), and switch the
    /// stream to the non-blocking pump deadline. The post-head bytes (if
    /// any) ride the first [`LiveWebSocket::pump`].
    pub fn connect(connector: &SocketConnector, url: &Url) -> Result<Self, WsTransportError> {
        let mapped = map_ws_scheme(url)?;
        let mut stream = connector
            .open_stream(&mapped)
            .map_err(WsTransportError::Wire)?;
        let seed = handshake_on(&mut stream, url, HEAD_LIMIT)?;
        // The pump deadline: non-blocking (the event-loop shape — an empty
        // socket reads as WouldBlock instead of blocking the tick).
        stream.set_read_deadline(Duration::ZERO).map_err(|error| {
            WsTransportError::Io(format!("read-deadline setup failed: {error}"))
        })?;
        Ok(Self {
            stream: Some(stream),
            connection: WsConnection::new(),
            seed,
            done: false,
        })
    }

    /// The connection's lifecycle state (the D98 state machine's —
    /// Open/Closing/Closed).
    #[must_use]
    pub fn state(&self) -> WsConnectionState {
        self.connection.state()
    }

    /// Is the session done — the socket closed (the close handshake
    /// completed, or the peer/the transport ended it)? A done session
    /// pumps inertly and its sends fail closed (the D98 post-close
    /// posture).
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.done || self.connection.state() == WsConnectionState::Closed
    }

    /// Queue a text message (the D98 `send_text` facade — the frame rides
    /// the next pump; the transport masks + encodes it with a fresh random
    /// key).
    pub fn send_text(&mut self, text: &str) -> Result<(), WsTransportError> {
        self.require_live()?;
        self.connection
            .send_text(text)
            .map_err(WsTransportError::Connection)
    }

    /// Queue a binary message (the D98 `send_binary` facade).
    pub fn send_binary(&mut self, data: &[u8]) -> Result<(), WsTransportError> {
        self.require_live()?;
        self.connection
            .send_binary(data)
            .map_err(WsTransportError::Connection)
    }

    /// Queue a close frame (the D98 `send_close` facade — the state moves
    /// to Closing; the peer's close completes the handshake and the next
    /// pump closes the socket).
    pub fn send_close(&mut self, code: u16, reason: &str) -> Result<(), WsTransportError> {
        self.require_live()?;
        self.connection
            .send_close(code, reason)
            .map_err(WsTransportError::Connection)
    }

    /// Pump: feed the pending bytes (the handshake's post-head seed first),
    /// drain the socket, write the outgoing frames. Returns the events the
    /// bytes produced. A done session pumps inertly (the empty event
    /// list — the D98 post-close posture).
    pub fn pump(&mut self) -> Result<Vec<WsEvent>, WsTransportError> {
        if self.done {
            // A done session pumps inertly (the D98 post-close posture).
            return Ok(Vec::new());
        }
        let Some(stream) = self.stream.as_mut() else {
            // Unreachable while `done` is false (the stream is only taken
            // with done) — defensive.
            return Ok(Vec::new());
        };
        match pump_on(stream, &mut self.connection, &mut self.seed) {
            Ok((events, true)) => {
                // The socket closes now (the D98 posture: the transport
                // closes the socket on the Closed state).
                self.stream = None;
                self.done = true;
                Ok(events)
            }
            Ok((events, false)) => Ok(events),
            Err(error) => {
                // A dead session (abnormal closure, I/O failure): close the
                // socket — no leak (the D98 post-close posture).
                self.stream = None;
                self.done = true;
                Err(error)
            }
        }
    }

    /// The send gate: the session must be live (a done session fails the
    /// sends closed with the Closed state — the D98 taxonomy).
    fn require_live(&self) -> Result<(), WsTransportError> {
        if self.done {
            // The session is dead — the sends fail closed with the Closed
            // state (the D98 taxonomy; the state machine may not have seen
            // a close frame, e.g. the abnormal-closure shape).
            return Err(WsTransportError::Connection(
                WsConnectionError::InvalidState(WsConnectionState::Closed),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::websocket::{WsError, WsFrame, WsOpcode, build_close_payload, decode_frame};
    use crate::ws_accept_key;
    use crate::ws_connection::WsMessage;
    use std::collections::VecDeque;
    use std::io;
    use std::time::Instant;

    // -- the in-memory stream (the hermetic mock) ---------------------------

    /// The in-memory server callback shape (the mock's test scaffolding —
    /// the type-alias shape the D87 `type_complexity` lesson names).
    type MockServer = Box<dyn FnMut(&[u8], &mut Vec<u8>)>;

    /// The in-memory stream: the test plays the server. `incoming` is the
    /// server→client byte stream; `outgoing` captures the client's writes.
    /// An empty `incoming` reads as `WouldBlock` (the non-blocking pump
    /// shape); `eof` ends the stream (`Ok(0)`). The `server` callback runs
    /// once the request head is complete (the handshake tests ride it — the
    /// 101 response depends on the generated client key).
    struct MockStream {
        incoming: VecDeque<u8>,
        outgoing: Vec<u8>,
        eof: bool,
        server: Option<MockServer>,
        server_run: bool,
    }

    impl MockStream {
        fn new() -> Self {
            Self {
                incoming: VecDeque::new(),
                outgoing: Vec::new(),
                eof: false,
                server: None,
                server_run: false,
            }
        }

        fn with_server(mut self, server: impl Fn(&[u8], &mut Vec<u8>) + 'static) -> Self {
            self.server = Some(Box::new(server));
            self
        }

        fn push_server_bytes(&mut self, bytes: &[u8]) {
            self.incoming.extend(bytes.iter().copied());
        }

        fn set_eof(&mut self) {
            self.eof = true;
        }

        fn outgoing_str(&self) -> String {
            String::from_utf8_lossy(&self.outgoing).into_owned()
        }
    }

    impl Read for MockStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            // Run the in-memory server once the request head is complete.
            if !self.server_run
                && self.outgoing.windows(4).any(|w| w == b"\r\n\r\n")
                && let Some(mut server) = self.server.take()
            {
                let mut response = Vec::new();
                server(&self.outgoing, &mut response);
                self.incoming.extend(response);
                self.server_run = true;
            }
            if self.incoming.is_empty() {
                if self.eof {
                    return Ok(0);
                }
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "mock stream empty",
                ));
            }
            let n = buf.len().min(self.incoming.len());
            for (i, byte) in self.incoming.drain(..n).enumerate() {
                buf[i] = byte;
            }
            Ok(n)
        }
    }

    impl Write for MockStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.outgoing.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    // -- the hermetic test helpers ------------------------------------------

    /// Extract the client key from a serialized handshake request head.
    fn extract_client_key(request: &[u8]) -> String {
        let text = String::from_utf8_lossy(request);
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("Sec-WebSocket-Key: ") {
                return value.trim().to_string();
            }
        }
        panic!("no Sec-WebSocket-Key in the request: {text:?}");
    }

    /// The in-memory server: extract the client key from the request head
    /// and answer the 101 upgrade (the D97 accept computation — the public
    /// `ws_accept_key`), appending `extra` (the pipelined post-head bytes).
    fn ws_server(extra: Vec<u8>) -> impl Fn(&[u8], &mut Vec<u8>) {
        move |request: &[u8], out: &mut Vec<u8>| {
            let key = extract_client_key(request);
            out.extend_from_slice(
                format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                    ws_accept_key(&key)
                )
                .as_bytes(),
            );
            out.extend_from_slice(&extra);
        }
    }

    // -- scheme mapping ------------------------------------------------------

    #[test]
    fn should_map_ws_to_http_and_wss_to_https() {
        let ws = Url::parse("ws://example.com/chat").unwrap();
        let mapped = map_ws_scheme(&ws).unwrap();
        assert_eq!(mapped.scheme, "http");
        assert_eq!(mapped.host, "example.com");
        assert_eq!(mapped.path, "/chat");

        let wss = Url::parse("wss://example.com:8443/chat").unwrap();
        let mapped = map_ws_scheme(&wss).unwrap();
        assert_eq!(mapped.scheme, "https");
        assert_eq!(mapped.port, Some(8443));
        assert_eq!(mapped.path, "/chat");
    }

    #[test]
    fn should_fail_closed_on_a_non_ws_scheme() {
        for scheme in ["ftp", "file", "http", "wssx"] {
            let url = Url::parse(&format!("{scheme}://example.com/")).unwrap();
            assert!(
                matches!(
                    map_ws_scheme(&url),
                    Err(WsTransportError::UnsupportedScheme(_))
                ),
                "scheme {scheme:?} must fail closed"
            );
        }
    }

    // -- the client-key RNG ---------------------------------------------------

    #[test]
    fn should_generate_keys_the_d97_builder_accepts() {
        // The generated key must ride the D97 canonical-nonce gate (24 base64
        // characters, `==` padding, canonical tail — RFC 6455 §5.2).
        let url = Url::parse("http://example.com/").unwrap();
        for _ in 0..8 {
            let key = generate_client_key().unwrap();
            assert_eq!(key.len(), 24);
            assert!(key.ends_with("=="), "{key:?}");
            assert!(
                build_handshake_request(&url, &key).is_ok(),
                "the generated key must pass the D97 gate: {key:?}"
            );
        }
    }

    #[test]
    fn should_generate_distinct_keys() {
        // The randomness gate: two generations differ (a 128-bit collision
        // is not a realistic test flake).
        let a = generate_client_key().unwrap();
        let b = generate_client_key().unwrap();
        assert_ne!(a, b);
    }

    // -- the handshake composition --------------------------------------------

    #[test]
    fn should_complete_the_handshake_and_capture_the_request() {
        let mut stream = MockStream::new().with_server(ws_server(Vec::new()));
        let url = Url::parse("ws://example.com/chat").unwrap();
        let leftover = handshake_on(&mut stream, &url, HEAD_LIMIT).unwrap();
        assert!(leftover.is_empty());
        let request = stream.outgoing_str();
        assert!(request.starts_with("GET /chat HTTP/1.1\r\n"), "{request:?}");
        assert!(request.contains("Upgrade: websocket\r\n"), "{request:?}");
        assert!(request.contains("Connection: Upgrade\r\n"), "{request:?}");
        assert!(
            request.contains("Sec-WebSocket-Version: 13\r\n"),
            "{request:?}"
        );
        assert!(request.contains("Host: example.com\r\n"), "{request:?}");
        // The client key: a canonical 24-char base64 nonce.
        let key = extract_client_key(request.as_bytes());
        assert_eq!(key.len(), 24);
        assert!(key.ends_with("=="));
    }

    #[test]
    fn should_ride_the_post_head_bytes_as_leftovers() {
        // The server pipelines a text frame immediately after the 101 head —
        // the leftovers ride to the session's first pump.
        let frame = encode_frame(WsOpcode::Text, b"early", None).unwrap();
        let mut stream = MockStream::new().with_server(ws_server(frame.clone()));
        let url = Url::parse("ws://example.com/").unwrap();
        let leftover = handshake_on(&mut stream, &url, HEAD_LIMIT).unwrap();
        assert_eq!(leftover, frame);
    }

    #[test]
    fn should_fail_closed_on_a_non_101_handshake() {
        let mut stream = MockStream::new().with_server(|_request, out| {
            out.extend_from_slice(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        });
        let url = Url::parse("ws://example.com/").unwrap();
        let error = handshake_on(&mut stream, &url, HEAD_LIMIT).expect_err("400 fails closed");
        assert!(matches!(
            error,
            WsTransportError::Handshake(WsHandshakeError::NotAnUpgrade(400))
        ));
    }

    #[test]
    fn should_fail_closed_on_an_accept_mismatch() {
        let mut stream = MockStream::new().with_server(|_request, out| {
            out.extend_from_slice(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: wrong\r\n\r\n",
            );
        });
        let url = Url::parse("ws://example.com/").unwrap();
        let error = handshake_on(&mut stream, &url, HEAD_LIMIT).expect_err("mismatch fails closed");
        assert!(matches!(
            error,
            WsTransportError::Handshake(WsHandshakeError::AcceptMismatch(_))
        ));
    }

    #[test]
    fn should_fail_closed_on_a_non_ws_scheme_before_any_io() {
        let mut stream = MockStream::new();
        let url = Url::parse("ftp://example.com/").unwrap();
        let error = handshake_on(&mut stream, &url, HEAD_LIMIT).expect_err("ftp fails closed");
        assert!(matches!(error, WsTransportError::UnsupportedScheme(_)));
        assert!(stream.outgoing.is_empty(), "no I/O on a rejected scheme");
    }

    // -- the pump -------------------------------------------------------------

    #[test]
    fn should_pump_a_text_message_from_the_socket() {
        let mut stream = MockStream::new();
        stream.push_server_bytes(&encode_frame(WsOpcode::Text, b"Hello", None).unwrap());
        let mut connection = WsConnection::new();
        let mut seed = Vec::new();
        let (events, closed) = pump_on(&mut stream, &mut connection, &mut seed).unwrap();
        assert_eq!(
            events,
            vec![WsEvent::Message(WsMessage::Text("Hello".to_string()))]
        );
        assert!(!closed);
        assert!(stream.outgoing.is_empty());
    }

    #[test]
    fn should_write_outgoing_frames_masked() {
        let mut stream = MockStream::new();
        let mut connection = WsConnection::new();
        let mut seed = Vec::new();
        connection.send_text("Hi").unwrap();
        let (events, _) = pump_on(&mut stream, &mut connection, &mut seed).unwrap();
        assert!(events.is_empty());
        // The wire frame: masked (the client→server shape — RFC 6455 §5.3),
        // payload "Hi".
        let (frame, consumed) = decode_frame(&stream.outgoing).unwrap();
        assert_eq!(consumed, stream.outgoing.len());
        assert!(frame.masked, "the client masks (RFC 6455 §5.3)");
        assert_eq!(frame.opcode, WsOpcode::Text);
        assert_eq!(frame.payload, b"Hi");
    }

    #[test]
    fn should_use_a_fresh_mask_key_per_frame() {
        let mut stream = MockStream::new();
        let mut connection = WsConnection::new();
        let mut seed = Vec::new();
        connection.send_text("a").unwrap();
        connection.send_text("b").unwrap();
        pump_on(&mut stream, &mut connection, &mut seed).unwrap();
        // Two 7-byte frames (2 header + 4 mask key + 1 payload) in one pass —
        // the raw mask-key bytes (positions 2..6 of each frame) differ (the
        // RFC 6455 §5.3 randomness; a 32-bit collision is not a realistic
        // test flake).
        let outgoing = &stream.outgoing;
        assert_eq!(outgoing.len(), 14);
        assert_ne!(&outgoing[2..6], &outgoing[9..13], "the mask keys differ");
        let (first, first_len) = decode_frame(outgoing).unwrap();
        let (second, _) = decode_frame(&outgoing[first_len..]).unwrap();
        assert!(first.masked && second.masked);
        assert_eq!(first.payload, b"a");
        assert_eq!(second.payload, b"b");
    }

    #[test]
    fn should_auto_reply_to_a_ping_over_the_wire() {
        let mut stream = MockStream::new();
        stream.push_server_bytes(&encode_frame(WsOpcode::Ping, b"pb", None).unwrap());
        let mut connection = WsConnection::new();
        let mut seed = Vec::new();
        let (events, _) = pump_on(&mut stream, &mut connection, &mut seed).unwrap();
        assert!(events.is_empty());
        let (frame, _) = decode_frame(&stream.outgoing).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Pong);
        assert!(frame.masked);
        assert_eq!(frame.payload, b"pb");
    }

    #[test]
    fn should_complete_the_close_handshake_and_signal_the_socket_close() {
        let mut stream = MockStream::new();
        stream.push_server_bytes(&encode_frame(WsOpcode::Close, b"", None).unwrap());
        let mut connection = WsConnection::new();
        let mut seed = Vec::new();
        let (events, closed) = pump_on(&mut stream, &mut connection, &mut seed).unwrap();
        assert_eq!(events, vec![WsEvent::Closed(None)]);
        assert!(closed, "the socket closes on the Closed state");
        // The echo rides (masked).
        let (frame, _) = decode_frame(&stream.outgoing).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Close);
        assert!(frame.masked);
    }

    #[test]
    fn should_ride_the_send_close_and_finish_on_the_peer_close() {
        let mut stream = MockStream::new();
        let mut connection = WsConnection::new();
        let mut seed = Vec::new();
        connection.send_close(1000, "").unwrap();
        let (_, closed) = pump_on(&mut stream, &mut connection, &mut seed).unwrap();
        assert!(!closed, "Closing — the peer's close pending");
        let (frame, _) = decode_frame(&stream.outgoing).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Close);
        assert!(frame.masked);
        // The peer responds with its close — the handshake completes.
        stream.push_server_bytes(
            &encode_frame(WsOpcode::Close, &build_close_payload(1000, ""), None).unwrap(),
        );
        let (events, closed) = pump_on(&mut stream, &mut connection, &mut seed).unwrap();
        assert_eq!(events, vec![WsEvent::Closed(Some((1000, String::new())))]);
        assert!(closed);
    }

    #[test]
    fn should_feed_the_seed_bytes_on_the_first_pump() {
        let mut stream = MockStream::new();
        let mut connection = WsConnection::new();
        let mut seed = encode_frame(WsOpcode::Text, b"seeded", None).unwrap();
        let (events, _) = pump_on(&mut stream, &mut connection, &mut seed).unwrap();
        assert!(seed.is_empty(), "the seed drains");
        assert_eq!(
            events,
            vec![WsEvent::Message(WsMessage::Text("seeded".to_string()))]
        );
    }

    #[test]
    fn should_fail_closed_on_an_abnormal_closure() {
        // The peer closes the TCP connection without a close handshake.
        let mut stream = MockStream::new();
        stream.set_eof();
        let mut connection = WsConnection::new();
        let mut seed = Vec::new();
        let error =
            pump_on(&mut stream, &mut connection, &mut seed).expect_err("abnormal closure fails");
        assert!(matches!(error, WsTransportError::Io(_)));
    }

    #[test]
    fn should_finish_cleanly_when_closed_then_eof() {
        // The close handshake completes; a further pump is inert even with
        // the peer's TCP close pending.
        let mut stream = MockStream::new();
        stream.push_server_bytes(&encode_frame(WsOpcode::Close, b"", None).unwrap());
        let mut connection = WsConnection::new();
        let mut seed = Vec::new();
        let (events, closed) = pump_on(&mut stream, &mut connection, &mut seed).unwrap();
        assert_eq!(events, vec![WsEvent::Closed(None)]);
        assert!(closed);
        stream.set_eof();
        let (events, closed) = pump_on(&mut stream, &mut connection, &mut seed).unwrap();
        assert!(events.is_empty());
        assert!(closed);
    }

    // -- the localhost integration (the D67 test shape) ----------------------

    use std::net::{TcpListener, TcpStream as StdTcpStream};

    /// Spawn a localhost WebSocket server. Each accepted connection: the
    /// handshake is ridden for the test (the 101 response depends on the
    /// generated client key — the server extracts it and answers with the
    /// D97 accept), then `handle` drives the connection; the server thread
    /// ends when `handle` returns `false`. Returns the bound port.
    fn spawn_ws_server(handle: impl Fn(usize, &mut StdTcpStream) -> bool + Send + 'static) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("test server bind");
        let port = listener
            .local_addr()
            .expect("test server local addr")
            .port();
        std::thread::spawn(move || {
            let mut index = 0;
            while let Ok((mut stream, _peer)) = listener.accept() {
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .expect("set read timeout");
                let Some(head) = read_request_head(&mut stream) else {
                    index += 1;
                    continue;
                };
                let Some(key) = extract_client_key_opt(&head) else {
                    index += 1;
                    continue;
                };
                let response = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                    ws_accept_key(&key)
                );
                if stream.write_all(response.as_bytes()).is_err()
                    || stream.flush().is_err()
                    || !handle(index, &mut stream)
                {
                    break;
                }
                index += 1;
            }
        });
        port
    }

    /// Read one request head (up to the blank line) from the stream.
    fn read_request_head(stream: &mut StdTcpStream) -> Option<Vec<u8>> {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while stream.read(&mut byte).map(|n| n > 0).unwrap_or(false) {
            buf.push(byte[0]);
            if buf.ends_with(b"\r\n\r\n") {
                return Some(buf);
            }
        }
        None
    }

    /// The client key from a request head, or `None`.
    fn extract_client_key_opt(request: &[u8]) -> Option<String> {
        let text = String::from_utf8_lossy(request);
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("Sec-WebSocket-Key: ") {
                return Some(value.trim().to_string());
            }
        }
        None
    }

    /// Read one WebSocket frame from the stream (the test-server side).
    fn read_ws_frame(stream: &mut StdTcpStream) -> Option<WsFrame> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 256];
        loop {
            match decode_frame(&buf) {
                Ok((frame, _)) => return Some(frame),
                Err(WsError::Incomplete) => {}
                Err(_) => return None,
            }
            match stream.read(&mut chunk) {
                Ok(0) => return None,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => return None,
            }
        }
    }

    /// Pump until the predicate holds or the deadline passes (the test-side
    /// wait shape — the localhost timing needs a bounded wait, not a sleep
    /// guess).
    fn pump_until(
        socket: &mut LiveWebSocket,
        predicate: impl Fn(&[WsEvent]) -> bool,
    ) -> Vec<WsEvent> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let events = socket
                .pump()
                .expect("pump fails only on protocol/I/O failure");
            if predicate(&events) {
                return events;
            }
            if Instant::now() > deadline {
                panic!("pump deadline passed without the predicate");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn empty_connector() -> SocketConnector {
        SocketConnector::new(rustls::RootCertStore::empty())
    }

    #[test]
    fn should_connect_and_exchange_over_ws() {
        let port = spawn_ws_server(|_index, stream| {
            // Server → client: a text frame.
            let frame = encode_frame(WsOpcode::Text, b"Hello", None).unwrap();
            stream.write_all(&frame).ok();
            stream.flush().ok();
            // Client → server: the masked reply.
            let frame = read_ws_frame(stream).expect("the client's frame");
            assert!(frame.masked, "the client masks (RFC 6455 §5.3)");
            assert_eq!(frame.opcode, WsOpcode::Text);
            assert_eq!(frame.payload, b"Hi");
            // Server → client: the close.
            let close =
                encode_frame(WsOpcode::Close, &build_close_payload(1000, "bye"), None).unwrap();
            stream.write_all(&close).ok();
            stream.flush().ok();
            // The client's echo close rides (the D98 echo).
            let echo = read_ws_frame(stream).expect("the client's close echo");
            assert_eq!(echo.opcode, WsOpcode::Close);
            assert!(echo.masked);
            false
        });
        let url = Url::parse(&format!("ws://127.0.0.1:{port}/chat")).unwrap();
        let mut socket = LiveWebSocket::connect(&empty_connector(), &url).unwrap();
        // The server's text frame.
        let events = pump_until(&mut socket, |events| {
            events
                .iter()
                .any(|e| matches!(e, WsEvent::Message(WsMessage::Text(_))))
        });
        assert!(events.iter().any(|e| matches!(
            e,
            WsEvent::Message(WsMessage::Text(text)) if text == "Hello"
        )));
        // The client's reply.
        socket.send_text("Hi").unwrap();
        socket.pump().unwrap();
        // The server's close — the handshake completes + the echo rides.
        let events = pump_until(&mut socket, |events| {
            events.iter().any(|e| matches!(e, WsEvent::Closed(_)))
        });
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            WsEvent::Closed(Some((1000, reason))) if reason == "bye"
        ));
        assert_eq!(socket.state(), WsConnectionState::Closed);
        assert!(socket.is_closed());
        // A done session pumps inertly + its sends fail closed.
        assert!(socket.pump().unwrap().is_empty());
        assert!(socket.send_text("late").is_err());
    }

    #[test]
    fn should_fail_closed_on_a_non_ws_scheme_at_connect() {
        // No server is contacted: the scheme gate precedes any resolution.
        let url = Url::parse("ftp://example.com/").unwrap();
        let error = LiveWebSocket::connect(&empty_connector(), &url).expect_err("ftp fails closed");
        assert!(matches!(error, WsTransportError::UnsupportedScheme(_)));
    }

    #[test]
    fn should_close_the_socket_on_an_abnormal_peer_closure() {
        // The server completes the handshake then drops the TCP connection
        // without a close handshake — the pump fails, the session dies.
        let port = spawn_ws_server(|_index, _stream| false);
        let url = Url::parse(&format!("ws://127.0.0.1:{port}/")).unwrap();
        let mut socket = LiveWebSocket::connect(&empty_connector(), &url).unwrap();
        // Pump until the abnormal-closure error surfaces (the server's FIN
        // needs to arrive — the bounded wait shape).
        let deadline = Instant::now() + Duration::from_secs(5);
        let error = loop {
            match socket.pump() {
                Err(error) => break error,
                Ok(_) => {
                    if Instant::now() > deadline {
                        panic!("the abnormal closure never surfaced");
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        };
        assert!(matches!(error, WsTransportError::Io(_)));
        assert!(socket.is_closed());
        assert!(socket.pump().unwrap().is_empty());
    }

    // -- the wss integration (the TLS twin) ----------------------------------

    /// A self-signed CA plus a `localhost` leaf it signed (test-only key
    /// material, regenerated per call — never committed; the D67 test-cert
    /// shape, duplicated here to keep the socket tests untouched).
    struct WsTestCert {
        ca_der: Vec<u8>,
        leaf_der: Vec<u8>,
        leaf_key_der: Vec<u8>,
    }

    fn ws_test_cert() -> WsTestCert {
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
        WsTestCert {
            ca_der: ca_cert.der().to_vec(),
            leaf_der: leaf.der().to_vec(),
            leaf_key_der: leaf_key.serialize_der(),
        }
    }

    /// The ring `CryptoProvider` (the D67 lean-tree shape — the same
    /// deprecated-but-scoped allow as socket.rs).
    #[allow(deprecated)]
    fn ws_ring_provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
        std::sync::Arc::new(rustls::crypto::ring::default_provider())
    }

    /// A `ResolvesServerCert` that always answers with one certificate (the
    /// socket.rs test shape).
    #[derive(Debug)]
    struct FixedWsCert(std::sync::Arc<rustls::sign::CertifiedKey>);

    impl rustls::server::ResolvesServerCert for FixedWsCert {
        fn resolve(
            &self,
            _client_hello: rustls::server::ClientHello<'_>,
        ) -> Option<std::sync::Arc<rustls::sign::CertifiedKey>> {
            Some(std::sync::Arc::clone(&self.0))
        }
    }

    /// Spawn a localhost TLS WebSocket server: the handshake is ridden for
    /// the test, then the server sends one unmasked text frame and holds
    /// the connection (draining until the client drops — a FIN in the same
    /// pump as the frame would race the message delivery).
    fn spawn_tls_ws_server(text: Vec<u8>, cert: WsTestCert) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("tls server bind");
        let port = listener.local_addr().expect("tls server local addr").port();
        std::thread::spawn(move || {
            let Ok((mut tcp, _peer)) = listener.accept() else {
                return;
            };
            tcp.set_read_timeout(Some(Duration::from_secs(5))).ok();
            let certified = rustls::sign::CertifiedKey::from_der(
                vec![rustls::pki_types::CertificateDer::from(cert.leaf_der)],
                rustls::pki_types::PrivateKeyDer::try_from(cert.leaf_key_der)
                    .expect("private key DER"),
                &ws_ring_provider(),
            )
            .expect("certified key");
            let config = rustls::server::ServerConfig::builder_with_provider(ws_ring_provider())
                .with_safe_default_protocol_versions()
                .expect("server protocol versions")
                .with_no_client_auth()
                .with_cert_resolver(std::sync::Arc::new(FixedWsCert(std::sync::Arc::new(
                    certified,
                ))));
            let mut conn = rustls::server::ServerConnection::new(std::sync::Arc::new(config))
                .expect("server connection");
            let mut stream = rustls::Stream::new(&mut conn, &mut tcp);
            // Read the request head.
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while stream.read(&mut byte).map(|n| n > 0).unwrap_or(false) {
                head.push(byte[0]);
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let Some(key) = extract_client_key_opt(&head) else {
                return;
            };
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                ws_accept_key(&key)
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(&text);
            let _ = stream.flush();
            // Hold the connection: drain until the client drops (the test
            // ends with the client's socket — the FIN ends the drain).
            let mut sink = [0u8; 64];
            while stream.read(&mut sink).map(|n| n > 0).unwrap_or(false) {}
        });
        port
    }

    #[test]
    fn should_connect_over_wss_with_a_trusted_root() {
        let cert = ws_test_cert();
        let mut roots = rustls::RootCertStore::empty();
        let (added, _ignored) =
            roots.add_parsable_certificates([rustls::pki_types::CertificateDer::from(
                cert.ca_der.clone(),
            )]);
        assert_eq!(added, 1);
        let frame = encode_frame(WsOpcode::Text, b"over-tls", None).unwrap();
        let port = spawn_tls_ws_server(frame, cert);
        let url = Url::parse(&format!("wss://localhost:{port}/")).unwrap();
        let connector = SocketConnector::new(roots)
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(5));
        let mut socket = LiveWebSocket::connect(&connector, &url).unwrap();
        let events = pump_until(&mut socket, |events| {
            events
                .iter()
                .any(|e| matches!(e, WsEvent::Message(WsMessage::Text(_))))
        });
        assert!(events.iter().any(|e| matches!(
            e,
            WsEvent::Message(WsMessage::Text(text)) if text == "over-tls"
        )));
    }
}
