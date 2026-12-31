//! WebSocket connection state machine: the pure message-level layer (leg 90, D98).
//!
//! The connection layer is the third layer of the WebSocket workstream: the
//! frame codec landed at leg 88 (D96 — [`crate::websocket`]) and the opening
//! handshake at leg 89 (D97 — [`crate::ws_handshake`]). Like those layers it
//! is **pure**: byte slices in, events + frame intents out — no sockets, no
//! clocks, no connector (the D66/D96 posture). The transport leg (leg 91,
//! D99 — [`crate::ws_transport`]) composes the stack: the D97 handshake
//! pieces ride the socket, this state machine turns the post-handshake byte
//! stream into messages, and the masking keys (fresh randomness per frame —
//! RFC 6455 §5.3) ride the transport, which encodes the outgoing frame
//! intents with [`crate::encode_frame`].
//!
//! # The modeled semantics
//!
//! - **Fragment reassembly** (RFC 6455 §5.4): a text/binary frame with
//!   FIN = 0 opens a fragmented message; continuation frames append; the
//!   FIN = 1 continuation completes it. Control frames may interleave
//!   between fragments (RFC 6455 §5.5). A new data frame during
//!   fragmentation, or a continuation without an open message, fails closed.
//! - **Ping/pong auto-reply** (RFC 6455 §5.5.2): a ping queues a pong
//!   carrying the same payload; a pong is ignored (no keepalive logic in v0).
//! - **Close handshake** (RFC 6455 §5.5.1): a close received while open
//!   echoes the received status + reason (an empty payload echoes as empty —
//!   the 1005 pseudo-code never rides the wire, the D96 posture) and the
//!   connection closes; a close received while closing completes the
//!   handshake. [`WsConnection::send_close`] starts the handshake from our
//!   side. An open fragmented message is discarded when a close arrives.
//! - **Masking-direction gate** (RFC 6455 §5.1/§5.3 — the D96 recorded
//!   item): frames from the server MUST NOT be masked; the codec decodes
//!   masked payloads transparently, so the gate rides here on the
//!   [`WsFrame::masked`] bit. Outgoing frames ride as unmasked intents —
//!   the transport masks them with fresh random keys (the D97 RNG posture).
//! - **Message size cap**: the reassembled message is bounded by
//!   [`MAX_MESSAGE_SIZE`] (or the [`WsConnection::with_max_message_size`]
//!   override) — a malicious server cannot stream unbounded bytes into the
//!   message surface (the D96 recorded item).
//! - **Fail-closed states**: every protocol violation transitions the
//!   connection to [`WsConnectionState::Closed`] and returns the error;
//!   post-close feeds are ignored (the transport closes the socket on the
//!   Closed state).
//!
//! The live connection transport (the socket staying open across ticks —
//! the D66/D67 seams are request/response-shaped today), the ws/wss →
//! http/https scheme mapping, the client-key RNG, and the realm-side
//! `WebSocket` global ride later legs on these seams.

use crate::websocket::{
    WsError, WsFrame, WsOpcode, build_close_payload, decode_frame, parse_close_payload,
};

/// The v0 reassembled-message cap: a single message (fragmented or not) may
/// not exceed 64 MiB — a malicious server cannot stream unbounded bytes into
/// the message surface (the D96 recorded item). [`WsConnection::with_max_message_size`]
/// overrides it (the test shape; a configurable cap is a recorded refinement).
pub const MAX_MESSAGE_SIZE: usize = 64 * 1024 * 1024;

/// The connection lifecycle state (the post-handshake half — the opening
/// handshake itself rides the D97 pieces at the transport).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsConnectionState {
    /// The connection is open — data frames flow in both directions.
    Open,
    /// A close frame has been sent (by [`WsConnection::send_close`]) and the
    /// peer's close has not arrived yet — in-flight data frames are still
    /// delivered (RFC 6455 §5.5.1 — recorded).
    Closing,
    /// The close handshake completed (both sides sent a close) — the
    /// transport closes the socket. Further feeds are ignored.
    Closed,
}

impl std::fmt::Display for WsConnectionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WsConnectionState::Open => f.write_str("open"),
            WsConnectionState::Closing => f.write_str("closing"),
            WsConnectionState::Closed => f.write_str("closed"),
        }
    }
}

/// A complete received message (RFC 6455 §5.4/§5.6 — the reassembled unit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsMessage {
    /// A text message — the reassembled payload validated as UTF-8 at
    /// completion (the codec's per-frame gate rides fin frames only, D98).
    Text(String),
    /// A binary message — the reassembled payload, opaque.
    Binary(Vec<u8>),
}

