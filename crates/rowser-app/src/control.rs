//! The agent control surface v0 (leg 167 — the charter P1 MCP/WebDriver
//! control plane, D49): the MCP JSON-RPC framing + the command vocabulary
//! over the shell seams. The control plane is a **thin plane over the
//! existing shell APIs, not a parallel code path** (the D49 discipline):
//! every command rides the same seam a user's interaction rides (the
//! navigate command rides the omnibox entry body; the tab commands ride
//! the D162 tab seams; the evaluate command rides the D55 realm seam).
//!
//! The v0 command vocabulary: navigate / evaluate / state / new_tab /
//! close_tab / switch_tab / list_tabs. The framing is JSON-RPC 2.0 with
//! the MCP method surface (`initialize` / `ping` / `tools/list` /
//! `tools/call`); the transport (the localhost line listener + the tick
//! pump + the `--control` entry) rides the second commit of this leg.
//!
//! The posture is fail-closed (the D56/D57 discipline): malformed
//! messages ride JSON-RPC error responses (the -32700/-32600/-32601/
//! -32602 taxonomy), tool-level argument gates ride the MCP `isError`
//! result content (the tool ran and reported failure), and unknown tools
//! ride -32602. Notifications (a valid request shape without an id) ride
//! no response (the JSON-RPC shape; v0 notifications carry no side
//! effects).
//!
//! v0 recorded refinements: no MCP standard transports (stdio /
//! Streamable HTTP — the localhost line protocol rides until they do);
//! no protocol-version negotiation; the remaining charter nouns (input
//! injection, DOM/screenshot capture, downloads, preferences) ride
//! later legs. The WebDriver endpoint (the charter's second mandated
//! surface) rides its own module (`crate::webdriver`, leg 168 — D176).

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use rowser_net::Url;
use rowser_script::ScriptValue;

use crate::control_json::Json;
use crate::window::WindowApp;

/// The MCP protocol version the v0 surface answers with (the recorded
/// negotiation refinement: the client's requested version rides
/// unvalidated until the negotiation leg).
pub(crate) const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

/// The JSON-RPC 2.0 error codes the surface rides (the parse error rides
/// the transport's framing band).
pub(crate) const JSONRPC_PARSE_ERROR: i64 = -32700;
pub(crate) const JSONRPC_INVALID_REQUEST: i64 = -32600;
pub(crate) const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const JSONRPC_INVALID_PARAMS: i64 = -32602;

/// The v0 tool vocabulary (the names `tools/list` advertises and
/// `tools/call` dispatches).
const TOOLS: [&str; 7] = [
    "navigate",
    "evaluate",
    "state",
    "new_tab",
    "close_tab",
    "switch_tab",
    "list_tabs",
];

/// Whether `name` is a known v0 tool.
pub(crate) fn is_known_tool(name: &str) -> bool {
    TOOLS.contains(&name)
}

/// The `tools/list` payload: one descriptor per v0 tool (name +
/// description + the minimal JSON-Schema input shape).
pub(crate) fn tool_definitions() -> Vec<Json> {
    vec![
        tool(
            "navigate",
            "Navigates the window to a URL (the omnibox entry seam).",
            object_schema(&[("url", "string", "the URL to navigate to")], &["url"]),
        ),
        tool(
            "evaluate",
            "Evaluates a JavaScript snippet in the presented page's realm and returns the value.",
            object_schema(
                &[("script", "string", "the JavaScript source to evaluate")],
                &["script"],
            ),
        ),
        tool(
            "state",
            "Reads the window state: the document URL, the tab title, the tab count, and the active index.",
            object_schema(&[], &[]),
        ),
        tool(
            "new_tab",
            "Opens a fresh tab and switches to it.",
            object_schema(&[], &[]),
        ),
        tool(
            "close_tab",
            "Closes the tab at the index (the strip never empties).",
            object_schema(
                &[("index", "integer", "the zero-based tab index")],
                &["index"],
            ),
        ),
        tool(
            "switch_tab",
            "Switches to the tab at the index.",
            object_schema(
                &[("index", "integer", "the zero-based tab index")],
                &["index"],
            ),
        ),
        tool(
            "list_tabs",
            "Lists the tab labels and the active index.",
            object_schema(&[], &[]),
        ),
    ]
}

