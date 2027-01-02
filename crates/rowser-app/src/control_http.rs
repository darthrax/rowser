//! The standard MCP Streamable HTTP transport v0 (leg 176 — the charter
//! P1 control surface, D184): the MCP spec's second standard transport —
//! JSON-RPC 2.0 messages over HTTP POST on the localhost `/mcp`
//! endpoint. The same [`handle_mcp_message`](crate::control::handle_mcp_message)
//! router rides (the D49 discipline: one vocabulary, many transports —
//! the localhost line transport (D175), the stdio transport (D182), and
//! this transport answer the same messages).
//!
//! The wire (the MCP Streamable HTTP shape, the v0 subset):
//!
//! - `POST /mcp` — one JSON-RPC message per request body. A response
//!   message (a request carrying an id) rides `200 OK` + the
//!   `application/json` body; a notification (no id) rides
//!   `202 Accepted` with no body (the spec's notification band).
//! - `GET /mcp` — the server-to-client SSE stream: the v0 server offers
//!   none (405 — the spec makes the stream optional; the refinement
//!   rides).
//! - `DELETE /mcp` — session termination: the v0 server assigns no
//!   session ids (405 — the stateless posture; the refinement rides).
//! - Other methods on `/mcp` ride 405; other paths ride 404 (the
//!   honest bands).
//!
//! The message bands fail closed honestly: a body that is not valid
//! UTF-8/JSON rides 400 + the JSON-RPC parse-error envelope (the id
//! rides null — the protocol's band shape); a body that parses but is
//! not a JSON object rides 400 + the invalid-request envelope (the v0
//! shape rides no batch); the router's answers ride 200 (JSON-RPC
//! errors ride in-band per the protocol). The transport's failure bands
//! fail closed honestly (the D26 posture — the window survives): the
//! malformed HTTP request rides 400 + close, the peer's EOF closes
//! after the final flush, the buffer cap closes (the shared
//! [`CONTROL_MAX_SESSION_BUFFER`](crate::control::CONTROL_MAX_SESSION_BUFFER)
//! — the one cap source), the failed write closes.
//!
//! The entry is `--control-http <port>` (the flag coexists with
//! `--control`/`--control-stdio`/`--webdriver` — the surfaces bind
//! independently; the bind failure fails fast — the D36 discipline, the
//! `WindowError::Control` variant's meaning extends to "the control
//! surface failed to start").
//!
//! The recorded v0 refinements: no SSE stream at `GET /mcp` (the server
//! pushes nothing), no session ids (`Mcp-Session-Id` — the stateless
//! posture), no batch support, no protocol-version negotiation (the
//! client's requested version rides unvalidated — the D175 refinement
//! stands), no `Accept` header gate, the endpoint path fixed at `/mcp`,
//! one connection at a time (the D175/D176 v0 posture); the
//! D175/D176/D179/D180/D181/D182 lists stand.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};

use crate::control::{
    CONTROL_MAX_SESSION_BUFFER, JSONRPC_INVALID_REQUEST, JSONRPC_PARSE_ERROR, handle_mcp_message,
    jsonrpc_error,
};
use crate::control_json::Json;
use crate::webdriver_http::{HttpParse, HttpRequest, HttpResponse, parse_request};
use crate::window::WindowApp;

/// The endpoint path the transport answers on (the v0 fixed shape —
/// the endpoint-path configuration rides a refinement).
const CONTROL_HTTP_ENDPOINT: &str = "/mcp";

/// The route gate's outcome: the endpoint's three v0 methods + the
/// honest method/path bands.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HttpMcpRoute {
    /// `POST /mcp` — the message endpoint.
    Message,
    /// `GET /mcp` — the SSE stream endpoint (the v0 server offers none).
    Stream,
    /// `DELETE /mcp` — session termination (the v0 server assigns no
    /// session ids).
    Terminate,
    /// A method the endpoint does not carry rides 405.
    MethodNotAllowed,
    /// A path that is not the endpoint rides 404.
    NotFound,
}

/// Classifies one request's method + target against the endpoint shape
/// (the pure gate — the transport's bands ride the outcome; the pins
/// ride the classification).
pub(crate) fn classify_mcp_route(method: &str, target: &str) -> HttpMcpRoute {
    if target != CONTROL_HTTP_ENDPOINT {
        return HttpMcpRoute::NotFound;
    }
    match method {
        "POST" => HttpMcpRoute::Message,
        "GET" => HttpMcpRoute::Stream,
        "DELETE" => HttpMcpRoute::Terminate,
        _ => HttpMcpRoute::MethodNotAllowed,
    }
}