/// An outgoing frame intent: the state machine decides **what** to send; the
/// transport decides **how** — it encodes each intent with
/// [`crate::encode_frame`] under a fresh random mask key (RFC 6455 §5.3 —
/// the D97 randomness posture: the pure layer holds no RNG). The intents are
/// always single frames (FIN = 1 — outgoing fragmentation is not modeled in
/// v0, recorded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsOutgoing {
    /// The frame opcode.
    pub opcode: WsOpcode,
    /// The unmasked payload bytes.
    pub payload: Vec<u8>,
}

/// An event produced while feeding the connection's byte stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsEvent {
    /// A complete message was received (dispatch order).
    Message(WsMessage),
    /// The peer's close frame was received — the close handshake completed.
    /// The carried status is the peer's close payload: `None` is the 1005
    /// pseudo-code shape (an empty payload never rides the wire, D96).
    Closed(Option<(u16, String)>),
}

/// Why a connection-level operation failed (fail-closed). The per-concern-enum
/// posture — the [`WsError`] (codec) / `WsHandshakeError` (handshake) siblings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsConnectionError {
    /// The frame codec refused the wire bytes (the codec error is carried —
    /// a malformed shape on the wire fails the connection closed).
    Codec(WsError),
    /// A frame from the server carried the mask bit — server→client frames
    /// MUST NOT be masked (RFC 6455 §5.1; the D96 recorded direction item).
    MaskedServerFrame,
    /// A continuation frame arrived with no fragmented message in flight
    /// (RFC 6455 §5.4).
    UnexpectedContinuation,
    /// A new text/binary frame arrived while a fragmented message was in
    /// flight — a fragmented message is exactly one data frame plus
    /// continuations (RFC 6455 §5.4).
    DataFrameDuringFragmentation,
    /// The reassembled message exceeds the size cap (the accumulated length
    /// is carried for reporting).
    MessageTooLarge(usize),
    /// A reassembled text message was not valid UTF-8 — the connection-layer
    /// gate (RFC 6455 §5.6; UTF-8 is a message property, D98).
    InvalidUtf8Message,
    /// A close payload exceeded the 125-byte control-frame limit (RFC 6455
    /// §5.5 — the length is carried for reporting; the gate rides the
    /// boundary where the value enters, the D97 posture).
    ClosePayloadTooLong(usize),
    /// A send/close operation is not valid in the current state (the state
    /// is carried for reporting).
    InvalidState(WsConnectionState),
}

impl std::fmt::Display for WsConnectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WsConnectionError::Codec(error) => {
                write!(f, "WebSocket connection error (codec): {error}")
            }
            WsConnectionError::MaskedServerFrame => {
                f.write_str("WebSocket server frame carried the mask bit (RFC 6455 §5.1)")
            }
            WsConnectionError::UnexpectedContinuation => {
                f.write_str("WebSocket continuation frame without an open fragmented message")
            }
            WsConnectionError::DataFrameDuringFragmentation => {
                f.write_str("WebSocket data frame arrived during message fragmentation")
            }
            WsConnectionError::MessageTooLarge(len) => {
                write!(f, "WebSocket message too large: {len} bytes")
            }
            WsConnectionError::InvalidUtf8Message => {
                f.write_str("WebSocket reassembled text message is not valid UTF-8")
            }
            WsConnectionError::ClosePayloadTooLong(len) => {
                write!(
                    f,
                    "WebSocket close payload too long: {len} bytes (limit 125)"
                )
            }
            WsConnectionError::InvalidState(state) => {
                write!(f, "WebSocket operation not valid in state '{state}'")
            }
        }
    }
}

impl std::error::Error for WsConnectionError {}

/// The pure WebSocket connection state machine (post-handshake).
///
/// Feed the socket's bytes with [`WsConnection::feed`]; collect the events
/// (messages, close) it returns; drain the outgoing frame intents with
/// [`WsConnection::take_outgoing`] and encode them at the transport (masking
/// with fresh random keys — the D97 posture). The state machine starts
/// [`WsConnectionState::Open`]: the opening handshake rides the D97 pieces
/// at the transport (the composed shape is recorded).
///
/// ```
/// use rowser_net::{
///     WsConnection, WsEvent, WsMessage, WsOpcode, WsOutgoing, decode_frame, encode_frame,
/// };
///
/// // The unmasked "Hello" text frame (the D96 vector shape).
/// let mut connection = WsConnection::new();
/// let events = connection
///     .feed(&[0x81, 0x05, b'H', b'e', b'l', b'l', b'o'])
///     .unwrap();
/// assert_eq!(
///     events,
///     vec![WsEvent::Message(WsMessage::Text("Hello".to_string()))]
/// );
///
/// // A reply queues as an outgoing intent — the transport masks + encodes it
/// // with a fresh random key (the D97 RNG posture).
/// connection.send_text("Hi").unwrap();
/// let outgoing = connection.take_outgoing();
/// assert_eq!(
///     outgoing,
///     vec![WsOutgoing {
///         opcode: WsOpcode::Text,
///         payload: b"Hi".to_vec(),
///     }]
/// );
/// let wire = encode_frame(outgoing[0].opcode, &outgoing[0].payload, Some([1, 2, 3, 4]))
///     .unwrap();
/// // The wire frame decodes back through the codec (the masked round trip).
/// let (frame, _) = decode_frame(&wire).unwrap();
/// assert_eq!(frame.payload, b"Hi");
/// ```
#[derive(Debug)]
pub struct WsConnection {
    state: WsConnectionState,
    read_buffer: Vec<u8>,
    fragment: Option<Fragment>,
    outgoing: Vec<WsOutgoing>,
    max_message_size: usize,
}

