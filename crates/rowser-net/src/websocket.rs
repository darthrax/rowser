//! WebSocket wire codec: the RFC 6455 §5.2 frame layer (leg 88, D96).
//!
//! The codec is **pure**: it transforms byte slices with no sockets, no
//! clocks, and no connector — the same posture as the [`crate::http1`] wire
//! codec and the D65 policy core. The handshake (the `Sec-WebSocket-Key` /
//! `Sec-WebSocket-Accept` exchange over the HTTP/1.1 upgrade) landed at leg
//! 89 (D97 — [`crate::ws_handshake`]); the connection state machine
//! (fragment reassembly, the ping/pong auto-reply, the close handshake, the
//! masking-direction gate — the [`WsFrame::masked`] bit is its seam) landed
//! at leg 90 (D98 — [`crate::ws_connection`]); the live connection transport
//! landed at leg 91 (D99 — [`crate::ws_transport`]); the realm-side
//! `WebSocket` global rides later legs.

/// A WebSocket frame opcode (RFC 6455 §5.2 §11.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsOpcode {
    /// `0x0` — a continuation frame (part of a fragmented message).
    Continuation = 0x0,
    /// `0x1` — a text frame (UTF-8 payload).
    Text = 0x1,
    /// `0x2` — a binary frame (opaque payload).
    Binary = 0x2,
    /// `0x8` — a close frame.
    Close = 0x8,
    /// `0x9` — a ping frame.
    Ping = 0x9,
    /// `0xa` — a pong frame.
    Pong = 0xa,
}

impl WsOpcode {
    /// The wire opcode value.
    fn as_u8(self) -> u8 {
        self as u8
    }

    /// The opcode from its wire value; reserved/undefined values are `None`
    /// (RFC 6455 §11.8 — opcodes 0x3–0x7 and 0xb–0xf fail closed).
    fn from_u8(value: u8) -> Option<WsOpcode> {
        match value {
            0x0 => Some(WsOpcode::Continuation),
            0x1 => Some(WsOpcode::Text),
            0x2 => Some(WsOpcode::Binary),
            0x8 => Some(WsOpcode::Close),
            0x9 => Some(WsOpcode::Ping),
            0xa => Some(WsOpcode::Pong),
            _ => None,
        }
    }

    /// Is the opcode a control frame (≥ 0x8 — RFC 6455 §5.5)?
    fn is_control(self) -> bool {
        self.as_u8() >= 0x8
    }
}

/// A decoded WebSocket frame (RFC 6455 §5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsFrame {
    /// The FIN bit — set on the last frame of a (possibly fragmented) message.
    pub fin: bool,
    /// The frame opcode.
    pub opcode: WsOpcode,
    /// The (unmasked) payload bytes.
    pub payload: Vec<u8>,
    /// Whether the wire frame carried the mask bit (RFC 6455 §5.3). The
    /// codec decodes masked payloads transparently; the direction gate
    /// (server→client frames MUST NOT be masked — RFC 6455 §5.1) rides the
    /// connection layer, which reads this bit (D98).
    pub masked: bool,
}

/// Why a WebSocket frame could not be decoded or encoded (fail-closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsError {
    /// The buffer ended mid-frame — more bytes are needed.
    Incomplete,
    /// A reserved bit (RSV1–RSV3) was set — no extensions exist in v0.
    ReservedBitsSet(u8),
    /// The opcode is reserved or undefined (RFC 6455 §11.8).
    UnknownOpcode(u8),
    /// A control frame carried FIN = 0 — control frames are never fragmented.
    ControlFrameFragmented,
    /// A control frame used an extended length form or a payload over 125
    /// bytes (the declared length is carried for reporting).
    ControlFrameTooLong(u64),
    /// A text frame's payload was not valid UTF-8.
    InvalidUtf8Text,
    /// The 64-bit payload length carried the reserved most-significant bit.
    PayloadLengthOverflow,
    /// A close-frame payload was malformed (a detail is carried for reporting).
    MalformedClosePayload(String),
}

impl std::fmt::Display for WsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WsError::Incomplete => f.write_str("incomplete WebSocket frame (need more bytes)"),
            WsError::ReservedBitsSet(bits) => {
                write!(f, "WebSocket reserved bits set ({bits:#04x})")
            }
            WsError::UnknownOpcode(opcode) => write!(f, "unknown WebSocket opcode: {opcode}"),
            WsError::ControlFrameFragmented => f.write_str("fragmented WebSocket control frame"),
            WsError::ControlFrameTooLong(len) => write!(
                f,
                "WebSocket control frame payload too long: {len} bytes (limit 125)"
            ),
            WsError::InvalidUtf8Text => {
                f.write_str("WebSocket text frame payload is not valid UTF-8")
            }
            WsError::PayloadLengthOverflow => {
                f.write_str("WebSocket payload length has the reserved most-significant bit set")
            }
            WsError::MalformedClosePayload(detail) => {
                write!(f, "malformed WebSocket close payload: {detail}")
            }
        }
    }
}

