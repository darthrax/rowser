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
//! v0 recorded refinements: no MCP standard transports (Streamable HTTP
//! rides a refinement — the localhost line protocol + the leg-174
//! stdio transport ride until it does); no protocol-version negotiation;
//! the remaining charter nouns
//! (DOM/screenshot capture) ride later legs. The WebDriver endpoint
//! (the charter's second mandated surface) rides its own module
//! (`crate::webdriver`, leg 168 — D176).
//!
//! The control plane v1 (leg 171 — D179) extends the vocabulary with
//! the remaining pure-glue D8 nouns: input injection (the `input` tool
//! — text/key/click over the window's injection seams), downloads
//! (the store seams), and preferences (the settings seams). The DOM
//! capture noun landed at leg 172 (D180 — the `dom` tool over the
//! `rowser-dom` serializer); the screenshot capture noun landed at leg
//! 173 (D181 — the `screenshot` tool over the presented framebuffer —
//! the windowed pipeline rasterizes into the CPU-side buffer, so the
//! capture rides `encode_png` with no GPU readback).

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use rowser_net::Url;
use rowser_net::base64_encode;
use rowser_script::ScriptValue;
use rowser_storage::Download;
use winit::event::MouseButton;
use winit::keyboard::{Key, NamedKey};

use crate::control_json::Json;
use crate::window::{DOWNLOAD_LISTING_LIMIT, SETTINGS_KEYS, WindowApp};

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
/// `tools/call` dispatches). The v1 extension (leg 171 — D179) rides
/// the remaining pure-glue D8 nouns: input injection + downloads +
/// preferences. The v2 extension (leg 172 — D180) adds the DOM capture
/// noun (`dom`). The v3 extension (leg 173 — D181) adds the screenshot
/// capture noun (`screenshot`).
const TOOLS: [&str; 16] = [
    "navigate",
    "evaluate",
    "state",
    "dom",
    "screenshot",
    "new_tab",
    "close_tab",
    "switch_tab",
    "list_tabs",
    "input",
    "list_downloads",
    "delete_download",
    "clear_downloads",
    "list_preferences",
    "set_preference",
    "remove_preference",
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
            "dom",
            "Reads the presented page's DOM as an HTML string (the app's presented document tree — realm-fresh across script mutations, the D83 snapshot shape).",
            object_schema(&[], &[]),
        ),
        tool(
            "screenshot",
            "Captures the presented window frame as a base64-encoded PNG (the app's presented framebuffer — the last rasterized frame; the width and height ride alongside).",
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
        tool(
            "input",
            "Injects input into the presented window: text (one character-event per character), a named key (the enter/escape/tab/backspace/delete/arrow/home/end/page token vocabulary), or a mouse click at window coordinates (the left/right/middle buttons).",
            object_schema(
                &[
                    ("type", "string", "the input kind: text, key, or click"),
                    ("text", "string", "the text to type (the text kind)"),
                    ("key", "string", "the named-key token (the key kind)"),
                    ("x", "integer", "the window x coordinate (the click kind)"),
                    ("y", "integer", "the window y coordinate (the click kind)"),
                    (
                        "button",
                        "string",
                        "the mouse button: left (default), right, or middle (the click kind)",
                    ),
                ],
                &["type"],
            ),
        ),
        tool(
            "list_downloads",
            "Lists the recorded downloads (the download store's vocabulary).",
            object_schema(&[], &[]),
        ),
        tool(
            "delete_download",
            "Deletes the download with the given id.",
            object_schema(&[("id", "string", "the download's id")], &["id"]),
        ),
        tool(
            "clear_downloads",
            "Deletes every recorded download.",
            object_schema(&[], &[]),
        ),
        tool(
            "list_preferences",
            "Lists the known preferences (the settings vocabulary) with their stored values (null when unset).",
            object_schema(&[], &[]),
        ),
        tool(
            "set_preference",
            "Sets a known preference to a non-empty value (the trimmed value rides; an empty value fails closed — use remove_preference to clear).",
            object_schema(
                &[
                    ("key", "string", "the preference key"),
                    ("value", "string", "the non-empty preference value"),
                ],
                &["key", "value"],
            ),
        ),
        tool(
            "remove_preference",
            "Removes a known preference (the absent key rides as a no-op — the store's idempotent shape).",
            object_schema(&[("key", "string", "the preference key")], &["key"]),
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
    /// Capture the presented document as an HTML string.
    Dom,
    /// Capture the presented window frame as a base64-encoded PNG.
    Screenshot,
    /// Open a fresh tab.
    NewTab,
    /// Close the tab at the index.
    CloseTab { index: u64 },
    /// Switch to the tab at the index.
    SwitchTab { index: u64 },
    /// List the tab labels.
    ListTabs,
    /// Inject text as one character-event per character.
    InputText { text: String },
    /// Inject one named key event.
    InputKey { key: Key },
    /// Inject one mouse press at window coordinates.
    Click { x: u64, y: u64, button: MouseButton },
    /// List the recorded downloads.
    ListDownloads,
    /// Delete the download with the given id.
    DeleteDownload { id: String },
    /// Delete every recorded download.
    ClearDownloads,
    /// List the known preferences.
    ListPreferences,
    /// Set a known preference.
    SetPreference { key: String, value: String },
    /// Remove a known preference.
    RemovePreference { key: String },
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
        "dom" => Ok(ControlCommand::Dom),
        "screenshot" => Ok(ControlCommand::Screenshot),
        "new_tab" => Ok(ControlCommand::NewTab),
        "close_tab" => Ok(ControlCommand::CloseTab {
            index: tab_index_arguments(name, arguments)?,
        }),
        "switch_tab" => Ok(ControlCommand::SwitchTab {
            index: tab_index_arguments(name, arguments)?,
        }),
        "list_tabs" => Ok(ControlCommand::ListTabs),
        "input" => parse_input_arguments(arguments),
        "list_downloads" => Ok(ControlCommand::ListDownloads),
        "delete_download" => Ok(ControlCommand::DeleteDownload {
            id: download_id_arguments(arguments)?,
        }),
        "clear_downloads" => Ok(ControlCommand::ClearDownloads),
        "list_preferences" => Ok(ControlCommand::ListPreferences),
        "set_preference" => {
            let (key, value) = preference_set_arguments(arguments)?;
            Ok(ControlCommand::SetPreference { key, value })
        }
        "remove_preference" => Ok(ControlCommand::RemovePreference {
            key: preference_key_arguments("remove_preference", arguments)?,
        }),
        _ => Err(format!("the tool {name} is not known")),
    }
}