/// An in-flight fragmented message (RFC 6455 §5.4): the message kind rides
/// the first frame's opcode; the payload accumulates the fragments.
#[derive(Debug)]
struct Fragment {
    text: bool,
    payload: Vec<u8>,
}

impl WsConnection {
    /// Create a connection in the [`WsConnectionState::Open`] state — the
    /// post-handshake posture (the opening handshake rides the D97 pieces at
    /// the transport).
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_message_size(MAX_MESSAGE_SIZE)
    }

    /// Create a connection with an overridden reassembled-message cap (the
    /// test shape; the production default is [`MAX_MESSAGE_SIZE`]).
    #[must_use]
    pub fn with_max_message_size(max_message_size: usize) -> Self {
        WsConnection {
            state: WsConnectionState::Open,
            read_buffer: Vec::new(),
            fragment: None,
            outgoing: Vec::new(),
            max_message_size,
        }
    }

    /// The current lifecycle state.
    #[must_use]
    pub fn state(&self) -> WsConnectionState {
        self.state
    }

    /// Feed raw socket bytes; returns the events (messages, close) the
    /// bytes produced. A buffer that ends mid-frame is buffered internally
    /// (the codec's `Incomplete` posture — never a short read) and produces
    /// no events. Every protocol violation fails the connection closed: the
    /// state becomes [`WsConnectionState::Closed`] and the error is returned.
    /// Frames after a close inside the same buffer are ignored (the peer's
    /// close is its last frame).
    ///
    /// ```
    /// use rowser_net::{WsConnection, WsConnectionState, WsEvent, WsOpcode, WsOutgoing};
    ///
    /// // The peer closes with 1000 "bye" — the state machine echoes the
    /// // received status + reason and the connection closes (RFC 6455 §5.5.1).
    /// let mut connection = WsConnection::new();
    /// let events = connection
    ///     .feed(&[0x88, 0x05, 0x03, 0xe8, b'b', b'y', b'e'])
    ///     .unwrap();
    /// assert_eq!(
    ///     events,
    ///     vec![WsEvent::Closed(Some((1000, "bye".to_string())))]
    /// );
    /// assert_eq!(connection.state(), WsConnectionState::Closed);
    /// assert_eq!(
    ///     connection.take_outgoing(),
    ///     vec![WsOutgoing {
    ///         opcode: WsOpcode::Close,
    ///         payload: vec![0x03, 0xe8, b'b', b'y', b'e'],
    ///     }]
    /// );
    /// ```
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<WsEvent>, WsConnectionError> {
        if self.state == WsConnectionState::Closed {
            // Post-close feeds are ignored — the transport closes the socket
            // on the Closed state (recorded).
            return Ok(Vec::new());
        }
        self.read_buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        loop {
            if self.state == WsConnectionState::Closed {
                // A close frame completed the handshake mid-buffer — the
                // bytes after it are ignored.
                break;
            }
            match decode_frame(&self.read_buffer) {
                Err(WsError::Incomplete) => break,
                Err(error) => {
                    self.state = WsConnectionState::Closed;
                    return Err(WsConnectionError::Codec(error));
                }
                Ok((frame, consumed)) => {
                    self.read_buffer.drain(..consumed);
                    if let Err(error) = self.process_frame(frame, &mut events) {
                        self.state = WsConnectionState::Closed;
                        return Err(error);
                    }
                }
            }
        }
        Ok(events)
    }

    /// Queue a text message (a single unfragmented frame — outgoing
    /// fragmentation is not modeled in v0, recorded). Valid in the
    /// [`WsConnectionState::Open`] state only.
    pub fn send_text(&mut self, text: &str) -> Result<(), WsConnectionError> {
        self.require_open()?;
        self.outgoing.push(WsOutgoing {
            opcode: WsOpcode::Text,
            payload: text.as_bytes().to_vec(),
        });
        Ok(())
    }

    /// Queue a binary message (a single unfragmented frame). Valid in the
    /// [`WsConnectionState::Open`] state only.
    pub fn send_binary(&mut self, data: &[u8]) -> Result<(), WsConnectionError> {
        self.require_open()?;
        self.outgoing.push(WsOutgoing {
            opcode: WsOpcode::Binary,
            payload: data.to_vec(),
        });
        Ok(())
    }

    /// Queue a close frame (the status code + UTF-8 reason — the payload is
    /// gated at the 125-byte control-frame limit, RFC 6455 §5.5) and move to
    /// [`WsConnectionState::Closing`]: the peer's close completes the
    /// handshake. Valid in the [`WsConnectionState::Open`] state only.
    pub fn send_close(&mut self, code: u16, reason: &str) -> Result<(), WsConnectionError> {
        self.require_open()?;
        let payload = build_close_payload(code, reason);
        // RFC 6455 §5.5 — control-frame payloads are at most 125 bytes; the
        // gate rides the boundary where the value enters (the D97 posture) —
        // the codec's encode gate would refuse the frame later.
        if payload.len() > 125 {
            return Err(WsConnectionError::ClosePayloadTooLong(payload.len()));
        }
        self.outgoing.push(WsOutgoing {
            opcode: WsOpcode::Close,
            payload,
        });
        self.state = WsConnectionState::Closing;
        Ok(())
    }

    /// Drain the queued outgoing frame intents (the transport encodes +
    /// masks + writes them — the D97 randomness posture).
    #[must_use]
    pub fn take_outgoing(&mut self) -> Vec<WsOutgoing> {
        std::mem::take(&mut self.outgoing)
    }

    /// The send gate: the operations are valid in the [`WsConnectionState::Open`]
    /// state only (the WHATWG `readyState` posture the realm-side global rides).
    fn require_open(&self) -> Result<(), WsConnectionError> {
        match self.state {
            WsConnectionState::Open => Ok(()),
            state => Err(WsConnectionError::InvalidState(state)),
        }
    }

    /// Process one decoded frame: the direction gate first, then the opcode
    /// dispatch (control frames — ping/pong auto-reply + the close handshake;
    /// data frames — the reassembly state machine).
    fn process_frame(
        &mut self,
        frame: WsFrame,
        events: &mut Vec<WsEvent>,
    ) -> Result<(), WsConnectionError> {
        // Direction gate (RFC 6455 §5.1/§5.3 — the D96 recorded item): frames
        // from the server MUST NOT be masked; the codec decodes masked
        // payloads transparently, so the gate rides here.
        if frame.masked {
            return Err(WsConnectionError::MaskedServerFrame);
        }
        match frame.opcode {
            WsOpcode::Ping => {
                // Auto-reply (RFC 6455 §5.5.2): a pong carrying the ping's
                // payload (the D96 recorded item — the connection leg).
                self.outgoing.push(WsOutgoing {
                    opcode: WsOpcode::Pong,
                    payload: frame.payload,
                });
                Ok(())
            }
            // No keepalive logic in v0 — a pong is observed and dropped
            // (recorded).
            WsOpcode::Pong => Ok(()),
            WsOpcode::Close => self.process_close(frame.payload, events),
            WsOpcode::Text | WsOpcode::Binary | WsOpcode::Continuation => {
                self.process_data(frame, events)
            }
        }
    }

    /// The close handshake (RFC 6455 §5.5.1): parse the peer's status, echo
    /// while open (an empty payload echoes as empty — the 1005 pseudo-code
    /// never rides the wire, the D96 posture), complete while closing. An
    /// open fragmented message is discarded — the close takes precedence.
    fn process_close(
        &mut self,
        payload: Vec<u8>,
        events: &mut Vec<WsEvent>,
    ) -> Result<(), WsConnectionError> {
        let status = parse_close_payload(&payload).map_err(WsConnectionError::Codec)?;
        self.fragment = None;
        match self.state {
            WsConnectionState::Open => {
                let echo = match &status {
                    Some((code, reason)) => build_close_payload(*code, reason),
                    None => Vec::new(),
                };
                self.outgoing.push(WsOutgoing {
                    opcode: WsOpcode::Close,
                    payload: echo,
                });
                self.state = WsConnectionState::Closed;
                events.push(WsEvent::Closed(status));
            }
            WsConnectionState::Closing => {
                // The peer responded to our close — the handshake completed.
                self.state = WsConnectionState::Closed;
                events.push(WsEvent::Closed(status));
            }
            // Unreachable — `feed` guards the Closed state; defensive.
            WsConnectionState::Closed => {}
        }
        Ok(())
    }

    /// The reassembly state machine (RFC 6455 §5.4): a fin=0 text/binary
    /// frame opens a fragmented message; continuations append; the fin=1
    /// continuation completes it (the text kind rides the connection-layer
    /// UTF-8 gate — the D98 codec refinement). A data frame during
    /// fragmentation, or a stray continuation, fails closed.
    fn process_data(
        &mut self,
        frame: WsFrame,
        events: &mut Vec<WsEvent>,
    ) -> Result<(), WsConnectionError> {
        match frame.opcode {
            WsOpcode::Continuation => {
                let Some(mut fragment) = self.fragment.take() else {
                    return Err(WsConnectionError::UnexpectedContinuation);
                };
                let total = fragment.payload.len() + frame.payload.len();
                if total > self.max_message_size {
                    return Err(WsConnectionError::MessageTooLarge(total));
                }
                fragment.payload.extend_from_slice(&frame.payload);
                if frame.fin {
                    events.push(WsEvent::Message(finish_message(
                        fragment.text,
                        fragment.payload,
                    )?));
                } else {
                    self.fragment = Some(fragment);
                }
                Ok(())
            }
            WsOpcode::Text | WsOpcode::Binary => {
                if self.fragment.is_some() {
                    return Err(WsConnectionError::DataFrameDuringFragmentation);
                }
                if frame.payload.len() > self.max_message_size {
                    return Err(WsConnectionError::MessageTooLarge(frame.payload.len()));
                }
                if frame.fin {
                    events.push(WsEvent::Message(finish_message(
                        frame.opcode == WsOpcode::Text,
                        frame.payload,
                    )?));
                    Ok(())
                } else {
                    self.fragment = Some(Fragment {
                        text: frame.opcode == WsOpcode::Text,
                        payload: frame.payload,
                    });
                    Ok(())
                }
            }
            // Control frames never reach here — `process_frame` dispatches
            // them first (defensive).
            WsOpcode::Close | WsOpcode::Ping | WsOpcode::Pong => Ok(()),
        }
    }
}