impl std::error::Error for WsError {}

/// Decode one WebSocket frame from `buf`.
///
/// Returns the frame and the number of bytes consumed from `buf`. A buffer
/// that ends mid-frame is [`WsError::Incomplete`] (the caller reads more
/// bytes and retries) — never a short read. Masked and unmasked payloads
/// both decode; the direction rule (clients mask, servers do not — RFC
/// 6455 §5.1) is enforced by the connection layer, which reads the
/// [`WsFrame::masked`] bit (D98 — [`crate::ws_connection`]).
///
/// ```
/// use rowser_net::{WsOpcode, decode_frame};
///
/// // The masked "Hello" frame (the RFC 6455 §5.2 shape — probe-verified bytes).
/// let bytes = [0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58];
/// let (frame, consumed) = decode_frame(&bytes).unwrap();
/// assert_eq!(frame.opcode, WsOpcode::Text);
/// assert_eq!(frame.payload, b"Hello");
/// assert_eq!(consumed, bytes.len());
/// ```
pub fn decode_frame(buf: &[u8]) -> Result<(WsFrame, usize), WsError> {
    let Some(&first) = buf.first() else {
        return Err(WsError::Incomplete);
    };
    let fin = first & 0x80 != 0;
    // RSV1–RSV3 must be zero — no extensions exist in v0.
    let reserved = first & 0x70;
    if reserved != 0 {
        return Err(WsError::ReservedBitsSet(reserved));
    }
    let opcode = WsOpcode::from_u8(first & 0x0f).ok_or(WsError::UnknownOpcode(first & 0x0f))?;
    let Some(&second) = buf.get(1) else {
        return Err(WsError::Incomplete);
    };
    let masked = second & 0x80 != 0;
    let mut pos = 2usize;
    let mut length = (second & 0x7f) as u64;
    let mut extended_length = false;
    if length == 126 {
        let Some(bytes) = buf.get(pos..pos + 2) else {
            return Err(WsError::Incomplete);
        };
        length = u16::from_be_bytes([bytes[0], bytes[1]]) as u64;
        extended_length = true;
        pos += 2;
    } else if length == 127 {
        let Some(bytes) = buf.get(pos..pos + 8) else {
            return Err(WsError::Incomplete);
        };
        // The most significant bit of the 64-bit length must be zero.
        if bytes[0] & 0x80 != 0 {
            return Err(WsError::PayloadLengthOverflow);
        }
        length = u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        extended_length = true;
        pos += 8;
    }
    // Control frames (RFC 6455 §5.5): never fragmented, never the extended
    // length forms, payload at most 125 bytes.
    if opcode.is_control() {
        if !fin {
            return Err(WsError::ControlFrameFragmented);
        }
        if extended_length || length > 125 {
            return Err(WsError::ControlFrameTooLong(length));
        }
    }
    let mask_key = if masked {
        let Some(bytes) = buf.get(pos..pos + 4) else {
            return Err(WsError::Incomplete);
        };
        pos += 4;
        Some([bytes[0], bytes[1], bytes[2], bytes[3]])
    } else {
        None
    };
    // The declared length rides past the buffer only when more bytes are
    // needed — never a pre-allocation from the claimed length.
    if length > (buf.len() - pos) as u64 {
        return Err(WsError::Incomplete);
    }
    let mut payload = buf[pos..pos + length as usize].to_vec();
    if let Some(key) = mask_key {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= key[i % 4];
        }
    }
    // Text frames carry UTF-8 (RFC 6455 §5.6 — invalid UTF-8 fails closed).
    // The per-frame gate rides complete (fin) text frames only: a fragmented
    // message's non-final text frame is a message prefix that may end
    // mid-character, and the reassembled-message gate rides the connection
    // layer (D98).
    if opcode == WsOpcode::Text && fin {
        std::str::from_utf8(&payload).map_err(|_| WsError::InvalidUtf8Text)?;
    }
    Ok((
        WsFrame {
            fin,
            opcode,
            payload,
            masked,
        },
        pos + length as usize,
    ))
}

