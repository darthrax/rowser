//! HTTP client stack: HTTP/1.1, HTTP/2, TLS, cache, cookies, redirects, compression.
//!
//! This crate landed in two slices: the **policy core** (leg 57, D65) — the
//! pure, hermetic primitives every transport module rides on — and the
//! **transport v0** (leg 58, D66) — the HTTP/1.1 wire codec, the
//! connector seam, the redirect policy, and the cookie integration. The
//! hyper/rustls connector itself (docs/decisions.md D11, Tier A) rides the
//! seam in a later leg.
//!
//! # Crate layout
//!
//! - [`url`]: the URL model — parse, relative-reference resolution,
//!   serialization (WHATWG-inspired subset).
//! - [`cookies`]: the cookie policy — `Set-Cookie` parsing and the jar
//!   (RFC 6265-inspired subset): domain/path matching, expiry, the secure
//!   policy, and `Cookie`-header serialization.
//! - [`message`]: the HTTP message model — methods, requests, responses,
//!   and the net error taxonomy.
//! - [`http1`]: the HTTP/1.1 wire codec — request serialization,
//!   response-head parsing, and body framing (Content-Length, chunked,
//!   read-until-close).
//! - [`client`]: the transport client — the [`Connector`] seam, the
//!   redirect policy, and the cookie-jar integration.
//!
//! The transport landed at leg 58 (D66) as a **pure, offline core**: the
//! v0 [`Connector`] is synchronous and connector-independent, so the codec,
//! redirect policy, and cookie integration are fully unit-testable with no
//! sockets or TLS (plan §2 crate table: "A (hyper/rustls) + our policy").
//!
//! Deliberate v0 limits (refinements, not gaps): no TLS/HTTP2 yet (the
//! policy core is connector-independent), host-only vs domain cookies ride
//! the set-time origin host, `SameSite` is stored but not enforced, and the
//! `Expires` parser covers the RFC 1123 subset. See docs/decisions.md D65
//! (policy core) and D66 (transport) for the full recorded-refinement lists.
//!
//! See docs/from-scratch-plan.md §2 (crate table) and §4 (Phase 3).

mod client;
mod cookies;
mod http1;
mod message;
mod url;

pub use client::{Client, Connector};
pub use cookies::{Cookie, CookieError, CookieJar, SameSite, parse_set_cookie};
pub use http1::{ResponseHead, decode_chunked, frame_body, parse_response_head, serialize_request};
pub use message::{Method, NetError, Request, Response};
pub use url::{Url, UrlError};