/// Complete a message at reassembly: the text kind rides the UTF-8 gate here
/// (RFC 6455 §5.6 — UTF-8 is a message property; the codec's per-frame gate
/// rides fin frames only, D98).
fn finish_message(text: bool, payload: Vec<u8>) -> Result<WsMessage, WsConnectionError> {
    if text {
        let string =
            String::from_utf8(payload).map_err(|_| WsConnectionError::InvalidUtf8Message)?;
        Ok(WsMessage::Text(string))
    } else {
        Ok(WsMessage::Binary(payload))
    }
}

impl Default for WsConnection {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::websocket::encode_frame;

    /// The unmasked "Hello" text frame (the D96 vector shape).
    const TEXT_HELLO: [u8; 7] = [0x81, 0x05, b'H', b'e', b'l', b'l', b'o'];

    fn feed_events(connection: &mut WsConnection, bytes: &[u8]) -> Vec<WsEvent> {
        connection
            .feed(bytes)
            .expect("feed fails closed only on protocol violations")
    }

    #[test]
    fn should_start_in_the_open_state() {
        let connection = WsConnection::new();
        assert_eq!(connection.state(), WsConnectionState::Open);
    }

    #[test]
    fn should_emit_a_text_message_from_a_single_unmasked_frame() {
        let mut connection = WsConnection::new();
        let events = feed_events(&mut connection, &TEXT_HELLO);
        assert_eq!(
            events,
            vec![WsEvent::Message(WsMessage::Text("Hello".to_string()))]
        );
        assert_eq!(connection.state(), WsConnectionState::Open);
        assert!(connection.take_outgoing().is_empty());
    }