/// Builds one tool descriptor.
fn tool(name: &str, description: &str, schema: Json) -> Json {
    Json::Object(vec![
        ("name".to_owned(), Json::String(name.to_owned())),
        (
            "description".to_owned(),
            Json::String(description.to_owned()),
        ),
        ("inputSchema".to_owned(), schema),
    ])
}

/// Builds the minimal JSON-Schema object shape (type + properties +
/// required).
fn object_schema(properties: &[(&str, &str, &str)], required: &[&str]) -> Json {
    Json::Object(vec![
        ("type".to_owned(), Json::String("object".to_owned())),
        (
            "properties".to_owned(),
            Json::Object(
                properties
                    .iter()
                    .map(|(name, kind, description)| {
                        (
                            (*name).to_owned(),
                            Json::Object(vec![
                                ("type".to_owned(), Json::String((*kind).to_owned())),
                                (
                                    "description".to_owned(),
                                    Json::String((*description).to_owned()),
                                ),
                            ]),
                        )
                    })
                    .collect(),
            ),
        ),
        (
            "required".to_owned(),
            Json::Array(
                required
                    .iter()
                    .map(|name| Json::String((*name).to_owned()))
                    .collect(),
            ),
        ),
    ])
}

/// A parsed control command (the argument gates ride [`parse_command`];
/// the execution rides [`dispatch_command`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ControlCommand {
    /// Navigate to a URL.
    Navigate { url: String },
    /// Evaluate a JavaScript snippet.
    Evaluate { script: String },
    /// Read the window state.
    State,
    /// Open a fresh tab.
    NewTab,
    /// Close the tab at the index.
    CloseTab { index: u64 },
    /// Switch to the tab at the index.
    SwitchTab { index: u64 },
    /// List the tab labels.
    ListTabs,
}

/// Parses one tool call's arguments into a command (the per-tool gates
/// fail closed with the harness-facing message; an unlisted name fails
/// closed too — the router gates unknown names earlier).
pub(crate) fn parse_command(name: &str, arguments: &Json) -> Result<ControlCommand, String> {
    match name {
        "navigate" => Ok(ControlCommand::Navigate {
            url: navigate_arguments(arguments)?,
        }),
        "evaluate" => Ok(ControlCommand::Evaluate {
            script: evaluate_arguments(arguments)?,
        }),
        "state" => Ok(ControlCommand::State),
        "new_tab" => Ok(ControlCommand::NewTab),
        "close_tab" => Ok(ControlCommand::CloseTab {
            index: tab_index_arguments(name, arguments)?,
        }),
        "switch_tab" => Ok(ControlCommand::SwitchTab {
            index: tab_index_arguments(name, arguments)?,
        }),
        "list_tabs" => Ok(ControlCommand::ListTabs),
        _ => Err(format!("the tool {name} is not known")),
    }
}

/// The navigate gate: a non-empty, parseable URL string.
fn navigate_arguments(arguments: &Json) -> Result<String, String> {
    let url = arguments
        .get("url")
        .and_then(Json::as_str)
        .ok_or_else(|| "the navigate command requires a string \"url\" argument".to_owned())?;
    if url.is_empty() {
        return Err("the navigate url is empty".to_owned());
    }
    if Url::parse(url).is_err() {
        return Err(format!("the navigate url {url:?} does not parse"));
    }
    Ok(url.to_owned())
}

/// The evaluate gate: a script string (the empty snippet evaluates to
/// `undefined` — the realm's shape; the gate does not second-guess it).
fn evaluate_arguments(arguments: &Json) -> Result<String, String> {
    arguments
        .get("script")
        .and_then(Json::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "the evaluate command requires a string \"script\" argument".to_owned())
}

/// The tab-index gate: a whole, non-negative number.
fn tab_index_arguments(name: &str, arguments: &Json) -> Result<u64, String> {
    arguments
        .get("index")
        .and_then(Json::as_u64)
        .ok_or_else(|| format!("the {name} command requires a whole-number \"index\" argument"))
}

/// Maps a realm value onto the JSON surface (the D55 v0 seam: objects
/// and functions ride `null` — the recorded refinement; non-finite
/// numbers serialize as `null` — the `JSON.stringify` posture).
pub(crate) fn script_value_to_json(value: &ScriptValue) -> Json {
    match value {
        ScriptValue::Undefined => Json::Null,
        ScriptValue::Null => Json::Null,
        ScriptValue::Boolean(flag) => Json::Bool(*flag),
        ScriptValue::Number(number) => Json::Number(*number),
        ScriptValue::String(text) => Json::String(text.clone()),
        ScriptValue::Opaque => Json::Null,
    }
}

