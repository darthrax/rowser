//! WebSocket opening handshake: the RFC 6455 §1.3 exchange layer (leg 89, D97).
//!
//! The handshake is the second layer of the WebSocket workstream (the frame
//! codec landed at leg 88, D96 — [`crate::websocket`]). Like that layer it is
//! **pure**: byte/string transforms with no sockets, no clocks, and no
//! connector — the D66 http1 posture. The client side is what a browser
//! needs: the `Sec-WebSocket-Key` nonce gate + the request build, and the
//! `101 Switching Protocols` response validation (status, `Upgrade`,
//! `Connection`, and the `Sec-WebSocket-Accept` proof). The live connection
//! transport (the socket staying open across ticks) landed at leg 91 (D99 —
//! [`crate::ws_transport`]), which rides this layer's pieces over the D67
//! connector.
//!
//! The SHA-1 and base64 primitives are **from-scratch** (the D97 source
//! decision): both are small, fully specified (FIPS 180-4, RFC 4648), and
//! pinned to probe-measured vectors; SHA-1 rides only the legacy handshake
//! accept computation, never a security decision.

use crate::http1::ResponseHead;
use crate::message::Request;
use crate::url::Url;

/// The RFC 6455 §1.3 magic GUID — the handshake's nonce-mixing constant.
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Why a WebSocket handshake could not be built or validated (fail-closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsHandshakeError {
    /// The client key is not a canonical base64-encoded 16-byte nonce
    /// (RFC 6455 §1.3 / §5.2 — the value is carried for reporting).
    InvalidKey(String),
    /// The response status was not `101 Switching Protocols` (the status is
    /// carried for reporting).
    NotAnUpgrade(u16),
    /// The response carried no `Upgrade` header.
    MissingUpgradeHeader,
    /// The `Upgrade` header value was not an ASCII case-insensitive match
    /// for `websocket` (the value is carried for reporting).
    InvalidUpgradeHeader(String),
    /// The response carried no `Connection` header.
    MissingConnectionHeader,
    /// The `Connection` header did not carry the `upgrade` token (a
    /// comma-separated list is allowed — RFC 6455 §4.1; the value is carried
    /// for reporting).
    InvalidConnectionHeader(String),
    /// The response carried no `Sec-WebSocket-Accept` header.
    MissingAcceptHeader,
    /// The `Sec-WebSocket-Accept` value did not match the expected proof
    /// (the received value is carried for reporting).
    AcceptMismatch(String),
}

impl std::fmt::Display for WsHandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WsHandshakeError::InvalidKey(key) => {
                write!(f, "invalid WebSocket client key: {key:?}")
            }
            WsHandshakeError::NotAnUpgrade(status) => {
                write!(f, "WebSocket handshake expected 101, got status {status}")
            }
            WsHandshakeError::MissingUpgradeHeader => {
                f.write_str("WebSocket handshake response has no Upgrade header")
            }
            WsHandshakeError::InvalidUpgradeHeader(value) => {
                write!(f, "WebSocket Upgrade header is not 'websocket': {value:?}")
            }
            WsHandshakeError::MissingConnectionHeader => {
                f.write_str("WebSocket handshake response has no Connection header")
            }
            WsHandshakeError::InvalidConnectionHeader(value) => {
                write!(
                    f,
                    "WebSocket Connection header carries no 'upgrade' token: {value:?}"
                )
            }
            WsHandshakeError::MissingAcceptHeader => {
                f.write_str("WebSocket handshake response has no Sec-WebSocket-Accept header")
            }
            WsHandshakeError::AcceptMismatch(value) => {
                write!(f, "WebSocket Sec-WebSocket-Accept mismatch: {value:?}")
            }
        }
    }
}

impl std::error::Error for WsHandshakeError {}

/// Compute the `Sec-WebSocket-Accept` value for a client key (RFC 6455
/// §1.3): base64 of the SHA-1 digest of the key concatenated with the
/// handshake GUID.
///
/// The computation is total — the key-shape gate rides the request builder
/// ([`build_handshake_request`]), not this function.
///
/// ```
/// use rowser_net::ws_accept_key;
///
/// // The RFC 6455 §1.3 example vector.
/// assert_eq!(
///     ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
///     "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
/// );
/// ```
pub fn ws_accept_key(client_key: &str) -> String {
    let mut material = Vec::with_capacity(client_key.len() + WS_GUID.len());
    material.extend_from_slice(client_key.as_bytes());
    material.extend_from_slice(WS_GUID.as_bytes());
    base64_encode(&sha1(&material))
}