    #[test]
    fn should_emit_a_binary_message_from_a_single_unmasked_frame() {
        let mut connection = WsConnection::new();
        let events = feed_events(&mut connection, &[0x82, 0x03, 0xde, 0xad, 0xbe]);
        assert_eq!(
            events,
            vec![WsEvent::Message(WsMessage::Binary(vec![0xde, 0xad, 0xbe]))]
        );
    }

    #[test]
    fn should_reassemble_a_fragmented_text_message() {
        // "Hel" (fin=0, Text) + "lo" (fin=1, Continuation) — RFC 6455 §5.4.
        let mut connection = WsConnection::new();
        let first = feed_events(&mut connection, &[0x01, 0x03, b'H', b'e', b'l']);
        assert!(first.is_empty()); // The first fragment completes no message.
        let second = feed_events(&mut connection, &[0x80, 0x02, b'l', b'o']);
        assert_eq!(
            second,
            vec![WsEvent::Message(WsMessage::Text("Hello".to_string()))]
        );
    }

    #[test]
    fn should_reassemble_a_fragmented_binary_message() {
        let mut connection = WsConnection::new();
        feed_events(&mut connection, &[0x02, 0x02, b'a', b'b']);
        let events = feed_events(&mut connection, &[0x80, 0x01, b'c']);
        assert_eq!(
            events,
            vec![WsEvent::Message(WsMessage::Binary(vec![b'a', b'b', b'c']))]
        );
    }