/// The message body's band: the parse-error band (the body is not valid
/// UTF-8/JSON), the invalid-request band (the body parses but is not a
/// JSON object — the v0 shape rides no batch), or the message band (the
/// router rides the parsed object).
#[derive(Debug, PartialEq)]
pub(crate) enum MessageBand {
    /// The body is not valid UTF-8 or JSON (the -32700 band's message).
    ParseError(String),
    /// The body parses but is not a JSON object (the -32600 band — the
    /// MCP spec: the POST body is one JSON-RPC message object).
    NotAnObject,
    /// The body parses to a JSON object (the router rides).
    Message(Json),
}

/// Classifies one POST body against the message shape (the pure gate —
/// the transport's message bands ride the outcome; the pins ride the
/// classification).
pub(crate) fn classify_message_body(body: &[u8]) -> MessageBand {
    let text = match std::str::from_utf8(body) {
        Ok(text) => text,
        Err(_) => {
            return MessageBand::ParseError("the message is not valid UTF-8".to_owned());
        }
    };
    match Json::parse(text) {
        Err(err) => MessageBand::ParseError(format!("the message is not valid JSON: {err}")),
        Ok(json @ Json::Object(_)) => MessageBand::Message(json),
        Ok(_) => MessageBand::NotAnObject,
    }
}

/// Builds the routing bands' error body (the minimal JSON shape — the
/// message bands ride the JSON-RPC envelope instead).
fn error_body(message: &str) -> Vec<u8> {
    Json::Object(vec![("error".to_owned(), Json::String(message.to_owned()))])
        .to_string()
        .into_bytes()
}

/// One HTTP outcome for the MCP endpoint: the status + the raw body
/// bytes (the message bands ride the JSON-RPC envelope; the routing
/// bands ride the minimal error shape; the 202 band rides no body).
struct HttpMcpOutcome {
    status: u16,
    body: Vec<u8>,
}

/// Handles one parsed request over the window state: the route gate +
/// the message bands (the thin control plane — the router is the D175
/// `handle_mcp_message`, the same one the other transports ride).
fn handle_mcp_http_request(app: &mut WindowApp, request: &HttpRequest) -> HttpMcpOutcome {
    match classify_mcp_route(&request.method, &request.target) {
        HttpMcpRoute::Message => handle_message_body(app, &request.body),
        HttpMcpRoute::Stream => HttpMcpOutcome {
            status: 405,
            body: error_body("the v0 endpoint offers no SSE stream — GET /mcp is not served"),
        },
        HttpMcpRoute::Terminate => HttpMcpOutcome {
            status: 405,
            body: error_body(
                "the v0 endpoint assigns no session ids — DELETE has nothing to terminate",
            ),
        },
        HttpMcpRoute::MethodNotAllowed => HttpMcpOutcome {
            status: 405,
            body: error_body(&format!(
                "the method {} is not allowed at the MCP endpoint",
                request.method
            )),
        },
        HttpMcpRoute::NotFound => HttpMcpOutcome {
            status: 404,
            body: error_body("the path is not the MCP endpoint (/mcp)"),
        },
    }
}

/// The message bands: the body's gates fail closed (400 + the
/// JSON-RPC envelope — the id rides null), the router's answers ride
/// 200 (a response message) or 202 (a notification — no body).
fn handle_message_body(app: &mut WindowApp, body: &[u8]) -> HttpMcpOutcome {
    match classify_message_body(body) {
        MessageBand::ParseError(message) => HttpMcpOutcome {
            status: 400,
            body: jsonrpc_error(Json::Null, JSONRPC_PARSE_ERROR, &message)
                .to_string()
                .into_bytes(),
        },
        MessageBand::NotAnObject => HttpMcpOutcome {
            status: 400,
            body: jsonrpc_error(
                Json::Null,
                JSONRPC_INVALID_REQUEST,
                "the message is not a JSON object",
            )
            .to_string()
            .into_bytes(),
        },
        MessageBand::Message(message) => match handle_mcp_message(app, &message) {
            Some(response) => HttpMcpOutcome {
                status: 200,
                body: response.to_string().into_bytes(),
            },
            None => HttpMcpOutcome {
                status: 202,
                body: Vec::new(),
            },
        },
    }
}

/// The Streamable HTTP MCP transport listener v0: the localhost HTTP
/// listener carrying the MCP endpoint. One active connection at a time
/// (the v0 shape — the D175/D176 posture; pending connections ride the
/// kernel backlog — the concurrent-connections refinement). The
/// listener is caller-driven (the tick pumps it — the D100/D175 shape);
/// every failing step reports and the window survives (the D26
/// posture).
pub(crate) struct ControlHttpListener {
    listener: TcpListener,
    connection: Option<ControlHttpConnection>,
    local_addr: SocketAddr,
}