/// Build the client's opening-handshake request for a URL (RFC 6455 §4.1).
///
/// The key must be a canonical base64-encoded 16-byte nonce (24 characters,
/// `==` padding, canonical tail) — anything else is
/// [`WsHandshakeError::InvalidKey`]. The request rides the D66 `Request` +
/// [`crate::serialize_request`] wire model (one wire model — the D96
/// posture): `GET` with `Upgrade: websocket`, `Connection: Upgrade`,
/// `Sec-WebSocket-Key`, and `Sec-WebSocket-Version: 13`; the `Host` header
/// is derived by the serializer.
///
/// ```
/// use rowser_net::{Url, build_handshake_request, serialize_request};
///
/// let url = Url::parse("http://example.com/chat").unwrap();
/// let request = build_handshake_request(&url, "dGhlIHNhbXBsZSBub25jZQ==").unwrap();
/// let bytes = serialize_request(&request).unwrap();
/// assert!(bytes.starts_with(b"GET /chat HTTP/1.1\r\nUpgrade: websocket\r\n"));
/// ```
pub fn build_handshake_request(url: &Url, client_key: &str) -> Result<Request, WsHandshakeError> {
    if !is_canonical_nonce(client_key) {
        return Err(WsHandshakeError::InvalidKey(client_key.to_string()));
    }
    let mut request = Request::get(url.clone());
    request.set_header("Upgrade", "websocket");
    request.set_header("Connection", "Upgrade");
    request.set_header("Sec-WebSocket-Key", client_key);
    request.set_header("Sec-WebSocket-Version", "13");
    Ok(request)
}

/// Validate a server's opening-handshake response head against the client
/// key (RFC 6455 §4.1 / §1.3).
///
/// The checks, in order: status `101`; an `Upgrade` header that is an ASCII
/// case-insensitive match for `websocket`; a `Connection` header carrying the
/// `upgrade` token (a comma-separated list is allowed); and a
/// `Sec-WebSocket-Accept` value equal to [`ws_accept_key`] of the key. Header
/// lookup is first-match ASCII case-insensitive (the D89/D90 posture);
/// duplicates take the first (recorded).
///
/// ```
/// use rowser_net::{parse_response_head, validate_handshake_response};
///
/// let head = parse_response_head(
///     b"HTTP/1.1 101 Switching Protocols\r\n\
///       Upgrade: websocket\r\n\
///       Connection: Upgrade\r\n\
///       Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
/// )
/// .unwrap()
/// .0;
/// assert_eq!(
///     validate_handshake_response(&head, "dGhlIHNhbXBsZSBub25jZQ=="),
///     Ok(())
/// );
/// ```
pub fn validate_handshake_response(
    head: &ResponseHead,
    client_key: &str,
) -> Result<(), WsHandshakeError> {
    if head.status != 101 {
        return Err(WsHandshakeError::NotAnUpgrade(head.status));
    }
    let Some(upgrade) = head_header(head, "upgrade") else {
        return Err(WsHandshakeError::MissingUpgradeHeader);
    };
    if !upgrade.eq_ignore_ascii_case("websocket") {
        return Err(WsHandshakeError::InvalidUpgradeHeader(upgrade.to_string()));
    }
    let Some(connection) = head_header(head, "connection") else {
        return Err(WsHandshakeError::MissingConnectionHeader);
    };
    if !connection
        .split(',')
        .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
    {
        return Err(WsHandshakeError::InvalidConnectionHeader(
            connection.to_string(),
        ));
    }
    let Some(accept) = head_header(head, "sec-websocket-accept") else {
        return Err(WsHandshakeError::MissingAcceptHeader);
    };
    if accept != ws_accept_key(client_key) {
        return Err(WsHandshakeError::AcceptMismatch(accept.to_string()));
    }
    Ok(())
}

/// First-match ASCII case-insensitive header lookup over a response head
/// (the D89/D90 posture — duplicates take the first).
fn head_header<'a>(head: &'a ResponseHead, name: &str) -> Option<&'a str> {
    head.headers
        .iter()
        .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// The base64 alphabet (RFC 4648 §4) — shared by the encoder and the nonce
/// gate.
const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// The base64 alphabet index of a byte, or `None` when it is not in the
/// alphabet.
fn b64_value(byte: u8) -> Option<usize> {
    B64_ALPHABET
        .iter()
        .position(|&alphabet_byte| alphabet_byte == byte)
}