/// Encode one WebSocket frame.
///
/// `mask_key` set masks the payload (the client→server shape — RFC 6455
/// §5.3); `None` leaves it unmasked (the server→client shape). Control
/// frames with a payload over 125 bytes are rejected
/// ([`WsError::ControlFrameTooLong`]) — the encoder never emits a frame the
/// decoder would refuse.
///
/// ```
/// use rowser_net::{WsOpcode, decode_frame, encode_frame};
///
/// // Encode, then decode back — masking is transparent to the decoder.
/// let key = [0x37, 0xfa, 0x21, 0x3d];
/// let encoded = encode_frame(WsOpcode::Text, b"Hello", Some(key)).unwrap();
/// let (frame, _) = decode_frame(&encoded).unwrap();
/// assert_eq!(frame.payload, b"Hello");
/// ```
pub fn encode_frame(
    opcode: WsOpcode,
    payload: &[u8],
    mask_key: Option<[u8; 4]>,
) -> Result<Vec<u8>, WsError> {
    if opcode.is_control() && payload.len() > 125 {
        return Err(WsError::ControlFrameTooLong(payload.len() as u64));
    }
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | opcode.as_u8());
    let mask_bit = u8::from(mask_key.is_some()) << 7;
    let len = payload.len();
    if len < 126 {
        out.push(mask_bit | len as u8);
    } else if len <= u16::MAX as usize {
        out.push(mask_bit | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(mask_bit | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    match mask_key {
        Some(key) => {
            out.extend_from_slice(&key);
            out.extend(
                payload
                    .iter()
                    .enumerate()
                    .map(|(i, byte)| byte ^ key[i % 4]),
            );
        }
        None => out.extend_from_slice(payload),
    }
    Ok(out)
}

/// Build a close-frame payload: the 2-byte big-endian status code plus the
/// UTF-8 reason (empty allowed).
pub fn build_close_payload(code: u16, reason: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + reason.len());
    out.extend_from_slice(&code.to_be_bytes());
    out.extend_from_slice(reason.as_bytes());
    out
}

/// Parse a close-frame payload (RFC 6455 §5.5.1 / §7.1.5).
///
/// An empty payload is `None` — the "No Status Received" (1005) shape is a
/// pseudo-code that never rides the wire. A 1-byte payload or a non-UTF-8
/// reason is [`WsError::MalformedClosePayload`].
pub fn parse_close_payload(payload: &[u8]) -> Result<Option<(u16, String)>, WsError> {
    if payload.is_empty() {
        return Ok(None);
    }
    if payload.len() < 2 {
        return Err(WsError::MalformedClosePayload(format!(
            "close payload is {} byte (need 0 or at least 2)",
            payload.len()
        )));
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    let reason = std::str::from_utf8(&payload[2..]).map_err(|error| {
        WsError::MalformedClosePayload(format!("close reason is not valid UTF-8: {error}"))
    })?;
    Ok(Some((code, reason.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The classic masked-text vector: "Hello" with the key `37 fa 21 3d`
    /// (RFC 6455 §5.2 shape — the bytes are probe-verified, D39).
    const MASKED_HELLO: [u8; 11] = [
        0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
    ];
    const HELLO_KEY: [u8; 4] = [0x37, 0xfa, 0x21, 0x3d];

    #[test]
    fn should_decode_a_masked_text_frame() {
        let (frame, consumed) = decode_frame(&MASKED_HELLO).unwrap();
        assert_eq!(
            frame,
            WsFrame {
                fin: true,
                opcode: WsOpcode::Text,
                payload: b"Hello".to_vec(),
                masked: true,
            }
        );
        assert_eq!(consumed, MASKED_HELLO.len());
    }

    #[test]
    fn should_decode_an_unmasked_text_frame() {
        let bytes = [0x81, 0x05, b'H', b'e', b'l', b'l', b'o'];
        let (frame, consumed) = decode_frame(&bytes).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Text);
        assert_eq!(frame.payload, b"Hello");
        assert!(frame.fin);
        assert_eq!(consumed, bytes.len());
    }

    #[test]
    fn should_decode_a_16_bit_extended_length_frame() {
        let mut bytes = vec![0x82, 126, 0x01, 0x2c]; // binary, 300 bytes
        bytes.resize(4 + 300, b'x');
        let (frame, consumed) = decode_frame(&bytes).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Binary);
        assert_eq!(frame.payload.len(), 300);
        assert!(frame.payload.iter().all(|b| *b == b'x'));
        assert_eq!(consumed, bytes.len());
    }

    #[test]
    fn should_decode_a_64_bit_extended_length_frame() {
        // The 127 form rides even for a tiny payload: 5 bytes of "Hello".
        let mut bytes = vec![0x82, 127];
        bytes.extend_from_slice(&5u64.to_be_bytes());
        bytes.extend_from_slice(b"Hello");
        let (frame, consumed) = decode_frame(&bytes).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Binary);
        assert_eq!(frame.payload, b"Hello");
        assert_eq!(consumed, bytes.len());
    }

    #[test]
    fn should_decode_a_binary_frame() {
        let bytes = [0x82, 0x03, 0xde, 0xad, 0xbe];
        let (frame, _) = decode_frame(&bytes).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Binary);
        assert_eq!(frame.payload, vec![0xde, 0xad, 0xbe]);
    }

    #[test]
    fn should_decode_a_ping_frame_with_a_payload() {
        let bytes = [0x89, 0x03, b'p', b'b', b'x'];
        let (frame, _) = decode_frame(&bytes).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Ping);
        assert_eq!(frame.payload, b"pbx");
    }

    #[test]
    fn should_decode_a_close_frame_with_a_code_and_reason() {
        // 0x88 0x05 + 1000 (0x03e8) + "bye"
        let bytes = [0x88, 0x05, 0x03, 0xe8, b'b', b'y', b'e'];
        let (frame, _) = decode_frame(&bytes).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Close);
        assert_eq!(
            parse_close_payload(&frame.payload).unwrap(),
            Some((1000, "bye".to_string()))
        );
    }

    #[test]
    fn should_decode_an_empty_close_payload_as_no_status() {
        let bytes = [0x88, 0x00];
        let (frame, _) = decode_frame(&bytes).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Close);
        assert!(frame.payload.is_empty());
        assert_eq!(parse_close_payload(&frame.payload).unwrap(), None);
    }

    #[test]
    fn should_fail_closed_on_a_fragmented_control_frame() {
        // FIN = 0 with the ping opcode — control frames are never fragmented.
        let bytes = [0x09, 0x00];
        assert_eq!(decode_frame(&bytes), Err(WsError::ControlFrameFragmented));
    }

    #[test]
    fn should_fail_closed_on_a_control_frame_with_an_extended_length() {
        // A ping in the 126 length form — control frames must use the 7-bit form.
        let bytes = [0x89, 126, 0x00, 0x05];
        assert!(matches!(
            decode_frame(&bytes),
            Err(WsError::ControlFrameTooLong(_))
        ));
    }

    #[test]
    fn should_fail_closed_on_reserved_rsv_bits() {
        // RSV1 set on a text frame — no extensions exist in v0.
        let bytes = [0xc1, 0x00];
        assert!(matches!(
            decode_frame(&bytes),
            Err(WsError::ReservedBitsSet(_))
        ));
    }

    #[test]
    fn should_fail_closed_on_an_unknown_opcode() {
        // Opcodes 0x3–0x7 and 0xb–0xf are reserved (RFC 6455 §11.8).
        assert_eq!(decode_frame(&[0x83, 0x00]), Err(WsError::UnknownOpcode(3)));
        assert_eq!(decode_frame(&[0x8b, 0x00]), Err(WsError::UnknownOpcode(11)));
    }

    #[test]
    fn should_fail_closed_on_invalid_utf8_in_a_text_frame() {
        let bytes = [0x81, 0x01, 0xff];
        assert_eq!(decode_frame(&bytes), Err(WsError::InvalidUtf8Text));
    }

    #[test]
    fn should_report_incomplete_when_the_frame_is_truncated() {
        // Header only; payload promised but absent.
        assert_eq!(decode_frame(&[]), Err(WsError::Incomplete));
        assert_eq!(decode_frame(&[0x81]), Err(WsError::Incomplete));
        assert_eq!(decode_frame(&[0x81, 0x05]), Err(WsError::Incomplete));
        assert_eq!(
            decode_frame(&[0x81, 0x05, b'H', b'e']),
            Err(WsError::Incomplete)
        );
    }

    #[test]
    fn should_report_incomplete_when_the_masking_key_is_truncated() {
        let bytes = [0x81, 0x85, 0x37, 0xfa];
        assert_eq!(decode_frame(&bytes), Err(WsError::Incomplete));
    }

    #[test]
    fn should_fail_closed_on_a_payload_length_with_the_reserved_msb() {
        // The 127 form with the most-significant bit set is a protocol error
        // (the length value 2^63 — its big-endian bytes start with 0x80).
        let mut bytes = vec![0x82, 127];
        bytes.extend_from_slice(&0x8000_0000_0000_0000u64.to_be_bytes());
        assert_eq!(decode_frame(&bytes), Err(WsError::PayloadLengthOverflow));
    }

    #[test]
    fn should_round_trip_an_unmasked_frame() {
        let encoded = encode_frame(WsOpcode::Text, b"Hello", None).unwrap();
        let (frame, consumed) = decode_frame(&encoded).unwrap();
        assert_eq!(
            frame,
            WsFrame {
                fin: true,
                opcode: WsOpcode::Text,
                payload: b"Hello".to_vec(),
                masked: false,
            }
        );
        assert_eq!(consumed, encoded.len());
    }

    #[test]
    fn should_round_trip_a_masked_frame() {
        let encoded = encode_frame(WsOpcode::Binary, b"payload bytes", Some(HELLO_KEY)).unwrap();
        let (frame, consumed) = decode_frame(&encoded).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Binary);
        assert_eq!(frame.payload, b"payload bytes");
        assert_eq!(consumed, encoded.len());
    }

    #[test]
    fn should_encode_the_masked_hello_frame_exactly() {
        // The encoder pins to the same vector the decoder test rides — the
        // two gates cross-check each other's XOR/length math.
        let encoded = encode_frame(WsOpcode::Text, b"Hello", Some(HELLO_KEY)).unwrap();
        assert_eq!(encoded, MASKED_HELLO.to_vec());
    }

    #[test]
    fn should_encode_the_16_and_64_bit_length_forms() {
        let payload_300 = vec![b'x'; 300];
        let encoded = encode_frame(WsOpcode::Binary, &payload_300, None).unwrap();
        assert_eq!(&encoded[..4], &[0x82, 126, 0x01, 0x2c]);
        assert_eq!(encoded.len(), 4 + 300);

        let payload_70k = vec![b'y'; 70_000];
        let encoded = encode_frame(WsOpcode::Binary, &payload_70k, None).unwrap();
        assert_eq!(encoded[0], 0x82);
        assert_eq!(encoded[1], 127);
        assert_eq!(&encoded[2..10], &70_000u64.to_be_bytes());
        assert_eq!(encoded.len(), 10 + 70_000);
    }

    #[test]
    fn should_reject_encoding_a_control_frame_over_125_bytes() {
        let payload = vec![0u8; 126];
        assert!(matches!(
            encode_frame(WsOpcode::Ping, &payload, None),
            Err(WsError::ControlFrameTooLong(126))
        ));
    }

    #[test]
    fn should_build_a_close_payload() {
        assert_eq!(
            build_close_payload(1000, "bye"),
            vec![0x03, 0xe8, b'b', b'y', b'e']
        );
        assert_eq!(build_close_payload(1001, ""), vec![0x03, 0xe9]);
    }

    #[test]
    fn should_parse_a_close_payload() {
        assert_eq!(
            parse_close_payload(&build_close_payload(1000, "bye")).unwrap(),
            Some((1000, "bye".to_string()))
        );
        assert_eq!(parse_close_payload(&[]).unwrap(), None);
        // A 1-byte payload carries no status code.
        assert!(matches!(
            parse_close_payload(&[0x03]),
            Err(WsError::MalformedClosePayload(_))
        ));
        // A non-UTF-8 reason is malformed.
        assert!(matches!(
            parse_close_payload(&[0x03, 0xe8, 0xff]),
            Err(WsError::MalformedClosePayload(_))
        ));
    }

    #[test]
    fn should_record_the_mask_bit_on_a_decoded_frame() {
        // The D96 MASKED_HELLO vector arrives masked; the unmasked vector does
        // not — the connection layer's direction gate (D98) reads this bit.
        let (masked, _) = decode_frame(&MASKED_HELLO).unwrap();
        assert!(masked.masked);
        let (unmasked, _) = decode_frame(&[0x81, 0x05, b'H', b'e', b'l', b'l', b'o']).unwrap();
        assert!(!unmasked.masked);
    }

    #[test]
    fn should_not_utf8_gate_a_non_final_text_frame() {
        // A fragmented message's first frame is a message prefix — it may end
        // mid-character (0xC3 is the lead byte of a two-byte sequence). The
        // per-frame UTF-8 gate rides complete (fin) text frames only; the
        // reassembled-message gate rides the connection layer (D98).
        let bytes = [0x01, 0x01, 0xc3]; // fin=0, Text opcode, payload [0xC3]
        let (frame, consumed) = decode_frame(&bytes).unwrap();
        assert_eq!(frame.opcode, WsOpcode::Text);
        assert!(!frame.fin);
        assert_eq!(frame.payload, vec![0xc3]);
        assert_eq!(consumed, bytes.len());
    }
}