/// The input gate (leg 171 — D179): the shared body grammar the MCP
/// `input` tool's arguments and the WebDriver `/input` body ride (one
/// gate, both surfaces — the D49 thin-control-plane discipline).
///
/// The shape: `{"type":"text","text":...}` / `{"type":"key","key":...}` /
/// `{"type":"click","x":...,"y":...,"button":...}` (the button defaults
/// to left). Everything fails closed (the D56/D57 posture).
pub(crate) fn parse_input_arguments(arguments: &Json) -> Result<ControlCommand, String> {
    let kind = arguments
        .get("type")
        .and_then(Json::as_str)
        .ok_or_else(|| "the input command requires a string \"type\" argument".to_owned())?;
    match kind {
        "text" => {
            let text = arguments
                .get("text")
                .and_then(Json::as_str)
                .ok_or_else(|| {
                    "the input text command requires a string \"text\" argument".to_owned()
                })?;
            if text.is_empty() {
                return Err("the input text is empty".to_owned());
            }
            Ok(ControlCommand::InputText {
                text: text.to_owned(),
            })
        }
        "key" => {
            let token = arguments.get("key").and_then(Json::as_str).ok_or_else(|| {
                "the input key command requires a string \"key\" argument".to_owned()
            })?;
            let key = named_key_for_token(token).ok_or_else(|| {
                format!(
                    "the input key {token:?} is not known — the vocabulary: {}",
                    named_key_vocabulary().join(", ")
                )
            })?;
            Ok(ControlCommand::InputKey { key })
        }
        "click" => {
            let x = arguments.get("x").and_then(Json::as_u64).ok_or_else(|| {
                "the input click command requires a whole-number \"x\" argument".to_owned()
            })?;
            let y = arguments.get("y").and_then(Json::as_u64).ok_or_else(|| {
                "the input click command requires a whole-number \"y\" argument".to_owned()
            })?;
            let button = match arguments.get("button") {
                None => MouseButton::Left,
                Some(value) => {
                    let token = value.as_str().ok_or_else(|| {
                        "the input click command requires a string \"button\" argument".to_owned()
                    })?;
                    match token.to_ascii_lowercase().as_str() {
                        "left" => MouseButton::Left,
                        "right" => MouseButton::Right,
                        "middle" => MouseButton::Middle,
                        _ => {
                            return Err(format!(
                                "the input button {token:?} is not known — the vocabulary: left, right, middle"
                            ));
                        }
                    }
                }
            };
            Ok(ControlCommand::Click { x, y, button })
        }
        _ => Err(format!(
            "the input type {kind:?} is not known — the vocabulary: text, key, click"
        )),
    }
}