/// Builds a JSON-RPC 2.0 success envelope.
pub(crate) fn jsonrpc_result(id: Json, result: Json) -> Json {
    Json::Object(vec![
        ("jsonrpc".to_owned(), Json::String("2.0".to_owned())),
        ("id".to_owned(), id),
        ("result".to_owned(), result),
    ])
}

/// Builds a JSON-RPC 2.0 error envelope.
pub(crate) fn jsonrpc_error(id: Json, code: i64, message: &str) -> Json {
    Json::Object(vec![
        ("jsonrpc".to_owned(), Json::String("2.0".to_owned())),
        ("id".to_owned(), id),
        (
            "error".to_owned(),
            Json::Object(vec![
                ("code".to_owned(), Json::Number(code as f64)),
                ("message".to_owned(), Json::String(message.to_owned())),
            ]),
        ),
    ])
}

/// Builds the MCP `tools/call` result envelope (the text content + the
/// `isError` flag — the tool ran and reported, or failed its gates).
fn tool_call_result(text: &str, is_error: bool) -> Json {
    Json::Object(vec![
        (
            "content".to_owned(),
            Json::Array(vec![Json::Object(vec![
                ("type".to_owned(), Json::String("text".to_owned())),
                ("text".to_owned(), Json::String(text.to_owned())),
            ])]),
        ),
        ("isError".to_owned(), Json::Bool(is_error)),
    ])
}

/// The `initialize` result (the v0 shape: the protocol version, the
/// tools capability, and the server identity).
fn initialize_result() -> Json {
    Json::Object(vec![
        (
            "protocolVersion".to_owned(),
            Json::String(MCP_PROTOCOL_VERSION.to_owned()),
        ),
        (
            "capabilities".to_owned(),
            Json::Object(vec![("tools".to_owned(), Json::Object(vec![]))]),
        ),
        (
            "serverInfo".to_owned(),
            Json::Object(vec![
                ("name".to_owned(), Json::String("rowser".to_owned())),
                (
                    "version".to_owned(),
                    Json::String(env!("CARGO_PKG_VERSION").to_owned()),
                ),
            ]),
        ),
    ])
}

/// Handles one parsed MCP message (the router): `Some` rides the
/// response envelope, `None` rides a notification (the JSON-RPC shape —
/// a valid request without an id).
pub(crate) fn handle_mcp_message(app: &mut WindowApp, message: &Json) -> Option<Json> {
    // The response id: a string or number echoes; an absent or null id
    // rides the notification path (the recorded v0 posture).
    let id = match message.get("id") {
        Some(Json::String(_) | Json::Number(_)) => message.get("id").cloned(),
        _ => None,
    };
    let method = message.get("method").and_then(Json::as_str);
    let version_ok = message.get("jsonrpc").and_then(Json::as_str) == Some("2.0");
    let Some(method) = method else {
        // No method: an invalid request — the id rides Null when absent.
        return Some(jsonrpc_error(
            id.unwrap_or(Json::Null),
            JSONRPC_INVALID_REQUEST,
            "the message carries no method",
        ));
    };
    if !version_ok {
        return Some(jsonrpc_error(
            id.unwrap_or(Json::Null),
            JSONRPC_INVALID_REQUEST,
            "the message is not a JSON-RPC 2.0 message",
        ));
    }
    // A valid request shape without an id is a notification: no response
    // (the v0 notifications carry no side effects).
    let id = id?;
    match method {
        "initialize" => Some(jsonrpc_result(id, initialize_result())),
        "ping" => Some(jsonrpc_result(id, Json::Object(vec![]))),
        "tools/list" => Some(jsonrpc_result(
            id,
            Json::Object(vec![("tools".to_owned(), Json::Array(tool_definitions()))]),
        )),
        "tools/call" => handle_tools_call(app, &id, message),
        _ => Some(jsonrpc_error(
            id,
            JSONRPC_METHOD_NOT_FOUND,
            &format!("the method {method} is not supported"),
        )),
    }
}