    #[test]
    fn should_reassemble_a_text_message_splitting_a_multibyte_character() {
        // "ä" (0xC3 0xA4) split across the first frame and a continuation —
        // the D98 codec refinement (the per-frame UTF-8 gate rides fin frames
        // only) + the connection-layer reassembly gate.
        let mut connection = WsConnection::new();
        feed_events(&mut connection, &[0x01, 0x01, 0xc3]);
        let events = feed_events(&mut connection, &[0x80, 0x01, 0xa4]);
        assert_eq!(
            events,
            vec![WsEvent::Message(WsMessage::Text("ä".to_string()))]
        );
    }

    #[test]
    fn should_reject_a_reassembled_text_message_that_is_not_utf8() {
        // The first fragment is valid UTF-8 alone; the continuation's 0xFF is
        // not — the reassembled message fails the connection-layer gate.
        let mut connection = WsConnection::new();
        feed_events(&mut connection, &[0x01, 0x01, b'a']);
        let error = connection
            .feed(&[0x80, 0x01, 0xff])
            .expect_err("invalid reassembled UTF-8 fails closed");
        assert_eq!(error, WsConnectionError::InvalidUtf8Message);
        assert_eq!(connection.state(), WsConnectionState::Closed);
    }

    #[test]
    fn should_reject_a_continuation_without_an_open_message() {
        let mut connection = WsConnection::new();
        let error = connection
            .feed(&[0x00, 0x01, b'x'])
            .expect_err("a stray continuation fails closed");
        assert_eq!(error, WsConnectionError::UnexpectedContinuation);
        assert_eq!(connection.state(), WsConnectionState::Closed);
    }

    #[test]
    fn should_reject_a_data_frame_while_a_message_is_fragmenting() {
        let mut connection = WsConnection::new();
        feed_events(&mut connection, &[0x01, 0x01, b'a']); // Opens the fragment.
        let error = connection
            .feed(&[0x82, 0x01, b'b'])
            .expect_err("a data frame during fragmentation fails closed");
        assert_eq!(error, WsConnectionError::DataFrameDuringFragmentation);
        assert_eq!(connection.state(), WsConnectionState::Closed);
    }

    #[test]
    fn should_reject_a_masked_frame_from_the_server() {
        // RFC 6455 §5.1 — server→client frames MUST NOT be masked; the D96
        // codec decodes masked payloads transparently, so the gate rides the
        // connection layer (the D96 recorded direction item).
        let masked =
            encode_frame(WsOpcode::Text, b"Hello", Some([0x37, 0xfa, 0x21, 0x3d])).unwrap();
        let mut connection = WsConnection::new();
        let error = connection
            .feed(&masked)
            .expect_err("a masked server frame fails closed");
        assert_eq!(error, WsConnectionError::MaskedServerFrame);
        assert_eq!(connection.state(), WsConnectionState::Closed);
    }

    #[test]
    fn should_fail_closed_on_a_codec_error() {
        // An unknown opcode (0x3 — RFC 6455 §11.8 reserved).
        let mut connection = WsConnection::new();
        let error = connection
            .feed(&[0x83, 0x00])
            .expect_err("a reserved opcode fails closed");
        assert_eq!(error, WsConnectionError::Codec(WsError::UnknownOpcode(3)));
        assert_eq!(connection.state(), WsConnectionState::Closed);
    }

    #[test]
    fn should_auto_reply_to_a_ping_with_a_pong_carrying_the_same_payload() {
        let mut connection = WsConnection::new();
        let events = feed_events(&mut connection, &[0x89, 0x03, b'p', b'b', b'x']);
        assert!(events.is_empty());
        assert_eq!(
            connection.take_outgoing(),
            vec![WsOutgoing {
                opcode: WsOpcode::Pong,
                payload: b"pbx".to_vec(),
            }]
        );
    }

    #[test]
    fn should_ignore_a_pong_frame() {
        let mut connection = WsConnection::new();
        let events = feed_events(&mut connection, &[0x8a, 0x01, b'p']);
        assert!(events.is_empty());
        assert!(connection.take_outgoing().is_empty());
    }