/// The named-key vocabulary tokens (the input key shape's gate —
/// space rides the text shape, not this vocabulary).
const NAMED_KEY_TOKENS: [&str; 13] = [
    "enter",
    "escape",
    "tab",
    "backspace",
    "delete",
    "arrowup",
    "arrowdown",
    "arrowleft",
    "arrowright",
    "home",
    "end",
    "pageup",
    "pagedown",
];

/// The vocabulary's join shape (the fail-closed message rides it).
fn named_key_vocabulary() -> Vec<&'static str> {
    NAMED_KEY_TOKENS.to_vec()
}

/// Maps one case-insensitive token onto the named key (the v0
/// vocabulary; `None` on an unlisted token).
fn named_key_for_token(token: &str) -> Option<Key> {
    let named = match token.to_ascii_lowercase().as_str() {
        "enter" => NamedKey::Enter,
        "escape" => NamedKey::Escape,
        "tab" => NamedKey::Tab,
        "backspace" => NamedKey::Backspace,
        "delete" => NamedKey::Delete,
        "arrowup" => NamedKey::ArrowUp,
        "arrowdown" => NamedKey::ArrowDown,
        "arrowleft" => NamedKey::ArrowLeft,
        "arrowright" => NamedKey::ArrowRight,
        "home" => NamedKey::Home,
        "end" => NamedKey::End,
        "pageup" => NamedKey::PageUp,
        "pagedown" => NamedKey::PageDown,
        _ => return None,
    };
    Some(Key::Named(named))
}

/// The delete-download gate: a non-empty id string.
fn download_id_arguments(arguments: &Json) -> Result<String, String> {
    let id = arguments.get("id").and_then(Json::as_str).ok_or_else(|| {
        "the delete_download command requires a string \"id\" argument".to_owned()
    })?;
    if id.is_empty() {
        return Err("the delete_download id is empty".to_owned());
    }
    Ok(id.to_owned())
}

/// The preference-key gate: a known settings key (the C11 v0
/// vocabulary — the settings page's key set).
fn preference_key_arguments(name: &str, arguments: &Json) -> Result<String, String> {
    let key = arguments
        .get("key")
        .and_then(Json::as_str)
        .ok_or_else(|| format!("the {name} command requires a string \"key\" argument"))?;
    if !SETTINGS_KEYS.iter().any(|(known, _)| *known == key) {
        let known: Vec<&str> = SETTINGS_KEYS.iter().map(|(known, _)| *known).collect();
        return Err(format!(
            "the preference {key:?} is not known — the vocabulary: {}",
            known.join(", ")
        ));
    }
    Ok(key.to_owned())
}

