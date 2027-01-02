//! The standard MCP stdio transport v0 (leg 174 — the charter P1 control
//! surface, D182): newline-delimited JSON-RPC 2.0 over stdin/stdout —
//! the MCP spec's first standard transport. The same `handle_mcp_message`
//! vocabulary rides the shared router (the D49 discipline: one
//! vocabulary, many transports — the localhost line transport (D175)
//! and this transport answer the same messages).
//!
//! The shape: a dedicated reader thread frames stdin's newline-delimited
//! lines into a bounded channel (the `mpsc` discipline — the queue bound
//! rides the message count; the per-line cap rides the shared
//! [`CONTROL_MAX_SESSION_BUFFER`](crate::control::CONTROL_MAX_SESSION_BUFFER));
//! the window's tick pumps the window side (the D100/D175 poll shape —
//! the transport re-arms the loop at the control poll interval while it
//! rides). **stdout carries only the JSON-RPC protocol** — every
//! diagnostic of the transport rides stderr (the stdout contract; the
//! control-plane lifecycle reports moved to stderr in the same leg).
//!
//! The failure bands fail closed honestly (the D26 posture — the window
//! survives): the peer's EOF closes the transport (an unterminated
//! partial line rides no message — the TCP sibling's close posture); a
//! line over the cap closes it (the oversize band); a failed write
//! closes it (the pipe is gone); the reader thread's end closes it (the
//! channel drops). The entry is `--control-stdio` (the flag coexists
//! with `--control`/`--webdriver` — the surfaces bind independently).
//! The window's lifecycle reports (the wgpu probes + the close line +
//! the control-plane bind/accept bands) moved to stderr in the same leg
//! — the window-mode stdout carries only the protocol.
//!
//! The recorded v0 refinements: the stdio-EOF process-exit lifecycle
//! (the MCP stdio shape — the v0 rides the D26 sibling posture: the
//! transport closes, the window lives); the protocol-version
//! negotiation, the Streamable HTTP transport, and the concurrent
//! sessions ride later legs.

use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};

use crate::control::{
    CONTROL_MAX_SESSION_BUFFER, JSONRPC_PARSE_ERROR, handle_mcp_message, jsonrpc_error,
};
use crate::control_json::Json;
use crate::window::WindowApp;

/// The reader channel's bound (the message count — the per-line cap
/// rides the shared [`CONTROL_MAX_SESSION_BUFFER`](crate::control::CONTROL_MAX_SESSION_BUFFER);
/// the bounded-queue discipline: a peer that floods the pipe meets
/// backpressure, not unbounded growth).
pub(crate) const STDIO_CHANNEL_CAPACITY: usize = 64;

/// What the stdio reader thread forwards to the window side: one
/// complete newline-delimited message (the newline stripped), the
/// oversize band (a line over the cap — the transport closes), or the
/// peer's end (EOF — an unterminated partial line rides no message,
/// the TCP sibling's close posture).
#[derive(Debug, PartialEq)]
pub(crate) enum StdioFrame {
    /// One complete message (the newline stripped; empty rides as an
    /// empty message — the lenient framing shape, the pump side skips).
    Line(Vec<u8>),
    /// A message exceeded the buffer cap — the transport closes.
    Oversize,
    /// The peer ended its write side — the transport closes.
    Eof,
}