/// One connection: the peer stream + its read/write buffers (the read
/// buffer rides the incremental HTTP frame scan; the write buffer
/// carries the serialized responses across partial writes — the
/// WebDriver sibling shape).
struct ControlHttpConnection {
    stream: TcpStream,
    read_buf: Vec<u8>,
    write_buf: Vec<u8>,
}

impl ControlHttpListener {
    /// Binds the loopback listener (port zero rides the kernel's
    /// ephemeral allocation — the D67 bind-then-drop shape).
    /// Non-blocking from the start: the tick pumps it (the D100 shape).
    pub(crate) fn bind(port: u16) -> Result<Self, std::io::Error> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        listener.set_nonblocking(true)?;
        let local_addr = listener.local_addr()?;
        Ok(Self {
            listener,
            connection: None,
            local_addr,
        })
    }

    /// The bound local address (the run() report shape).
    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Pumps the listener over the tick: accepts a pending connection
    /// (when none rides) and reads/frames/dispatches/writes the active
    /// connection's requests. Report-and-continue (the D26 posture —
    /// the listener owns its failure bands; the window survives).
    pub(crate) fn pump(&mut self, app: &mut WindowApp) {
        if self.connection.is_none() {
            self.accept_pending();
        }
        let Some(mut connection) = self.connection.take() else {
            return;
        };
        let closed = pump_connection(&mut connection, app);
        if !closed {
            self.connection = Some(connection);
        }
    }

    /// Accepts one pending connection (the first claims the connection
    /// — the v0 single-connection shape; the rest ride the kernel
    /// backlog until the next pump).
    fn accept_pending(&mut self) {
        match self.listener.accept() {
            Ok((stream, addr)) => {
                if stream.set_nonblocking(true).is_err() {
                    eprintln!(
                        "rowser-app: the control-http connection's non-blocking set failed; the window survives"
                    );
                    return;
                }
                // The lifecycle report rides stderr (the diagnostics
                // band — the leg-174 stdout contract).
                eprintln!("rowser-app: control-http session accepted from {addr}");
                self.connection = Some(ControlHttpConnection {
                    stream,
                    read_buf: Vec::new(),
                    write_buf: Vec::new(),
                });
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {}
            Err(err) => {
                eprintln!(
                    "rowser-app: the control-http accept failed ({err}); the window survives"
                );
            }
        }
    }
}