/// The `tools/call` branch: the params gates ride -32602 (the protocol
/// level), the tool's own argument gates ride the `isError` content.
fn handle_tools_call(app: &mut WindowApp, id: &Json, message: &Json) -> Option<Json> {
    let Some(params) = message.get("params") else {
        return Some(jsonrpc_error(
            id.clone(),
            JSONRPC_INVALID_PARAMS,
            "the tools/call request carries no params",
        ));
    };
    let Some(name) = params.get("name").and_then(Json::as_str) else {
        return Some(jsonrpc_error(
            id.clone(),
            JSONRPC_INVALID_PARAMS,
            "the tools/call params carry no tool name",
        ));
    };
    // Absent arguments ride the empty object (the no-argument tools).
    let default_arguments = Json::Object(Vec::new());
    let arguments = params.get("arguments").unwrap_or(&default_arguments);
    if !matches!(arguments, Json::Object(_)) {
        return Some(jsonrpc_error(
            id.clone(),
            JSONRPC_INVALID_PARAMS,
            "the tools/call arguments are not an object",
        ));
    }
    if !is_known_tool(name) {
        return Some(jsonrpc_error(
            id.clone(),
            JSONRPC_INVALID_PARAMS,
            &format!("the tool {name} is not known"),
        ));
    }
    match parse_command(name, arguments).and_then(|command| dispatch_command(app, command)) {
        Ok(result) => Some(jsonrpc_result(
            id.clone(),
            tool_call_result(&result.to_string(), false),
        )),
        Err(err) => Some(jsonrpc_result(id.clone(), tool_call_result(&err, true))),
    }
}

/// Executes one parsed command over the window state (the thin control
/// plane: every command rides the seam a user's interaction rides — the
/// D49 discipline). The `Err` message rides the MCP `isError` content.
pub(crate) fn dispatch_command(
    app: &mut WindowApp,
    command: ControlCommand,
) -> Result<Json, String> {
    match command {
        ControlCommand::Navigate { url } => {
            if app.navigation.is_none() {
                return Err("the window has no navigation surface".to_owned());
            }
            // The omnibox entry body (the D159 shared shape): the parse
            // gate above keeps the search fallback unreachable (a
            // harness contract is a URL, not a query).
            app.navigate_omnibox_entry(&url);
            Ok(Json::Object(vec![("url".to_owned(), Json::String(url))]))
        }
        ControlCommand::Evaluate { script } => {
            let engine = app
                .script
                .as_mut()
                .ok_or("the presented page has no script surface")?;
            match engine.evaluate(&script) {
                Ok(value) => Ok(Json::Object(vec![(
                    "result".to_owned(),
                    script_value_to_json(&value),
                )])),
                Err(err) => Err(err.to_string()),
            }
        }
        ControlCommand::State => Ok(Json::Object(vec![
            (
                "url".to_owned(),
                app.base_url
                    .as_ref()
                    .map(|url| Json::String(url.to_string()))
                    .unwrap_or(Json::Null),
            ),
            ("title".to_owned(), Json::String(app.live_tab_label())),
            ("tabs".to_owned(), Json::Number(app.tabs.len() as f64)),
            ("active_tab".to_owned(), Json::Number(app.active_tab as f64)),
        ])),
        ControlCommand::NewTab => {
            app.new_tab();
            Ok(tab_state(app))
        }
        ControlCommand::CloseTab { index } => {
            if index >= app.tabs.len() as u64 {
                return Err(format!(
                    "the tab index {index} is out of range ({} tabs)",
                    app.tabs.len()
                ));
            }
            app.close_tab(index as usize);
            Ok(tab_state(app))
        }
        ControlCommand::SwitchTab { index } => {
            if index >= app.tabs.len() as u64 {
                return Err(format!(
                    "the tab index {index} is out of range ({} tabs)",
                    app.tabs.len()
                ));
            }
            app.switch_tab(index as usize);
            Ok(tab_state(app))
        }
        ControlCommand::ListTabs => Ok(Json::Object(vec![
            (
                "tabs".to_owned(),
                Json::Array(app.tab_labels().into_iter().map(Json::String).collect()),
            ),
            ("active_tab".to_owned(), Json::Number(app.active_tab as f64)),
        ])),
    }
}

/// The tab commands' post-state (the count + the active index).
fn tab_state(app: &WindowApp) -> Json {
    Json::Object(vec![
        ("tabs".to_owned(), Json::Number(app.tabs.len() as f64)),
        ("active_tab".to_owned(), Json::Number(app.active_tab as f64)),
    ])
}