    #[test]
    fn should_interleave_a_ping_between_fragments() {
        // Control frames may interleave between fragments (RFC 6455 §5.5).
        let mut connection = WsConnection::new();
        feed_events(&mut connection, &[0x01, 0x01, b'a']);
        let events = feed_events(&mut connection, &[0x89, 0x01, b'p']);
        assert!(events.is_empty());
        assert_eq!(
            connection.take_outgoing(),
            vec![WsOutgoing {
                opcode: WsOpcode::Pong,
                payload: vec![b'p'],
            }]
        );
        let events = feed_events(&mut connection, &[0x80, 0x01, b'b']);
        assert_eq!(
            events,
            vec![WsEvent::Message(WsMessage::Text("ab".to_string()))]
        );
    }

    #[test]
    fn should_echo_a_close_frame_and_close() {
        // Close 1000 "bye" — the echo mirrors the received status + reason.
        let mut connection = WsConnection::new();
        let events = feed_events(&mut connection, &[0x88, 0x05, 0x03, 0xe8, b'b', b'y', b'e']);
        assert_eq!(
            events,
            vec![WsEvent::Closed(Some((1000, "bye".to_string())))]
        );
        assert_eq!(connection.state(), WsConnectionState::Closed);
        assert_eq!(
            connection.take_outgoing(),
            vec![WsOutgoing {
                opcode: WsOpcode::Close,
                payload: vec![0x03, 0xe8, b'b', b'y', b'e'],
            }]
        );
    }

    #[test]
    fn should_echo_an_empty_close_payload_as_empty() {
        // The 1005 pseudo-code shape — an empty payload never rides the wire.
        let mut connection = WsConnection::new();
        let events = feed_events(&mut connection, &[0x88, 0x00]);
        assert_eq!(events, vec![WsEvent::Closed(None)]);
        assert_eq!(
            connection.take_outgoing(),
            vec![WsOutgoing {
                opcode: WsOpcode::Close,
                payload: vec![],
            }]
        );
    }

    #[test]
    fn should_fail_closed_on_a_malformed_close_payload() {
        // A 1-byte close payload carries no status code (the D96 parse gate).
        let mut connection = WsConnection::new();
        let error = connection
            .feed(&[0x88, 0x01, 0x03])
            .expect_err("a malformed close payload fails closed");
        assert!(matches!(
            error,
            WsConnectionError::Codec(WsError::MalformedClosePayload(_))
        ));
        assert_eq!(connection.state(), WsConnectionState::Closed);
    }

    #[test]
    fn should_discard_an_open_fragment_when_the_peer_closes() {
        let mut connection = WsConnection::new();
        feed_events(&mut connection, &[0x01, 0x01, b'a']); // Opens the fragment.
        let events = feed_events(&mut connection, &[0x88, 0x00]);
        // The close takes precedence — no message for the partial fragment.
        assert_eq!(events, vec![WsEvent::Closed(None)]);
        assert_eq!(connection.state(), WsConnectionState::Closed);
    }

    #[test]
    fn should_close_on_send_close_and_finish_on_the_peer_close() {
        let mut connection = WsConnection::new();
        connection.send_close(1001, "go").unwrap();
        assert_eq!(connection.state(), WsConnectionState::Closing);
        assert_eq!(
            connection.take_outgoing(),
            vec![WsOutgoing {
                opcode: WsOpcode::Close,
                payload: vec![0x03, 0xe9, b'g', b'o'],
            }]
        );
        // The peer responds with its close — the handshake completes.
        let events = feed_events(&mut connection, &[0x88, 0x02, 0x03, 0xe9]);
        assert_eq!(events, vec![WsEvent::Closed(Some((1001, String::new())))]);
        assert_eq!(connection.state(), WsConnectionState::Closed);
        assert!(connection.take_outgoing().is_empty()); // No second echo.
    }

    #[test]
    fn should_queue_an_unmasked_text_frame_on_send_text() {
        let mut connection = WsConnection::new();
        connection.send_text("hi").unwrap();
        assert_eq!(
            connection.take_outgoing(),
            vec![WsOutgoing {
                opcode: WsOpcode::Text,
                payload: b"hi".to_vec(),
            }]
        );
        assert!(connection.take_outgoing().is_empty()); // The queue drains.
    }

    #[test]
    fn should_queue_an_unmasked_binary_frame_on_send_binary() {
        let mut connection = WsConnection::new();
        connection.send_binary(&[0xde, 0xad]).unwrap();
        assert_eq!(
            connection.take_outgoing(),
            vec![WsOutgoing {
                opcode: WsOpcode::Binary,
                payload: vec![0xde, 0xad],
            }]
        );
    }