/// SHA-1 (FIPS 180-4) — from-scratch, for the handshake accept computation.
///
/// The digest is only ever consumed by [`ws_accept_key`] (the RFC 6455
/// handshake proof); SHA-1 rides no security decision in this engine.
fn sha1(data: &[u8]) -> [u8; 20] {
    // The FIPS 180-4 initial hash value.
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    // Padding: a 0x80 byte, zeros up to 56 (mod 64), then the message's
    // 64-bit big-endian bit length.
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = Vec::with_capacity(data.len() + 72);
    message.extend_from_slice(data);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    // One pass per 64-byte block: the 80 rounds of the Merkle-Damgard
    // construction.
    for block in message.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in w.iter_mut().enumerate().take(16) {
            *word = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Standard base64 (RFC 4648 §4) with `=` padding — from-scratch.
/// Workspace-visible: the live-connection transport's client-key
/// generation rides the one alphabet (D99), and the control plane's
/// screenshot capture rides it as the wire shape (leg 173 — D181 —
/// the single-source shape; a second encoder never rides).
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let group = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(B64_ALPHABET[(group >> 18) as usize]));
        out.push(char::from(B64_ALPHABET[((group >> 12) & 0x3f) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(B64_ALPHABET[((group >> 6) & 0x3f) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(B64_ALPHABET[(group & 0x3f) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

/// Is `key` a canonical base64-encoded 16-byte nonce (RFC 6455 §1.3 / §5.2):
/// 24 characters of the base64 alphabet with `==` padding, and a canonical
/// tail — the 16th byte's low 2 bits ride the first tail char's top 2 bits,
/// so the second tail char's 6-bit value's low 4 bits must be zero (RFC
/// 4648 §3.5 canonicalness).
fn is_canonical_nonce(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.len() != 24 || bytes[22] != b'=' || bytes[23] != b'=' {
        return false;
    }
    if !bytes[..22].iter().all(|&byte| b64_value(byte).is_some()) {
        return false;
    }
    b64_value(bytes[21]).is_some_and(|value| value & 0x0f == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Url, parse_response_head, serialize_request};

    /// The RFC 6455 §1.3 example key (decodes to "the sample nonce" — 16
    /// bytes, 24 characters; probe-verified, D39).
    const RFC_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
    /// The RFC 6455 §1.3 example accept value (probe-verified against the
    /// GUID-concatenation digest — the D96 pointer's vector).
    const RFC_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";

    /// Hex-encode a digest for vector comparison.
    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Parse a response head from wire bytes (the composition the transport
    /// leg rides — the handshake validator takes the parsed head).
    fn head_from(bytes: &[u8]) -> ResponseHead {
        parse_response_head(bytes).unwrap().0
    }

    // -- sha1 (the private primitive, driven directly) ----------------------

    #[test]
    fn should_hash_the_empty_input() {
        // FIPS 180-4 probe-verified vector.
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    }

    #[test]
    fn should_hash_abc() {
        assert_eq!(
            hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }

    #[test]
    fn should_hash_the_fips_fifty_six_character_vector() {
        assert_eq!(
            hex(&sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn should_hash_the_padding_boundaries() {
        // 55 bytes: the 0x80 + length fit in one block; 56 bytes force a
        // second padding block (the FIPS 180-4 padding rule, probe-verified).
        assert_eq!(
            hex(&sha1(&[b'a'; 55])),
            "c1c8bbdc22796e28c0e15163d20899b65621d65a"
        );
        assert_eq!(
            hex(&sha1(&[b'a'; 56])),
            "c2db330f6083854c99d4b5bfb6e8f29f201be699"
        );
    }

    #[test]
    fn should_hash_a_multi_block_message() {
        assert_eq!(
            hex(&sha1(&[b'a'; 200])),
            "e61cfffe0d9195a525fc6cf06ca2d77119c24a40"
        );
    }

    // -- base64_encode (the private primitive) ------------------------------

    #[test]
    fn should_encode_the_rfc_4648_vectors() {
        // RFC 4648 §10 test vectors (probe-verified).
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    // -- ws_accept_key -------------------------------------------------------

    #[test]
    fn should_compute_the_rfc_6455_accept_key() {
        assert_eq!(ws_accept_key(RFC_KEY), RFC_ACCEPT);
    }

    #[test]
    fn should_compute_the_accept_key_for_a_zero_nonce() {
        // A second, independent vector (16 zero bytes — probe-verified).
        assert_eq!(
            ws_accept_key("AAAAAAAAAAAAAAAAAAAAAA=="),
            "ICX+Yqv66kxgM0FcWaLWlFLwTAI="
        );
    }

    // -- build_handshake_request ---------------------------------------------

    #[test]
    fn should_build_the_handshake_request_with_the_protocol_headers() {
        let url = Url::parse("http://example.com/chat").unwrap();
        let request = build_handshake_request(&url, RFC_KEY).unwrap();
        // The exact wire bytes: the caller's headers in insertion order, then
        // the derived Host (the serialize_request posture — recorded).
        let bytes = serialize_request(&request).unwrap();
        assert_eq!(
            bytes,
            b"GET /chat HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nHost: example.com\r\n\r\n"
        );
    }

    #[test]
    fn should_reject_a_non_canonical_client_key() {
        let url = Url::parse("http://example.com/chat").unwrap();
        let valid = "AAAAAAAAAAAAAAAAAAAAAA==";
        assert!(build_handshake_request(&url, valid).is_ok());

        // A character outside the base64 alphabet.
        let mut wrong_char = valid.to_string();
        wrong_char.replace_range(5..6, "*");
        assert_eq!(
            build_handshake_request(&url, &wrong_char),
            Err(WsHandshakeError::InvalidKey(wrong_char.clone()))
        );

        // A non-canonical tail (the second tail char's low 4 bits set).
        let mut wrong_tail = valid.to_string();
        wrong_tail.replace_range(21..22, "B");
        assert_eq!(
            build_handshake_request(&url, &wrong_tail),
            Err(WsHandshakeError::InvalidKey(wrong_tail.clone()))
        );

        // Wrong length (23 / 25 characters) and the empty key.
        assert_eq!(
            build_handshake_request(&url, &valid[..23]),
            Err(WsHandshakeError::InvalidKey(valid[..23].to_string()))
        );
        assert_eq!(
            build_handshake_request(&url, &format!("{valid}A")),
            Err(WsHandshakeError::InvalidKey(format!("{valid}A")))
        );
        assert_eq!(
            build_handshake_request(&url, ""),
            Err(WsHandshakeError::InvalidKey(String::new()))
        );
    }

    // -- validate_handshake_response -----------------------------------------

    #[test]
    fn should_accept_the_rfc_6455_upgrade_response() {
        let head = head_from(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
        );
        assert_eq!(validate_handshake_response(&head, RFC_KEY), Ok(()));
    }

    #[test]
    fn should_accept_header_names_and_upgrade_value_case_insensitively() {
        // The Connection list shape ("keep-alive, upgrade") rides too.
        let head = head_from(
            b"HTTP/1.1 101 Switching Protocols\r\nupgrade: WebSocket\r\nCONNECTION: keep-alive, upgrade\r\nsec-websocket-accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
        );
        assert_eq!(validate_handshake_response(&head, RFC_KEY), Ok(()));
    }

    #[test]
    fn should_reject_a_non_101_status() {
        for status in [200u16, 301, 400, 426] {
            let head = head_from(
                format!(
                    "HTTP/1.1 {status} No\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {RFC_ACCEPT}\r\n\r\n"
                )
                .as_bytes(),
            );
            assert_eq!(
                validate_handshake_response(&head, RFC_KEY),
                Err(WsHandshakeError::NotAnUpgrade(status))
            );
        }
    }

    #[test]
    fn should_reject_a_missing_upgrade_header() {
        let head = head_from(
            b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
        );
        assert_eq!(
            validate_handshake_response(&head, RFC_KEY),
            Err(WsHandshakeError::MissingUpgradeHeader)
        );
    }

    #[test]
    fn should_reject_a_wrong_upgrade_value() {
        let head = head_from(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: http/2.0\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
        );
        assert_eq!(
            validate_handshake_response(&head, RFC_KEY),
            Err(WsHandshakeError::InvalidUpgradeHeader(
                "http/2.0".to_string()
            ))
        );
    }

    #[test]
    fn should_reject_a_missing_connection_header() {
        let head = head_from(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
        );
        assert_eq!(
            validate_handshake_response(&head, RFC_KEY),
            Err(WsHandshakeError::MissingConnectionHeader)
        );
    }

    #[test]
    fn should_reject_a_connection_header_without_the_upgrade_token() {
        let head = head_from(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: keep-alive\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
        );
        assert_eq!(
            validate_handshake_response(&head, RFC_KEY),
            Err(WsHandshakeError::InvalidConnectionHeader(
                "keep-alive".to_string()
            ))
        );
    }

    #[test]
    fn should_reject_a_missing_accept_header() {
        let head = head_from(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
        );
        assert_eq!(
            validate_handshake_response(&head, RFC_KEY),
            Err(WsHandshakeError::MissingAcceptHeader)
        );
    }

    #[test]
    fn should_reject_a_mismatched_accept_header() {
        // The accept computed for a different key (the zero nonce).
        let head = head_from(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ICX+Yqv66kxgM0FcWaLWlFLwTAI=\r\n\r\n",
        );
        assert_eq!(
            validate_handshake_response(&head, RFC_KEY),
            Err(WsHandshakeError::AcceptMismatch(
                "ICX+Yqv66kxgM0FcWaLWlFLwTAI=".to_string()
            ))
        );
    }

    #[test]
    fn should_take_the_first_accept_header_on_duplicates() {
        // The first-match posture: a wrong first accept fails even when a
        // second header matches.
        let head = head_from(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: wrong\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
        );
        assert_eq!(
            validate_handshake_response(&head, RFC_KEY),
            Err(WsHandshakeError::AcceptMismatch("wrong".to_string()))
        );
    }
}