/// The control-plane poll interval (leg 167 — the D100 WS_PUMP_INTERVAL
/// sibling): while the surface rides, the tick re-arms at this interval —
/// the v0 shape has no socket readiness notification, so the loop polls
/// the listener at a fixed cadence (the recorded refinement).
pub(crate) const CONTROL_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// The per-session read-buffer cap (leg 167 — the AGENTS.md payload-size
/// bound): a session whose buffer exceeds it fails closed (the session
/// closes; the window survives — the D26 posture).
pub(crate) const CONTROL_MAX_SESSION_BUFFER: usize = 1 << 20;

/// The control-plane transport v0 (leg 167 — the charter P1 control
/// surface, D49): the localhost line listener. Newline-delimited
/// JSON-RPC 2.0 over a 127.0.0.1 TCP connection — one active session at
/// a time (the v0 shape; pending connections ride the kernel backlog
/// until the session ends — the recorded refinement: concurrent sessions
/// ride a later leg). The listener is caller-driven (the tick pumps it —
/// the D100 shape); every failing step reports and the window survives
/// (the D26 posture).
pub(crate) struct ControlListener {
    listener: TcpListener,
    session: Option<ControlSession>,
    local_addr: SocketAddr,
}

/// One control-plane session: the peer stream + its read/write buffers
/// (the read buffer rides the frame scan — a partial message buffers
/// until its newline; the write buffer carries queued responses across
/// partial writes).
struct ControlSession {
    stream: TcpStream,
    read_buf: Vec<u8>,
    write_buf: Vec<u8>,
}

impl ControlListener {
    /// Binds the loopback listener (port zero rides the kernel's
    /// ephemeral allocation — the D67 bind-then-drop shape).
    /// Non-blocking from the start: the tick pumps it (the D100 shape).
    pub(crate) fn bind(port: u16) -> Result<Self, std::io::Error> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        listener.set_nonblocking(true)?;
        let local_addr = listener.local_addr()?;
        Ok(Self {
            listener,
            session: None,
            local_addr,
        })
    }

    /// The bound local address (the run() report shape).
    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Pumps the listener over the tick: accepts a pending session
    /// (when none rides) and reads/frames/dispatches/writes the active
    /// session's messages. Report-and-continue (the D26 posture — the
    /// listener owns its failure bands; the window survives).
    pub(crate) fn pump(&mut self, app: &mut WindowApp) {
        if self.session.is_none() {
            self.accept_pending();
        }
        let Some(mut session) = self.session.take() else {
            return;
        };
        let closed = pump_session(&mut session, app);
        if !closed {
            self.session = Some(session);
        }
    }

    /// Accepts one pending connection (the first claims the session —
    /// the v0 single-session shape; the rest ride the kernel backlog
    /// until the next pump).
    fn accept_pending(&mut self) {
        match self.listener.accept() {
            Ok((stream, addr)) => {
                if stream.set_nonblocking(true).is_err() {
                    eprintln!(
                        "rowser-app: the control session's non-blocking set failed; the window survives"
                    );
                    return;
                }
                println!("rowser-app: control surface session accepted from {addr}");
                self.session = Some(ControlSession {
                    stream,
                    read_buf: Vec::new(),
                    write_buf: Vec::new(),
                });
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {}
            Err(err) => {
                eprintln!(
                    "rowser-app: the control surface accept failed ({err}); the window survives"
                );
            }
        }
    }
}