    #[test]
    fn should_reject_a_send_while_closing() {
        let mut connection = WsConnection::new();
        connection.send_close(1000, "").unwrap();
        assert_eq!(
            connection.send_text("late"),
            Err(WsConnectionError::InvalidState(WsConnectionState::Closing))
        );
        assert_eq!(
            connection.send_binary(b"late"),
            Err(WsConnectionError::InvalidState(WsConnectionState::Closing))
        );
        assert_eq!(
            connection.send_close(1000, ""),
            Err(WsConnectionError::InvalidState(WsConnectionState::Closing))
        );
    }

    #[test]
    fn should_reject_a_send_while_closed() {
        let mut connection = WsConnection::new();
        feed_events(&mut connection, &[0x88, 0x00]); // The peer closes; we echo.
        assert_eq!(
            connection.send_text("late"),
            Err(WsConnectionError::InvalidState(WsConnectionState::Closed))
        );
    }

    #[test]
    fn should_deliver_data_frames_while_closing() {
        // The peer may still send in-flight data after we close (RFC 6455
        // §5.5.1 — recorded: the frames are delivered, not dropped).
        let mut connection = WsConnection::new();
        connection.send_close(1000, "").unwrap();
        let events = feed_events(&mut connection, &TEXT_HELLO);
        assert_eq!(
            events,
            vec![WsEvent::Message(WsMessage::Text("Hello".to_string()))]
        );
        assert_eq!(connection.state(), WsConnectionState::Closing);
    }

    #[test]
    fn should_reject_a_fragmented_message_over_the_size_cap() {
        let mut connection = WsConnection::with_max_message_size(4);
        feed_events(&mut connection, &[0x01, 0x02, b'a', b'b']); // 2 bytes so far.
        let error = connection
            .feed(&[0x80, 0x04, b'c', b'd', b'e', b'f'])
            .expect_err("the cap rides the reassembly");
        assert_eq!(error, WsConnectionError::MessageTooLarge(6));
        assert_eq!(connection.state(), WsConnectionState::Closed);
    }

    #[test]
    fn should_reject_a_single_frame_over_the_size_cap() {
        let mut connection = WsConnection::with_max_message_size(4);
        let error = connection
            .feed(&[0x81, 0x06, b'a', b'b', b'c', b'd', b'e', b'f'])
            .expect_err("the cap rides every message");
        assert_eq!(error, WsConnectionError::MessageTooLarge(6));
    }

    #[test]
    fn should_reject_a_close_payload_over_125_bytes() {
        // RFC 6455 §5.5 — control-frame payloads are at most 125 bytes; the
        // gate rides the boundary where the value enters (the D97 posture).
        let mut connection = WsConnection::new();
        let reason = "x".repeat(124); // 2-byte code + 124 = 126 > 125.
        assert_eq!(
            connection.send_close(1000, &reason),
            Err(WsConnectionError::ClosePayloadTooLong(126))
        );
        // A 123-byte reason rides (2 + 123 = 125 — the limit itself).
        connection.send_close(1000, &"y".repeat(123)).unwrap();
    }

    #[test]
    fn should_buffer_an_incomplete_frame_until_the_rest_arrives() {
        let mut connection = WsConnection::new();
        let events = feed_events(&mut connection, &[0x81, 0x05, b'H', b'e']);
        assert!(events.is_empty()); // The frame is incomplete — buffered.
        assert_eq!(connection.state(), WsConnectionState::Open);
        let events = feed_events(&mut connection, b"llo");
        assert_eq!(
            events,
            vec![WsEvent::Message(WsMessage::Text("Hello".to_string()))]
        );
    }

    #[test]
    fn should_ignore_frames_after_the_close_handshake() {
        let mut connection = WsConnection::new();
        feed_events(&mut connection, &[0x88, 0x00]);
        let events = feed_events(&mut connection, &TEXT_HELLO);
        assert!(events.is_empty());
        assert_eq!(connection.state(), WsConnectionState::Closed);
    }

    #[test]
    fn should_stop_processing_at_a_close_inside_the_buffer() {
        // A close frame completes the handshake mid-buffer — the bytes after
        // it are ignored (the peer's close is its last frame).
        let mut connection = WsConnection::new();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0x88, 0x00]); // Close.
        bytes.extend_from_slice(&TEXT_HELLO); // Text after the close.
        let events = feed_events(&mut connection, &bytes);
        assert_eq!(events, vec![WsEvent::Closed(None)]);
        assert_eq!(connection.state(), WsConnectionState::Closed);
    }

    #[test]
    fn should_track_the_state_transitions() {
        let mut connection = WsConnection::new();
        assert_eq!(connection.state(), WsConnectionState::Open);
        connection.send_close(1000, "").unwrap();
        assert_eq!(connection.state(), WsConnectionState::Closing);
        feed_events(&mut connection, &[0x88, 0x00]);
        assert_eq!(connection.state(), WsConnectionState::Closed);
    }
}