/// The set-preference gate: a known key + a non-empty value (the
/// trimmed value rides — the D160 form's normalization shape; an empty
/// value fails closed toward `remove_preference`).
fn preference_set_arguments(arguments: &Json) -> Result<(String, String), String> {
    let key = preference_key_arguments("set_preference", arguments)?;
    let value = arguments
        .get("value")
        .and_then(Json::as_str)
        .ok_or_else(|| {
            "the set_preference command requires a string \"value\" argument".to_owned()
        })?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(
            "the set_preference value is empty — use remove_preference to clear a preference"
                .to_owned(),
        );
    }
    Ok((key, trimmed.to_owned()))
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
        ControlCommand::Dom => {
            // The DOM capture noun (leg 172 — D180): the app's presented
            // document tree rides the D83 snapshot's realm-fresh mirror;
            // the serializer is the parser's pure inverse walk.
            let page = app.page.as_ref().ok_or("the window presents no document")?;
            Ok(Json::Object(vec![(
                "html".to_owned(),
                Json::String(page.document().to_html()),
            )]))
        }
        ControlCommand::Screenshot => {
            // The screenshot capture noun (leg 173 — D181): the app's
            // presented framebuffer rides as the capture source — the
            // windowed pipeline rasterizes into the CPU-side buffer (the
            // wgpu renderer uploads it), so the capture rides the PNG
            // encoder with no GPU readback; the D49 thin-plane shape
            // (the capture reads what the window presents, not a parallel
            // raster).
            let png = rowser_render::encode_png(&app.framebuffer)
                .map_err(|err| format!("the PNG encoder failed: {err}"))?;
            Ok(Json::Object(vec![
                ("png".to_owned(), Json::String(base64_encode(&png))),
                (
                    "width".to_owned(),
                    Json::Number(f64::from(app.framebuffer.width())),
                ),
                (
                    "height".to_owned(),
                    Json::Number(f64::from(app.framebuffer.height())),
                ),
            ]))
        }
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
        ControlCommand::InputText { text } => {
            app.inject_text(&text);
            Ok(injected_ack())
        }
        ControlCommand::InputKey { key } => {
            app.inject_key(&key);
            Ok(injected_ack())
        }
        ControlCommand::Click { x, y, button } => {
            app.inject_click(x, y, button);
            Ok(injected_ack())
        }
        ControlCommand::ListDownloads => {
            let store = control_store(app)?;
            let downloads = store
                .downloads(DOWNLOAD_LISTING_LIMIT)
                .map_err(|err| err.to_string())?;
            Ok(Json::Object(vec![(
                "downloads".to_owned(),
                Json::Array(downloads.iter().map(download_to_json).collect()),
            )]))
        }
        ControlCommand::DeleteDownload { id } => {
            let store = control_store(app)?;
            // The unknown id fails closed (the harness contract: the
            // shelf's row-delete rides a known id; the control plane
            // reports an unlisted one honestly — the D26 posture).
            if store
                .download(&id)
                .map_err(|err| err.to_string())?
                .is_none()
            {
                return Err(format!("the download {id:?} is not known"));
            }
            store.remove_download(&id).map_err(|err| err.to_string())?;
            Ok(Json::Object(vec![("removed".to_owned(), Json::String(id))]))
        }
        ControlCommand::ClearDownloads => {
            let store = control_store(app)?;
            store.clear_downloads().map_err(|err| err.to_string())?;
            Ok(Json::Object(vec![("cleared".to_owned(), Json::Bool(true))]))
        }
        ControlCommand::ListPreferences => {
            let store = control_store(app)?;
            let mut entries = Vec::new();
            for (key, _) in SETTINGS_KEYS {
                let value = store.get_setting(key).map_err(|err| err.to_string())?;
                entries.push((
                    (*key).to_owned(),
                    value.map(Json::String).unwrap_or(Json::Null),
                ));
            }
            Ok(Json::Object(entries))
        }
        ControlCommand::SetPreference { key, value } => {
            let store = control_store(app)?;
            store
                .set_setting(&key, &value)
                .map_err(|err| err.to_string())?;
            Ok(Json::Object(vec![
                ("key".to_owned(), Json::String(key)),
                ("value".to_owned(), Json::String(value)),
            ]))
        }
        ControlCommand::RemovePreference { key } => {
            let store = control_store(app)?;
            // The store's remove is idempotent (the absent key rides as
            // a no-op — the D147 clear shape's sibling).
            store.remove_setting(&key).map_err(|err| err.to_string())?;
            Ok(Json::Object(vec![(
                "removed".to_owned(),
                Json::String(key),
            )]))
        }
    }
}

/// The storage gate (the downloads + preferences commands' shared
/// posture): a window without a profile store fails closed honestly
/// (the D26 report-and-continue shape — the command reports, the
/// window survives).
fn control_store(app: &WindowApp) -> Result<&rowser_storage::Storage, String> {
    app.storage
        .as_ref()
        .ok_or_else(|| "the window carries no storage surface".to_owned())
}

/// The input commands' uniform acknowledgment (the effect rides the
/// window's observable state — the e2e pins carry the shape).
fn injected_ack() -> Json {
    Json::Object(vec![("injected".to_owned(), Json::Bool(true))])
}

