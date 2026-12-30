//! HTTP client stack: HTTP/1.1, HTTP/2, TLS, cache, cookies, redirects, compression.
//!
//! v0 slice (leg 57, D65): the **policy core** — the pure, hermetic primitives
//! every later transport module (hyper/rustls per docs/decisions.md D11, Tier A)
//! rides on. URL parsing/resolution/serialization and the cookie-jar policy are
//! engine-adjacent policy, so they are our code (plan §2 crate table: "A
//! (hyper/rustls) + our policy").
//!
//! # Crate layout
//!
//! - [`url`]: the URL model — parse, relative-reference resolution,
//!   serialization (WHATWG-inspired subset).
//! - [`cookies`]: the cookie policy — `Set-Cookie` parsing and the jar
//!   (RFC 6265-inspired subset): domain/path matching, expiry, the secure
//!   policy, and `Cookie`-header serialization.
//!
//! Deliberate v0 limits (refinements, not gaps): no transport yet (the stack
//! is policy-only — no sockets, no TLS), host-only vs domain cookies ride the
//! set-time origin host, `SameSite` is stored but not enforced, and the
//! `Expires` parser covers the RFC 1123 subset. See docs/decisions.md D65 for
//! the full recorded-refinement list.
//!
//! See docs/from-scratch-plan.md §2 (crate table) and §4 (Phase 3).

mod cookies;
mod url;

pub use cookies::{Cookie, CookieError, CookieJar, SameSite, parse_set_cookie};
pub use url::{Url, UrlError};
