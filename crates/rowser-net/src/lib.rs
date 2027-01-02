//! HTTP client stack: HTTP/1.1, HTTP/2, TLS, cache, cookies, redirects, compression.
//!
//! This crate landed in three slices: the **policy core** (leg 57, D65) — the
//! pure, hermetic primitives every transport module rides on — the
//! **transport v0** (leg 58, D66) — the HTTP/1.1 wire codec, the
//! connector seam, the redirect policy, and the cookie integration — and
//! the **socket connector v0** (leg 59, D67) — the real-transport
//! [`SocketConnector`] over the D66 seam: plain TCP for `http:`, rustls
//! TLS for `https:` (docs/decisions.md D11, Tier A). The hyper-based
//! HTTP/2/compression/reuse layer rides the same seam in a later leg. A
//! fourth workstream joined at leg 88 (D96): the **WebSocket frame codec**
//! ([`websocket`]) — the pure RFC 6455 §5.2 frame layer of the plan §1
//! JS-APIs floor's WebSocket item — and at legs 89–91 (D97–D99): the
//! **opening handshake** ([`ws_handshake`]), the **connection state
//! machine** ([`ws_connection`]), and the **live transport**
//! ([`ws_transport`]) — the socket-across-ticks session over the D67
//! connector; the realm-side `WebSocket` global rides later legs.
//!
//! # Crate layout
//!
//! - [`url`]: the URL model — parse, relative-reference resolution,
//!   serialization (WHATWG-inspired subset; the userinfo components ride
//!   the D123 shape — the last-`@` split + the first-`:` split + the
//!   userinfo percent-encode set).
//! - [`cookies`]: the cookie policy — `Set-Cookie` parsing and the jar
//!   (RFC 6265-inspired subset): domain/path matching, expiry, the secure
//!   policy, `Cookie`-header serialization, the SameSite site gate
//!   (leg 77, D85 — [`RequestSite`] + [`same_site`]), the request-host
//!   Domain suffix rule on both storage paths (leg 78, D86 —
//!   [`CookieJar::insert_from_response`] + [`CookieJar::insert_script`]),
//!   and the profile-file persistence (leg 72, D80 — persistent cookies
//!   ride the file across restarts; session cookies stay memory-only).
//! - [`message`]: the HTTP message model — methods, requests, responses,
//!   and the net error taxonomy.
//! - [`http1`]: the HTTP/1.1 wire codec — request serialization,
//!   response-head parsing, and body framing (Content-Length, chunked,
//!   read-until-close).
//! - [`client`]: the transport client — the [`Connector`] seam, the
//!   redirect policy, and the cookie-jar integration.
//! - [`policy`]: the cross-origin policy primitives (leg 73, D81) — the
//!   origin tuple comparison, the mixed-content gate, the simple-request
//!   classification, and the CORS response gate the fetch/XHR drain
//!   rides before and after the wire.
//! - [`csp`]: the Content Security Policy machinery (leg 74, D82) — the
//!   header-value parser, the source-list matcher, and the connect-class
//!   check the fetch/XHR drain rides before the wire.
//! - [`socket`]: the socket connector — [`SocketConnector`], the real
//!   TCP/TLS transport over the seam (D67), plus [`bundled_roots`], the
//!   production trust-anchor set (the roots-source decision, D69).
//! - [`websocket`]: the WebSocket wire codec (leg 88, D96) — the RFC 6455
//!   §5.2 frame layer of the plan §1 JS-APIs floor's WebSocket item:
//!   [`decode_frame`]/[`encode_frame`] (the masked/unmasked frame codec),
//!   [`build_close_payload`]/[`parse_close_payload`] (the close-status
//!   surface).
//! - [`ws_handshake`]: the WebSocket opening handshake (leg 89, D97) — the
//!   RFC 6455 §1.3 exchange layer: [`ws_accept_key`] (the SHA-1+base64
//!   accept proof), [`build_handshake_request`] (the client request over the
//!   D66 wire model), [`validate_handshake_response`] (the 101 upgrade
//!   validation). The live transport rides these pieces.
//! - [`ws_connection`]: the WebSocket connection state machine (leg 90,
//!   D98) — the pure message-level layer: [`WsConnection`] (fragment
//!   reassembly, the ping/pong auto-reply, the close handshake, the
//!   masking-direction gate).
//! - [`ws_transport`]: the live WebSocket transport (leg 91, D99) — the
//!   socket-across-ticks session: [`LiveWebSocket`] composes the codec +
//!   handshake + state machine over the D67 connector (`ws:` → TCP,
//!   `wss:` → TLS), with the from-scratch client-key randomness and
//!   per-frame mask keys.
//!
//! The transport landed at leg 58 (D66) as a **pure, offline core**: the
//! v0 [`Connector`] is synchronous and connector-independent, so the codec,
//! redirect policy, and cookie integration are fully unit-testable with no
//! sockets or TLS (plan §2 crate table: "A (hyper/rustls) + our policy").
//! Leg 59 (D67) added the first real connector over that seam.
//!
//! Deliberate v0 limits (refinements, not gaps): no HTTP2/connection
//! reuse/compression/cache yet (the hyper leg), no TLS session resumption,
//! no post-quantum key exchange (the ring provider; aws-lc-rs recorded),
//! host-only vs domain cookies ride the set-time origin host, the SameSite
//! site rule is the v0 host suffix rule (eTLD+1 recorded — leg 77, D85),
//! and the `Expires` parser covers the RFC 1123 subset. See
//! docs/decisions.md D65 (policy core), D66 (transport),
//! D67 (socket connector), D81 (cross-origin policy), D82 (CSP
//! directive machinery), D85 (SameSite enforcement), D96 (WebSocket
//! frame codec), D97 (WebSocket handshake), and D98 (WebSocket connection
//! state machine) for the full recorded-refinement lists.
//!
//! See docs/from-scratch-plan.md §2 (crate table) and §4 (Phase 3).

mod client;
mod cookies;
mod csp;
mod http1;
mod message;
mod policy;
mod socket;
mod url;
mod websocket;
mod ws_connection;
mod ws_handshake;
mod ws_transport;

pub use client::{Client, Connector};
pub use cookies::{
    Cookie, CookieError, CookieFileError, CookieJar, RequestSite, SameSite, parse_set_cookie,
    same_site,
};
pub use csp::{CspPolicy, CspPolicyError, CspViolation, csp_connect_check};
pub use http1::{ResponseHead, decode_chunked, frame_body, parse_response_head, serialize_request};
pub use message::{Method, NetError, Request, Response};
pub use policy::{
    CorsBlock, cors_response_check, is_mixed_content, is_simple_request, same_origin,
};
pub use socket::{SocketConnector, bundled_roots};
pub use url::{
    Url, UrlError, is_valid_scheme, normalize_host, percent_encode_userinfo_part,
    remove_dot_segments, split_authority,
};
pub use websocket::{
    WsError, WsFrame, WsOpcode, build_close_payload, decode_frame, encode_frame,
    parse_close_payload,
};
pub use ws_connection::{
    MAX_MESSAGE_SIZE, WsConnection, WsConnectionError, WsConnectionState, WsEvent, WsMessage,
    WsOutgoing,
};
pub use ws_handshake::{
    WsHandshakeError, base64_encode, build_handshake_request, validate_handshake_response,
    ws_accept_key,
};
pub use ws_transport::{LiveWebSocket, WsTransportError};