/// The blocking reader loop (the D66/D100 testability shape — the
/// input rides `impl Read`, the pins ride a `Cursor`): frames stdin's
/// newline-delimited lines into the channel, honoring the per-line cap.
/// Ends at the input's end (the Eof frame), at the cap band (the
/// Oversize frame), or at the receiver's end (the channel drops — the
/// window side closed the transport).
pub(crate) fn read_stdio_lines(input: &mut impl Read, tx: &SyncSender<StdioFrame>, cap: usize) {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = match input.read(&mut chunk) {
            Ok(0) => {
                // The peer ended its write side — the end rides as the
                // Eof frame (the partial line rides no message).
                let _ = tx.send(StdioFrame::Eof);
                return;
            }
            Ok(n) => n,
            // A read failure ends the reader (the channel drops — the
            // window side reports the band honestly).
            Err(_) => return,
        };
        buf.extend_from_slice(&chunk[..n]);
        // Frame the complete lines (the newline stripped).
        let mut start = 0;
        while let Some(pos) = buf[start..].iter().position(|byte| *byte == b'\n') {
            let end = start + pos;
            let line = buf[start..end].to_vec();
            start = end + 1;
            if line.len() > cap {
                // The oversize band — the transport closes (the TCP
                // sibling's cap posture).
                let _ = tx.send(StdioFrame::Oversize);
                return;
            }
            if tx.send(StdioFrame::Line(line)).is_err() {
                // The receiver is gone — the window side closed.
                return;
            }
        }
        buf.drain(..start);
        if buf.len() > cap {
            // The partial line already exceeds the cap — the oversize
            // band fires before any complete line frames.
            let _ = tx.send(StdioFrame::Oversize);
            return;
        }
    }
}

/// The stdio transport v0: the window-side half of the standard MCP
/// stdio transport. Holds the reader channel's receive end; the tick
/// pumps it (the D100/D175 poll shape — the transport re-arms the loop
/// at the control poll interval while it rides).
pub(crate) struct StdioTransport {
    rx: Receiver<StdioFrame>,
}

impl StdioTransport {
    /// Spawns the reader thread over stdin (the named-thread shape;
    /// the spawn failure fails fast — the D36 discipline, the run()'s
    /// bind-band sibling). The diagnostics ride stderr — stdout carries
    /// only the JSON-RPC protocol (the transport's contract).
    pub(crate) fn spawn() -> Result<Self, std::io::Error> {
        let (tx, rx) = mpsc::sync_channel(STDIO_CHANNEL_CAPACITY);
        std::thread::Builder::new()
            .name("rowser-control-stdio".to_owned())
            .spawn(move || {
                let mut stdin = std::io::stdin().lock();
                read_stdio_lines(&mut stdin, &tx, CONTROL_MAX_SESSION_BUFFER);
            })?;
        Ok(Self { rx })
    }

    /// Builds a transport over an injected channel (the test shape —
    /// the D179 injection-seam shape: the pins stand in for the reader
    /// thread; the production shape rides [`Self::spawn`]).
    #[cfg(test)]
    pub(crate) fn from_receiver(rx: Receiver<StdioFrame>) -> Self {
        Self { rx }
    }