/// Pumps one session: reads the pending bytes, frames the complete
/// newline-delimited messages, dispatches them over the window state,
/// and flushes the queued responses. `true` closes the session (the EOF
/// band, a failed step, or the buffer cap — the window survives).
fn pump_session(session: &mut ControlSession, app: &mut WindowApp) -> bool {
    // The read band: drain the pending bytes (bounded by the cap).
    let mut peer_closed = false;
    let mut buf = [0u8; 4096];
    loop {
        match session.stream.read(&mut buf) {
            Ok(0) => {
                // The peer ended its write side — the session closes
                // after the final flush (the write band below).
                peer_closed = true;
                break;
            }
            Ok(n) => {
                session.read_buf.extend_from_slice(&buf[..n]);
                if session.read_buf.len() > CONTROL_MAX_SESSION_BUFFER {
                    eprintln!("rowser-app: the control session exceeded the buffer cap; closing");
                    return true;
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => break,
            Err(err) => {
                eprintln!(
                    "rowser-app: the control session read failed ({err}); the window survives"
                );
                return true;
            }
        }
    }
    // The frame band: complete newline-delimited messages. A malformed
    // line rides the -32700 parse error; a valid notification rides no
    // response (the JSON-RPC shape).
    let mut processed = 0;
    while let Some(offset) = session.read_buf[processed..]
        .iter()
        .position(|byte| *byte == b'\n')
    {
        let end = processed + offset;
        let line = &session.read_buf[processed..end];
        processed = end + 1;
        // Empty lines ride no message (the lenient framing shape).
        if line.is_empty() {
            continue;
        }
        let response = match std::str::from_utf8(line) {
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
            session
                .write_buf
                .extend_from_slice(response.to_string().as_bytes());
            session.write_buf.push(b'\n');
        }
    }
    session.read_buf.drain(..processed);
    // The write band: flush the queued responses (a partial write keeps
    // the remainder for the next pump).
    while !session.write_buf.is_empty() {
        match session.stream.write(&session.write_buf) {
            Ok(n) if n > 0 => {
                session.write_buf.drain(..n);
            }
            Ok(_) => break,
            Err(err) if err.kind() == ErrorKind::WouldBlock => break,
            Err(err) => {
                eprintln!(
                    "rowser-app: the control session write failed ({err}); the window survives"
                );
                return true;
            }
        }
    }
    peer_closed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_list_the_v0_tools_when_definitions_are_read() {
        let tools = tool_definitions();
        assert_eq!(tools.len(), TOOLS.len());
        let names: Vec<&str> = tools
            .iter()
            .map(|tool| {
                tool.get("name")
                    .and_then(Json::as_str)
                    .expect("a name rides")
            })
            .collect();
        assert_eq!(names, TOOLS);
        for tool in &tools {
            assert!(tool.get("description").and_then(Json::as_str).is_some());
            let schema = tool.get("inputSchema").expect("a schema rides");
            assert_eq!(schema.get("type"), Some(&Json::String("object".to_owned())));
            assert!(schema.get("properties").is_some());
            assert!(schema.get("required").is_some());
        }
        // The navigate schema requires the url.
        let navigate = &tools[0];
        let required = navigate
            .get("inputSchema")
            .and_then(|schema| schema.get("required"))
            .and_then(Json::as_array)
            .expect("required rides");
        assert_eq!(required, &[Json::String("url".to_owned())]);
    }

    #[test]
    fn should_know_the_tool_vocabulary_when_names_are_checked() {
        for name in TOOLS {
            assert!(is_known_tool(name), "{name} is known");
        }
        assert!(!is_known_tool("bogus"));
        assert!(!is_known_tool(""));
        assert!(!is_known_tool("Navigate"));
    }

    #[test]
    fn should_parse_commands_when_arguments_ride() {
        let navigate = Json::parse(r#"{"url":"https://control.example/"}"#).expect("parses");
        assert_eq!(
            parse_command("navigate", &navigate).expect("the gate passes"),
            ControlCommand::Navigate {
                url: "https://control.example/".to_owned()
            }
        );
        let evaluate = Json::parse(r#"{"script":"1+1"}"#).expect("parses");
        assert_eq!(
            parse_command("evaluate", &evaluate).expect("the gate passes"),
            ControlCommand::Evaluate {
                script: "1+1".to_owned()
            }
        );
        let close = Json::parse(r#"{"index":2}"#).expect("parses");
        assert_eq!(
            parse_command("close_tab", &close).expect("the gate passes"),
            ControlCommand::CloseTab { index: 2 }
        );
        let switch = Json::parse(r#"{"index":0}"#).expect("parses");
        assert_eq!(
            parse_command("switch_tab", &switch).expect("the gate passes"),
            ControlCommand::SwitchTab { index: 0 }
        );
    }

    #[test]
    fn should_accept_absent_arguments_when_stateful_commands_ride() {
        let empty = Json::Object(Vec::new());
        assert_eq!(
            parse_command("state", &empty).expect("the gate passes"),
            ControlCommand::State
        );
        assert_eq!(
            parse_command("new_tab", &empty).expect("the gate passes"),
            ControlCommand::NewTab
        );
        assert_eq!(
            parse_command("list_tabs", &empty).expect("the gate passes"),
            ControlCommand::ListTabs
        );
    }

    #[test]
    fn should_fail_closed_when_navigate_arguments_are_invalid() {
        let cases = [
            r#"{}"#,
            r#"{"url":3}"#,
            r#"{"url":""}"#,
            r#"{"url":"not a url"}"#,
        ];
        for case in cases {
            let arguments = Json::parse(case).expect("parses");
            assert!(
                parse_command("navigate", &arguments).is_err(),
                "{case} must fail closed"
            );
        }
    }

    #[test]
    fn should_fail_closed_when_evaluate_arguments_are_invalid() {
        let cases = [r#"{}"#, r#"{"script":true}"#, r#"{"script":[]}"#];
        for case in cases {
            let arguments = Json::parse(case).expect("parses");
            assert!(
                parse_command("evaluate", &arguments).is_err(),
                "{case} must fail closed"
            );
        }
    }

    #[test]
    fn should_fail_closed_when_tab_index_arguments_are_invalid() {
        let cases = [
            r#"{}"#,
            r#"{"index":"0"}"#,
            r#"{"index":1.5}"#,
            r#"{"index":-1}"#,
        ];
        for case in cases {
            let arguments = Json::parse(case).expect("parses");
            assert!(
                parse_command("close_tab", &arguments).is_err(),
                "{case} must fail closed"
            );
            assert!(
                parse_command("switch_tab", &arguments).is_err(),
                "{case} must fail closed"
            );
        }
    }

    #[test]
    fn should_report_unknown_tools_when_parse_meets_an_unlisted_name() {
        let empty = Json::Object(Vec::new());
        assert!(parse_command("bogus", &empty).is_err());
    }

    #[test]
    fn should_map_script_values_when_the_seam_serializes() {
        assert_eq!(script_value_to_json(&ScriptValue::Undefined), Json::Null);
        assert_eq!(script_value_to_json(&ScriptValue::Null), Json::Null);
        assert_eq!(
            script_value_to_json(&ScriptValue::Boolean(true)),
            Json::Bool(true)
        );
        assert_eq!(
            script_value_to_json(&ScriptValue::Number(2.5)),
            Json::Number(2.5)
        );
        assert_eq!(
            script_value_to_json(&ScriptValue::String("x".to_owned())),
            Json::String("x".to_owned())
        );
        assert_eq!(script_value_to_json(&ScriptValue::Opaque), Json::Null);
    }

    #[test]
    fn should_build_jsonrpc_envelopes_when_responses_are_built() {
        let result = jsonrpc_result(Json::Number(1.0), Json::Bool(true));
        assert_eq!(result.get("jsonrpc"), Some(&Json::String("2.0".to_owned())));
        assert_eq!(result.get("id"), Some(&Json::Number(1.0)));
        assert_eq!(result.get("result"), Some(&Json::Bool(true)));
        let error = jsonrpc_error(Json::Null, JSONRPC_METHOD_NOT_FOUND, "nope");
        let error_obj = error.get("error").expect("an error rides");
        assert_eq!(error_obj.get("code"), Some(&Json::Number(-32601.0)));
        assert_eq!(
            error_obj.get("message"),
            Some(&Json::String("nope".to_owned()))
        );
    }

    #[test]
    fn should_build_a_tool_result_when_the_content_rides() {
        let result = tool_call_result("{\"ok\":true}", false);
        let content = result
            .get("content")
            .and_then(Json::as_array)
            .expect("content rides");
        assert_eq!(content.len(), 1);
        assert_eq!(
            content[0].get("type"),
            Some(&Json::String("text".to_owned()))
        );
        assert_eq!(
            content[0].get("text"),
            Some(&Json::String("{\"ok\":true}".to_owned()))
        );
        assert_eq!(result.get("isError"), Some(&Json::Bool(false)));
    }

    #[test]
    fn should_bind_the_loopback_listener_when_the_port_is_zero() {
        // Port zero rides the kernel's ephemeral allocation (the D67
        // bind-then-drop shape): the loopback bind + the reported
        // address pin the v0 transport's bind band.
        let listener = ControlListener::bind(0).expect("the loopback bind succeeds");
        let addr = listener.local_addr();
        assert_eq!(addr.ip().to_string(), "127.0.0.1");
        assert!(addr.port() > 0, "the ephemeral port rides");
    }
}