/// Pumps one connection: reads the pending bytes, frames the complete
/// HTTP requests (the keep-alive loop — every complete request in the
/// buffer rides before the wait), dispatches them over the window state
/// through the shared router, and flushes the queued responses. `true`
/// closes the connection (the EOF band, a failed step, the buffer cap,
/// or the client's `Connection: close` — the window survives).
fn pump_connection(connection: &mut ControlHttpConnection, app: &mut WindowApp) -> bool {
    // The read band: drain the pending bytes (bounded by the cap).
    let mut peer_closed = false;
    let mut buf = [0u8; 4096];
    loop {
        match connection.stream.read(&mut buf) {
            Ok(0) => {
                // The peer ended its write side — the connection closes
                // after the final flush (the write band below).
                peer_closed = true;
                break;
            }
            Ok(n) => {
                connection.read_buf.extend_from_slice(&buf[..n]);
                if connection.read_buf.len() > CONTROL_MAX_SESSION_BUFFER {
                    eprintln!(
                        "rowser-app: the control-http connection exceeded the buffer cap; closing"
                    );
                    return true;
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => break,
            Err(err) => {
                eprintln!(
                    "rowser-app: the control-http connection read failed ({err}); the window survives"
                );
                return true;
            }
        }
    }
    // The frame band: the complete HTTP requests (the keep-alive loop).
    // A malformed request rides the 400 + the close band; the client's
    // `Connection: close` rides the close-after-flush shape.
    let mut close_after_flush = false;
    loop {
        match parse_request(&connection.read_buf) {
            HttpParse::Incomplete => break,
            HttpParse::Invalid(err) => {
                let outcome = HttpMcpOutcome {
                    status: 400,
                    body: error_body(&format!("the request is malformed: {err}")),
                };
                queue_response(connection, outcome, true);
                connection.read_buf.clear();
                close_after_flush = true;
                break;
            }
            HttpParse::Complete { request, consumed } => {
                connection.read_buf.drain(..consumed);
                let outcome = handle_mcp_http_request(app, &request);
                queue_response(connection, outcome, request.connection_close);
                if request.connection_close {
                    close_after_flush = true;
                    break;
                }
            }
        }
    }
    // The write band: flush the queued responses (a partial write keeps
    // the remainder for the next pump).
    while !connection.write_buf.is_empty() {
        match connection.stream.write(&connection.write_buf) {
            Ok(n) if n > 0 => {
                connection.write_buf.drain(..n);
            }
            Ok(_) => break,
            Err(err) if err.kind() == ErrorKind::WouldBlock => break,
            Err(err) => {
                eprintln!(
                    "rowser-app: the control-http connection write failed ({err}); the window survives"
                );
                return true;
            }
        }
    }
    peer_closed || close_after_flush
}

/// Serializes one outcome into the connection's write buffer (the
/// `close` flag rides the `Connection` header).
fn queue_response(connection: &mut ControlHttpConnection, outcome: HttpMcpOutcome, close: bool) {
    let response = HttpResponse {
        status: outcome.status,
        body: outcome.body,
    };
    connection
        .write_buf
        .extend_from_slice(&response.to_bytes(close));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_classify_the_mcp_route_shapes() {
        // The v0 route gate: the endpoint's three methods + the honest
        // method/path bands (the WebDriver classify sibling shape).
        assert_eq!(classify_mcp_route("POST", "/mcp"), HttpMcpRoute::Message);
        assert_eq!(classify_mcp_route("GET", "/mcp"), HttpMcpRoute::Stream);
        assert_eq!(
            classify_mcp_route("DELETE", "/mcp"),
            HttpMcpRoute::Terminate
        );
        assert_eq!(
            classify_mcp_route("PUT", "/mcp"),
            HttpMcpRoute::MethodNotAllowed
        );
        assert_eq!(
            classify_mcp_route("HEAD", "/mcp"),
            HttpMcpRoute::MethodNotAllowed
        );
        assert_eq!(classify_mcp_route("GET", "/nope"), HttpMcpRoute::NotFound);
        assert_eq!(
            classify_mcp_route("POST", "/mcp/extra"),
            HttpMcpRoute::NotFound
        );
        assert_eq!(classify_mcp_route("GET", "mcp"), HttpMcpRoute::NotFound);
        assert_eq!(classify_mcp_route("GET", "/MCP"), HttpMcpRoute::NotFound);
        assert_eq!(classify_mcp_route("GET", ""), HttpMcpRoute::NotFound);
    }

    #[test]
    fn should_classify_an_object_body_as_the_message_band() {
        // A JSON object body rides the router (the JSON-RPC message).
        match classify_message_body(b"{\"jsonrpc\":\"2.0\",\"method\":\"ping\"}") {
            MessageBand::Message(json) => {
                assert_eq!(json.get("method"), Some(&Json::String("ping".to_owned())));
            }
            other => panic!("the message band rides, got {other:?}"),
        }
    }

    #[test]
    fn should_classify_a_malformed_body_as_the_parse_band() {
        // Not JSON at all → the -32700 band's message.
        match classify_message_body(b"not json") {
            MessageBand::ParseError(message) => {
                assert!(message.contains("not valid JSON"), "got {message}");
            }
            other => panic!("the parse band rides, got {other:?}"),
        }
        // Not UTF-8 → the same band (the stdio transport's sibling).
        match classify_message_body(&[0xff, 0xfe]) {
            MessageBand::ParseError(message) => {
                assert!(message.contains("not valid UTF-8"), "got {message}");
            }
            other => panic!("the parse band rides, got {other:?}"),
        }
        // An empty body is not valid JSON → the parse band.
        match classify_message_body(b"") {
            MessageBand::ParseError(_) => {}
            other => panic!("the parse band rides, got {other:?}"),
        }
    }

    #[test]
    fn should_classify_a_non_object_body_as_the_invalid_request_band() {
        // The v0 shape rides no batch: a JSON array/string/number rides
        // the -32600 band (the MCP spec: the POST body must be one
        // JSON-RPC message object).
        for body in ["[1,2]", "\"text\"", "42", "true", "null"] {
            assert_eq!(
                classify_message_body(body.as_bytes()),
                MessageBand::NotAnObject,
                "the non-object body {body} rides the invalid-request band"
            );
        }
    }

    #[test]
    fn should_build_the_error_body_when_the_route_band_rides() {
        // The routing bands' body: the minimal JSON error shape.
        let body = error_body("the band message");
        let json = Json::parse(std::str::from_utf8(&body).expect("the body is UTF-8"))
            .expect("the body is JSON");
        assert_eq!(
            json.get("error"),
            Some(&Json::String("the band message".to_owned()))
        );
    }

    #[test]
    fn should_bind_the_loopback_listener_when_the_port_is_zero() {
        // The bind shape (the WebDriver sibling pin): port zero rides
        // the kernel's ephemeral allocation; the address is loopback.
        let listener = ControlHttpListener::bind(0).expect("the bind succeeds");
        assert!(listener.local_addr().ip().is_loopback());
        assert!(listener.local_addr().port() > 0);
    }
}