    /// Pumps the transport over the tick: drains the pending frames,
    /// dispatches them over the window state through the shared router
    /// (the D49 discipline — one vocabulary, many transports), and
    /// writes the responses to `out` (the protocol writer — stdout in
    /// production; a `Vec` in the pins). `true` closes the transport
    /// (the EOF/oversize bands, a failed write, or the reader's end —
    /// the window survives, the D26 posture).
    pub(crate) fn pump(&mut self, app: &mut WindowApp, out: &mut impl Write) -> bool {
        let mut wrote = false;
        loop {
            match self.rx.try_recv() {
                Ok(StdioFrame::Line(line)) => {
                    // Empty lines ride no message (the lenient framing
                    // shape — the TCP sibling's posture).
                    if line.is_empty() {
                        continue;
                    }
                    let response = match std::str::from_utf8(&line) {
                        Err(_) => Some(jsonrpc_error(
                            Json::Null,
                            JSONRPC_PARSE_ERROR,
                            "the message is not valid UTF-8",
                        )),
                        Ok(msg_text) => match Json::parse(msg_text) {
                            Err(err) => Some(jsonrpc_error(
                                Json::Null,
                                JSONRPC_PARSE_ERROR,
                                &format!("the message is not valid JSON: {err}"),
                            )),
                            Ok(message) => handle_mcp_message(app, &message),
                        },
                    };
                    if let Some(response) = response {
                        let mut bytes = response.to_string().into_bytes();
                        bytes.push(b'\n');
                        if out.write_all(&bytes).is_err() {
                            eprintln!(
                                "rowser-app: the control-stdio write failed; the window survives"
                            );
                            return true;
                        }
                        wrote = true;
                    }
                }
                Ok(StdioFrame::Oversize) => {
                    eprintln!(
                        "rowser-app: the control-stdio message exceeded the buffer cap; closing the transport"
                    );
                    return true;
                }
                Ok(StdioFrame::Eof) => {
                    eprintln!("rowser-app: the control-stdio peer ended; the transport closed");
                    return true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // The reader thread ended without a frame (the
                    // channel dropped) — the transport closes.
                    eprintln!("rowser-app: the control-stdio reader ended; the transport closed");
                    return true;
                }
            }
        }
        if wrote {
            // The protocol writer flushes per pump (the client waits
            // on the response line; the flush failure rides the next
            // pump's write band).
            let _ = out.flush();
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Runs the reader over the input with a fresh channel and collects
    /// the frames (the test shape — the `Cursor` input stands in for
    /// stdin; the reader ends at the input's end).
    fn read_frames(input: &[u8], cap: usize) -> Vec<StdioFrame> {
        let (tx, rx) = mpsc::sync_channel(STDIO_CHANNEL_CAPACITY);
        let mut cursor = input;
        read_stdio_lines(&mut cursor, &tx, cap);
        drop(tx);
        rx.iter().collect()
    }

    #[test]
    fn should_frame_a_complete_line_when_the_reader_runs() {
        let frames = read_frames(b"{\"a\":1}\nsecond line\n", 1024);
        assert_eq!(
            frames,
            vec![
                StdioFrame::Line(b"{\"a\":1}".to_vec()),
                StdioFrame::Line(b"second line".to_vec()),
                StdioFrame::Eof,
            ]
        );
    }

    #[test]
    fn should_ride_eof_and_discard_a_partial_line_when_the_input_ends() {
        // The unterminated partial line rides no message (the TCP
        // sibling's close posture); the end rides as the Eof frame.
        let frames = read_frames(b"partial line without a newline", 1024);
        assert_eq!(frames, vec![StdioFrame::Eof]);
    }

    #[test]
    fn should_flag_an_oversize_complete_line() {
        let mut input = vec![b'a'; 20];
        input.push(b'\n');
        let frames = read_frames(&input, 8);
        assert_eq!(frames, vec![StdioFrame::Oversize]);
    }

    #[test]
    fn should_flag_an_oversize_partial_line() {
        // The partial line grows past the cap without a newline — the
        // oversize band fires before any complete line frames.
        let input = vec![b'a'; 20];
        let frames = read_frames(&input, 8);
        assert_eq!(frames, vec![StdioFrame::Oversize]);
    }

    #[test]
    fn should_carry_a_line_across_read_chunks() {
        // The 4096-byte read chunk splits the line — the reader's buffer
        // carries the partial across reads (the line rides whole).
        let mut input = vec![b'x'; 5000];
        input.push(b'\n');
        let frames = read_frames(&input, 8192);
        assert_eq!(frames.len(), 2);
        match &frames[0] {
            StdioFrame::Line(line) => assert_eq!(line.len(), 5000),
            other => panic!("the line frame rides, got {other:?}"),
        }
        assert_eq!(frames[1], StdioFrame::Eof);
    }

    #[test]
    fn should_frame_an_empty_line_as_an_empty_message() {
        // The empty line frames as an empty message (the lenient
        // framing shape — the pump side skips it, the TCP sibling's
        // posture).
        let frames = read_frames(b"\n", 1024);
        assert_eq!(frames, vec![StdioFrame::Line(Vec::new()), StdioFrame::Eof]);
    }
}