/// Maps one recorded download onto the JSON surface (the store's own
/// state vocabulary rides — [`Download`] the D142 data shape).
fn download_to_json(download: &Download) -> Json {
    Json::Object(vec![
        ("id".to_owned(), Json::String(download.id.clone())),
        ("url".to_owned(), Json::String(download.url.clone())),
        (
            "filename".to_owned(),
            Json::String(download.filename.clone()),
        ),
        (
            "state".to_owned(),
            Json::String(download.state.as_str().to_owned()),
        ),
        (
            "bytes_received".to_owned(),
            Json::Number(download.bytes_received as f64),
        ),
        (
            "total_bytes".to_owned(),
            download
                .total_bytes
                .map(|total| Json::Number(total as f64))
                .unwrap_or(Json::Null),
        ),
        (
            "created_at_ms".to_owned(),
            Json::Number(download.created_at_ms as f64),
        ),
        (
            "completed_at_ms".to_owned(),
            download
                .completed_at_ms
                .map(|completed| Json::Number(completed as f64))
                .unwrap_or(Json::Null),
        ),
    ])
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
                // The lifecycle reports ride stderr (the diagnostics
                // band — every other window report rides it; the
                // leg-174 stdio transport reserves stdout for the
                // JSON-RPC protocol when the surfaces coexist).
                eprintln!("rowser-app: control surface session accepted from {addr}");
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
    use winit::event::MouseButton;
    use winit::keyboard::{Key, NamedKey};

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
        // The DOM capture tool (leg 172 — D180) rides the absent shape:
        // the capture reads the presented document, no arguments gate.
        assert_eq!(
            parse_command("dom", &empty).expect("the gate passes"),
            ControlCommand::Dom
        );
        // The screenshot capture tool (leg 173 — D181) rides the absent
        // shape: the capture reads the presented framebuffer, no
        // arguments gate.
        assert_eq!(
            parse_command("screenshot", &empty).expect("the gate passes"),
            ControlCommand::Screenshot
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
    fn should_parse_input_commands_when_the_shapes_ride() {
        // The text shape (leg 171 — D179).
        let text = Json::parse(r#"{"type":"text","text":"hello"}"#).expect("parses");
        assert_eq!(
            parse_command("input", &text).expect("the gate passes"),
            ControlCommand::InputText {
                text: "hello".to_owned()
            }
        );
        // The key shape rides the case-insensitive token vocabulary.
        let key = Json::parse(r#"{"type":"key","key":"Enter"}"#).expect("parses");
        assert_eq!(
            parse_command("input", &key).expect("the gate passes"),
            ControlCommand::InputKey {
                key: Key::Named(NamedKey::Enter)
            }
        );
        // The click shape: the button defaults to left; the token folds
        // case-insensitively.
        let click = Json::parse(r#"{"type":"click","x":10,"y":20}"#).expect("parses");
        assert_eq!(
            parse_command("input", &click).expect("the gate passes"),
            ControlCommand::Click {
                x: 10,
                y: 20,
                button: MouseButton::Left
            }
        );
        let right =
            Json::parse(r#"{"type":"click","x":1,"y":2,"button":"RIGHT"}"#).expect("parses");
        assert_eq!(
            parse_command("input", &right).expect("the gate passes"),
            ControlCommand::Click {
                x: 1,
                y: 2,
                button: MouseButton::Right
            }
        );
    }

    #[test]
    fn should_map_every_named_key_token_when_the_vocabulary_rides() {
        let vocabulary = [
            ("enter", NamedKey::Enter),
            ("escape", NamedKey::Escape),
            ("tab", NamedKey::Tab),
            ("backspace", NamedKey::Backspace),
            ("delete", NamedKey::Delete),
            ("arrowup", NamedKey::ArrowUp),
            ("arrowdown", NamedKey::ArrowDown),
            ("arrowleft", NamedKey::ArrowLeft),
            ("arrowright", NamedKey::ArrowRight),
            ("home", NamedKey::Home),
            ("end", NamedKey::End),
            ("pageup", NamedKey::PageUp),
            ("pagedown", NamedKey::PageDown),
        ];
        for (token, expected) in vocabulary {
            assert_eq!(
                named_key_for_token(token),
                Some(Key::Named(expected)),
                "{token} rides"
            );
            // The case folds ride.
            assert_eq!(
                named_key_for_token(&token.to_uppercase()),
                Some(Key::Named(expected)),
                "{token} folds case-insensitively"
            );
        }
        assert!(named_key_for_token("bogus").is_none());
        assert!(named_key_for_token("").is_none());
        // Space rides the text shape, not the key vocabulary.
        assert!(named_key_for_token(" ").is_none());
    }

    #[test]
    fn should_fail_closed_when_input_arguments_are_invalid() {
        let cases = [
            r#"{}"#,                              // no type
            r#"{"type":"bogus"}"#,                // unknown kind
            r#"{"type":3}"#,                      // non-string kind
            r#"{"type":"text"}"#,                 // no text
            r#"{"type":"text","text":3}"#,        // non-string text
            r#"{"type":"text","text":""}"#,       // empty text
            r#"{"type":"key"}"#,                  // no key
            r#"{"type":"key","key":3}"#,          // non-string key
            r#"{"type":"key","key":"bogus"}"#,    // unknown token
            r#"{"type":"click"}"#,                // no coordinates
            r#"{"type":"click","x":10}"#,         // no y
            r#"{"type":"click","y":20}"#,         // no x
            r#"{"type":"click","x":1.5,"y":2}"#,  // fractional x
            r#"{"type":"click","x":-1,"y":2}"#,   // negative x
            r#"{"type":"click","x":"10","y":2}"#, // non-number x
            r#"{"type":"click","x":1,"y":2,"button":"bogus"}"#,
            r#"{"type":"click","x":1,"y":2,"button":3}"#,
        ];
        for case in cases {
            let arguments = Json::parse(case).expect("parses");
            assert!(
                parse_command("input", &arguments).is_err(),
                "{case} must fail closed"
            );
        }
    }

    #[test]
    fn should_parse_download_and_preference_commands_when_the_gates_pass() {
        let empty = Json::Object(Vec::new());
        assert_eq!(
            parse_command("list_downloads", &empty).expect("the gate passes"),
            ControlCommand::ListDownloads
        );
        assert_eq!(
            parse_command("clear_downloads", &empty).expect("the gate passes"),
            ControlCommand::ClearDownloads
        );
        assert_eq!(
            parse_command("list_preferences", &empty).expect("the gate passes"),
            ControlCommand::ListPreferences
        );
        let delete = Json::parse(r#"{"id":"01HZDOWNLOAD"}"#).expect("parses");
        assert_eq!(
            parse_command("delete_download", &delete).expect("the gate passes"),
            ControlCommand::DeleteDownload {
                id: "01HZDOWNLOAD".to_owned()
            }
        );
        let set = Json::parse(r#"{"key":"theme","value":"dark"}"#).expect("parses");
        assert_eq!(
            parse_command("set_preference", &set).expect("the gate passes"),
            ControlCommand::SetPreference {
                key: "theme".to_owned(),
                value: "dark".to_owned()
            }
        );
        let remove = Json::parse(r#"{"key":"theme"}"#).expect("parses");
        assert_eq!(
            parse_command("remove_preference", &remove).expect("the gate passes"),
            ControlCommand::RemovePreference {
                key: "theme".to_owned()
            }
        );
    }

    #[test]
    fn should_fail_closed_when_download_and_preference_arguments_are_invalid() {
        let delete_cases = [r#"{}"#, r#"{"id":3}"#, r#"{"id":""}"#];
        for case in delete_cases {
            let arguments = Json::parse(case).expect("parses");
            assert!(
                parse_command("delete_download", &arguments).is_err(),
                "{case} must fail closed"
            );
        }
        let set_cases = [
            r#"{}"#,                            // no key
            r#"{"key":"bogus","value":"x"}"#,   // unknown preference
            r#"{"key":"theme"}"#,               // no value
            r#"{"key":"theme","value":""}"#,    // empty value
            r#"{"key":"theme","value":"   "}"#, // whitespace-only value
            r#"{"key":"theme","value":3}"#,     // non-string value
        ];
        for case in set_cases {
            let arguments = Json::parse(case).expect("parses");
            assert!(
                parse_command("set_preference", &arguments).is_err(),
                "{case} must fail closed"
            );
        }
        let remove_cases = [r#"{}"#, r#"{"key":"bogus"}"#];
        for case in remove_cases {
            let arguments = Json::parse(case).expect("parses");
            assert!(
                parse_command("remove_preference", &arguments).is_err(),
                "{case} must fail closed"
            );
        }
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
