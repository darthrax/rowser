//! The WebDriver endpoint v0 (leg 168 — the charter P1 control plane,
//! D49/D176 — features.md D8): the WebDriver-compatible automation
//! endpoint, the second mandated surface beside the MCP server (D175).
//!
//! The wire: the W3C WebDriver classic JSON wire protocol over a
//! from-scratch minimal HTTP/1.1 codec ([`crate::webdriver_http`]) on
//! the localhost line listener shape (the D175 `ControlListener`
//! sibling — the tick pump, the single connection at a time, the buffer
//! cap, the EOF/RST close bands, the report-and-continue D26 posture).
//!
//! The plane stays **thin over the existing shell APIs, not a parallel
//! code path** (the D49 discipline): every command rides the seam a
//! user's interaction rides — navigate rides the D159 omnibox entry,
//! the script execution rides the D55 realm evaluate, the window
//! commands ride the D162 tab seams — through the shared
//! [`crate::control::dispatch_command`] vocabulary.
//!
//! The v0 command set: `GET /status`, `POST /session`,
//! `DELETE /session/{id}`, `GET|POST /session/{id}/url`,
//! `GET /session/{id}/title`, `POST /session/{id}/execute/sync`,
//! `GET /session/{id}/window/handles`, `GET|POST|DELETE
//! /session/{id}/window[/new]`. The control plane v1 (leg 171 — D179)
//! extends it with `POST /session/{id}/input` — the input-injection
//! route whose body rides the shared input grammar the MCP `input`
//! tool's arguments ride (one gate, both surfaces — the D49
//! discipline). The v3 extension (leg 173 — D181) adds the W3C
//! screenshot command `GET /session/{id}/screenshot` — the value
//! rides the base64 PNG over the shared capture seam the MCP
//! `screenshot` tool rides (one capture body, both surfaces). The v6
//! extension (leg 177 — D185) adds the downloads + preferences routes
//! — `GET /session/{id}/downloads`,
//! `POST /session/{id}/downloads/delete`,
//! `POST /session/{id}/downloads/clear`,
//! `GET /session/{id}/preferences`,
//! `POST /session/{id}/preferences/set`,
//! `POST /session/{id}/preferences/remove` — the mutation bodies ride
//! the shared MCP tool gate (the `parse_command` vocabulary — one
//! gate, both surfaces; the `/input` shape extends) over the shared
//! dispatch vocabulary; the storage commands ride the app-level
//! storage seam and skip the window-handle validation (the MCP
//! surface's posture — the two surfaces cannot drift). Window
//! handles are the D162 tab-index strings (the model is index-based —
//! the stable-handle shape rides a recorded refinement); sessions
//! track the current handle and validate it per command (a dangling
//! handle fails closed `no such window`).
//!
//! The error taxonomy follows the WebDriver shape: the `value.error`
//! code + the `message` + the empty `stacktrace`, with the v0 status
//! mapping (400 invalid argument / 404 unknown command + no such
//! session + no such window / 405 method not allowed / 500 javascript
//! error + unknown error).
//!
//! v0 recorded refinements: no capability matching (the session echo
//! rides as given); no `arguments` binding on `execute/sync` (a
//! non-empty args list fails closed); the session ids ride as an
//! ephemeral monotonic counter; one connection at a time; no element
//! commands (the D8 nouns ride later legs — input injection landed at
//! leg 171, D179; screenshot capture landed at leg 173, D181;
//! downloads + preferences landed at leg 177, D185); the
//! navigation rides fire-and-forget (the D159 entry converges on the
//! tick). The `/input` route is the endpoint's recorded non-W3C shape
//! (the W3C Actions API rides a refinement); the downloads +
//! preferences routes are the endpoint's recorded non-W3C shapes too
//! (the W3C classic protocol carries neither noun — the route tokens
//! ride the MCP tool vocabulary).

use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use rowser_net::Url;

use crate::control::{ControlCommand, dispatch_command, parse_command, parse_input_arguments};
use crate::control_json::Json;
use crate::webdriver_http::{HttpParse, HttpRequest, HttpResponse, parse_request};
use crate::window::WindowApp;

/// The status message the v0 endpoint answers with.
const WEBDRIVER_MESSAGE: &str = "rowser webdriver v0";

// The WebDriver error codes (the v0 set — the W3C shape).
const ERR_INVALID_ARGUMENT: &str = "invalid argument";
const ERR_UNKNOWN_COMMAND: &str = "unknown command";
const ERR_NO_SUCH_SESSION: &str = "no such session";
const ERR_NO_SUCH_WINDOW: &str = "no such window";
const ERR_METHOD_NOT_ALLOWED: &str = "method not allowed";
const ERR_JAVASCRIPT_ERROR: &str = "javascript error";
const ERR_UNKNOWN_ERROR: &str = "unknown error";

/// One WebDriver error (the code + the message; the status rides the
/// code's v0 mapping).
#[derive(Clone, Debug)]
pub(crate) struct WdError {
    code: &'static str,
    message: String,
}

impl WdError {
    /// The invalid-argument gate (400).
    pub(crate) fn invalid_argument(message: impl Into<String>) -> Self {
        Self {
            code: ERR_INVALID_ARGUMENT,
            message: message.into(),
        }
    }

    /// The unknown-command band (404).
    pub(crate) fn unknown_command(message: impl Into<String>) -> Self {
        Self {
            code: ERR_UNKNOWN_COMMAND,
            message: message.into(),
        }
    }

    /// The no-such-session band (404).
    pub(crate) fn no_such_session(message: impl Into<String>) -> Self {
        Self {
            code: ERR_NO_SUCH_SESSION,
            message: message.into(),
        }
    }

    /// The no-such-window band (404).
    pub(crate) fn no_such_window(message: impl Into<String>) -> Self {
        Self {
            code: ERR_NO_SUCH_WINDOW,
            message: message.into(),
        }
    }

    /// The method-not-allowed band (405).
    pub(crate) fn method_not_allowed(message: impl Into<String>) -> Self {
        Self {
            code: ERR_METHOD_NOT_ALLOWED,
            message: message.into(),
        }
    }

    /// The javascript-error band (500 — the script ran and threw).
    pub(crate) fn javascript_error(message: impl Into<String>) -> Self {
        Self {
            code: ERR_JAVASCRIPT_ERROR,
            message: message.into(),
        }
    }

    /// The unknown-error band (500 — the deterministic fallback).
    pub(crate) fn unknown_error(message: impl Into<String>) -> Self {
        Self {
            code: ERR_UNKNOWN_ERROR,
            message: message.into(),
        }
    }

    /// The HTTP status the code rides (the v0 mapping).
    pub(crate) fn status(&self) -> u16 {
        match self.code {
            ERR_INVALID_ARGUMENT => 400,
            ERR_UNKNOWN_COMMAND | ERR_NO_SUCH_SESSION | ERR_NO_SUCH_WINDOW => 404,
            ERR_METHOD_NOT_ALLOWED => 405,
            _ => 500,
        }
    }

    /// The error's response envelope (the `value.error` + the
    /// `message` + the empty `stacktrace` shape).
    pub(crate) fn to_response(&self) -> WdOutcome {
        let value = Json::Object(vec![
            ("error".to_owned(), Json::String(self.code.to_owned())),
            ("message".to_owned(), Json::String(self.message.clone())),
            ("stacktrace".to_owned(), Json::String(String::new())),
        ]);
        WdOutcome {
            status: self.status(),
            body: Json::Object(vec![("value".to_owned(), value)]),
        }
    }
}

impl fmt::Display for WdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

/// The success envelope (`{"value": ...}` — the 200 shape).
fn value_response(value: Json) -> WdOutcome {
    WdOutcome {
        status: 200,
        body: Json::Object(vec![("value".to_owned(), value)]),
    }
}

/// One routed command's outcome (the status + the JSON body — the
/// transport serializes the HTTP envelope around it).
#[derive(Clone, Debug)]
pub(crate) struct WdOutcome {
    /// The HTTP status code.
    pub status: u16,
    /// The JSON body (the `{"value": ...}` envelope).
    pub body: Json,
}

/// One WebDriver session (the v0 shape — the ephemeral id + the
/// current window handle as the D162 tab index).
#[derive(Clone, Debug)]
pub(crate) struct WdSession {
    /// The session id (the ephemeral monotonic counter shape).
    id: String,
    /// The session's current window handle (the D162 tab index — the
    /// window pins + the session pins ride it across the module).
    pub(crate) current_handle: usize,
}

/// The session store (the v0 shape — an ordered in-memory list; the
/// ids ride as the ephemeral monotonic counter).
#[derive(Clone, Debug, Default)]
pub(crate) struct WdSessionStore {
    sessions: Vec<WdSession>,
    next_id: u64,
}

impl WdSessionStore {
    /// The empty store (the first id rides `session-1`).
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Creates one session bound to `current_handle` (the id rides the
    /// counter — the first id rides `session-1`).
    pub(crate) fn create(&mut self, current_handle: usize) -> String {
        self.next_id += 1;
        let id = format!("session-{}", self.next_id);
        self.sessions.push(WdSession {
            id: id.clone(),
            current_handle,
        });
        id
    }

    /// The session under `id`, when it rides.
    pub(crate) fn get(&self, id: &str) -> Option<&WdSession> {
        self.sessions.iter().find(|session| session.id == id)
    }

    /// The mutable session under `id`, when it rides.
    pub(crate) fn get_mut(&mut self, id: &str) -> Option<&mut WdSession> {
        self.sessions.iter_mut().find(|session| session.id == id)
    }

    /// Removes the session under `id` (`true` when one rode).
    pub(crate) fn remove(&mut self, id: &str) -> bool {
        let before = self.sessions.len();
        self.sessions.retain(|session| session.id != id);
        self.sessions.len() < before
    }

    /// The session count.
    // The count read rides the pins; the v0 production paths gate per
    // session, never on the count (the control_json read-vocabulary
    // precedent — the bin-crate dead-code class).
    #[allow(dead_code)] // the count read rides the pins
    pub(crate) fn len(&self) -> usize {
        self.sessions.len()
    }
}

/// The routed command shape (the pure classifier's output — the
/// handlers ride it; the method-not-allowed vs unknown-command split
/// rides the path shape's knowledge).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WdRoute {
    /// `GET /status`.
    Status,
    /// `POST /session`.
    NewSession,
    /// `DELETE /session/{id}`.
    DeleteSession(String),
    /// `GET /session/{id}/url`.
    GetUrl(String),
    /// `POST /session/{id}/url`.
    SetUrl(String),
    /// `GET /session/{id}/title`.
    GetTitle(String),
    /// `POST /session/{id}/execute/sync`.
    Execute(String),
    /// `GET /session/{id}/window/handles`.
    WindowHandles(String),
    /// `GET /session/{id}/window`.
    GetWindow(String),
    /// `POST /session/{id}/window`.
    SwitchWindow(String),
    /// `POST /session/{id}/window/new`.
    NewWindow(String),
    /// `DELETE /session/{id}/window`.
    CloseWindow(String),
    /// `POST /session/{id}/input` (the control plane v1's input
    /// injection route — leg 171, D179; the body rides the shared
    /// input grammar the MCP `input` tool's arguments ride).
    Input(String),
    /// `GET /session/{id}/screenshot` (the W3C screenshot command —
    /// leg 173, D181; the value rides the base64 PNG directly, over
    /// the shared capture seam the MCP `screenshot` tool rides).
    Screenshot(String),
    /// `GET /session/{id}/downloads` (the control plane v6 storage
    /// route — leg 177, D185; the body rides the shared MCP tool gate).
    ListDownloads(String),
    /// `POST /session/{id}/downloads/delete` (the control plane v6
    /// storage route — leg 177, D185; the body's `id` rides the shared
    /// gate).
    DeleteDownload(String),
    /// `POST /session/{id}/downloads/clear` (the control plane v6
    /// storage route — leg 177, D185).
    ClearDownloads(String),
    /// `GET /session/{id}/preferences` (the control plane v6 storage
    /// route — leg 177, D185).
    ListPreferences(String),
    /// `POST /session/{id}/preferences/set` (the control plane v6
    /// storage route — leg 177, D185; the body's `key`/`value` ride
    /// the shared gate).
    SetPreference(String),
    /// `POST /session/{id}/preferences/remove` (the control plane v6
    /// storage route — leg 177, D185; the body's `key` rides the
    /// shared gate).
    RemovePreference(String),
    /// The path shape knows the method; the given method differs.
    MethodNotAllowed,
    /// The path shape is unlisted.
    UnknownCommand,
}

/// Classifies one `(method, target)` pair (the pure seam — the origin-
/// form target rides; the empty session id fails closed
/// [`WdRoute::UnknownCommand`]).
pub(crate) fn classify(method: &str, target: &str) -> WdRoute {
    if !target.starts_with('/') {
        return WdRoute::UnknownCommand;
    }
    let segments: Vec<&str> = target.split('/').collect();
    match segments.len() {
        // The collection shapes: `/status` + `/session`.
        2 => match (method, segments[1]) {
            ("GET", "status") => WdRoute::Status,
            ("POST", "session") => WdRoute::NewSession,
            (_, "status") | (_, "session") => WdRoute::MethodNotAllowed,
            _ => WdRoute::UnknownCommand,
        },
        // The session root: `/session/{id}` (the DELETE shape — the
        // Get Session endpoint is unimplemented in v0).
        3 if segments[1] == "session" && !segments[2].is_empty() => match method {
            "DELETE" => WdRoute::DeleteSession(segments[2].to_owned()),
            _ => WdRoute::MethodNotAllowed,
        },
        // The session-scoped shapes: `/session/{id}/...`.
        count if count >= 4 && segments[1] == "session" && !segments[2].is_empty() => {
            let id = segments[2].to_owned();
            match (method, &segments[3..]) {
                ("GET", ["url"]) => WdRoute::GetUrl(id),
                ("POST", ["url"]) => WdRoute::SetUrl(id),
                (_, ["url"]) => WdRoute::MethodNotAllowed,
                ("GET", ["title"]) => WdRoute::GetTitle(id),
                (_, ["title"]) => WdRoute::MethodNotAllowed,
                ("POST", ["execute", "sync"]) => WdRoute::Execute(id),
                (_, ["execute", "sync"]) => WdRoute::MethodNotAllowed,
                ("GET", ["window", "handles"]) => WdRoute::WindowHandles(id),
                (_, ["window", "handles"]) => WdRoute::MethodNotAllowed,
                ("GET", ["window"]) => WdRoute::GetWindow(id),
                ("POST", ["window"]) => WdRoute::SwitchWindow(id),
                ("DELETE", ["window"]) => WdRoute::CloseWindow(id),
                (_, ["window"]) => WdRoute::MethodNotAllowed,
                ("POST", ["window", "new"]) => WdRoute::NewWindow(id),
                (_, ["window", "new"]) => WdRoute::MethodNotAllowed,
                ("POST", ["input"]) => WdRoute::Input(id),
                (_, ["input"]) => WdRoute::MethodNotAllowed,
                ("GET", ["screenshot"]) => WdRoute::Screenshot(id),
                (_, ["screenshot"]) => WdRoute::MethodNotAllowed,
                ("GET", ["downloads"]) => WdRoute::ListDownloads(id),
                ("POST", ["downloads", "delete"]) => WdRoute::DeleteDownload(id),
                ("POST", ["downloads", "clear"]) => WdRoute::ClearDownloads(id),
                ("GET", ["preferences"]) => WdRoute::ListPreferences(id),
                ("POST", ["preferences", "set"]) => WdRoute::SetPreference(id),
                ("POST", ["preferences", "remove"]) => WdRoute::RemovePreference(id),
                (_, ["downloads"])
                | (_, ["downloads", "delete"])
                | (_, ["downloads", "clear"])
                | (_, ["preferences"])
                | (_, ["preferences", "set"])
                | (_, ["preferences", "remove"]) => WdRoute::MethodNotAllowed,
                _ => WdRoute::UnknownCommand,
            }
        }
        _ => WdRoute::UnknownCommand,
    }
}

/// Parses one request body as JSON (the absent/empty body rides the
/// empty object — the no-body commands' shape; a malformed body fails
/// closed).
fn parse_body_json(request: &HttpRequest) -> Result<Json, WdError> {
    if request.body.is_empty() {
        return Ok(Json::Object(Vec::new()));
    }
    let text = std::str::from_utf8(&request.body)
        .map_err(|_| WdError::invalid_argument("the request body is not valid UTF-8"))?;
    Json::parse(text).map_err(|err| {
        WdError::invalid_argument(format!("the request body is not valid JSON: {err}"))
    })
}

/// Routes one parsed request over the window state + the session store
/// (the thin control plane — every command rides the seam a user's
/// interaction rides, through the shared [`dispatch_command`]
/// vocabulary; the D49 discipline).
pub(crate) fn handle_request(
    app: &mut WindowApp,
    sessions: &mut WdSessionStore,
    request: &HttpRequest,
) -> WdOutcome {
    match classify(&request.method, &request.target) {
        WdRoute::Status => value_response(Json::Object(vec![
            ("ready".to_owned(), Json::Bool(true)),
            (
                "message".to_owned(),
                Json::String(WEBDRIVER_MESSAGE.to_owned()),
            ),
        ])),
        WdRoute::NewSession => {
            let body = match parse_body_json(request) {
                Ok(body) => body,
                Err(err) => return err.to_response(),
            };
            let capabilities = match body {
                Json::Object(members) => members
                    .iter()
                    .find(|(name, _)| name == "capabilities")
                    .map(|(_, value)| value.clone())
                    .unwrap_or(Json::Object(Vec::new())),
                _ => {
                    return WdError::invalid_argument("the session body is not an object")
                        .to_response();
                }
            };
            let id = sessions.create(app.active_tab);
            value_response(Json::Object(vec![
                ("sessionId".to_owned(), Json::String(id)),
                ("capabilities".to_owned(), capabilities),
            ]))
        }
        WdRoute::DeleteSession(id) => {
            if sessions.remove(&id) {
                value_response(Json::Null)
            } else {
                WdError::no_such_session(format!("the session {id} is not known")).to_response()
            }
        }
        WdRoute::MethodNotAllowed => WdError::method_not_allowed(format!(
            "the method {} is not allowed for {}",
            request.method, request.target
        ))
        .to_response(),
        WdRoute::UnknownCommand => WdError::unknown_command(format!(
            "the command {} {} is not known",
            request.method, request.target
        ))
        .to_response(),
        route => {
            // The session-scoped shapes: the session lookup + the
            // window validation ride before the handler.
            let id = match &route {
                WdRoute::GetUrl(id)
                | WdRoute::SetUrl(id)
                | WdRoute::GetTitle(id)
                | WdRoute::Execute(id)
                | WdRoute::WindowHandles(id)
                | WdRoute::GetWindow(id)
                | WdRoute::SwitchWindow(id)
                | WdRoute::NewWindow(id)
                | WdRoute::CloseWindow(id)
                | WdRoute::Input(id)
                | WdRoute::Screenshot(id)
                | WdRoute::ListDownloads(id)
                | WdRoute::DeleteDownload(id)
                | WdRoute::ClearDownloads(id)
                | WdRoute::ListPreferences(id)
                | WdRoute::SetPreference(id)
                | WdRoute::RemovePreference(id) => id.clone(),
                _ => unreachable!("the non-session routes matched above"),
            };
            if sessions.get(&id).is_none() {
                return WdError::no_such_session(format!("the session {id} is not known"))
                    .to_response();
            }
            let handle = sessions
                .get(&id)
                .expect("the session was just found")
                .current_handle;
            // The window commands validate the session's current handle
            // (the switch command validates its target instead). The
            // storage commands skip the validation — they ride the
            // app-level storage seam, never the window state (the MCP
            // surface's posture: the two surfaces cannot drift — the
            // D49 one-vocabulary discipline).
            let validates_current = !matches!(
                route,
                WdRoute::GetWindow(_)
                    | WdRoute::NewWindow(_)
                    | WdRoute::SwitchWindow(_)
                    | WdRoute::ListDownloads(_)
                    | WdRoute::DeleteDownload(_)
                    | WdRoute::ClearDownloads(_)
                    | WdRoute::ListPreferences(_)
                    | WdRoute::SetPreference(_)
                    | WdRoute::RemovePreference(_)
            );
            if validates_current && handle >= app.tabs.len() {
                return WdError::no_such_window(format!(
                    "the window handle {handle} is no longer available"
                ))
                .to_response();
            }
            dispatch_session_command(app, sessions, &route, &id, handle, request)
        }
    }
}

/// Dispatches one session-scoped route (the session's current handle
/// rides validated; the window-mutating commands update the session's
/// handle after the ride).
fn dispatch_session_command(
    app: &mut WindowApp,
    sessions: &mut WdSessionStore,
    route: &WdRoute,
    id: &str,
    handle: usize,
    request: &HttpRequest,
) -> WdOutcome {
    match route {
        WdRoute::GetUrl(_) => {
            let url = if handle == app.active_tab {
                app.base_url.as_ref().map(Url::to_string)
            } else {
                app.tabs[handle].base_url.as_ref().map(Url::to_string)
            };
            value_response(url.map(Json::String).unwrap_or(Json::Null))
        }
        WdRoute::GetTitle(_) => {
            let title = if handle == app.active_tab {
                app.live_tab_label()
            } else {
                app.tabs[handle].label()
            };
            value_response(Json::String(title))
        }
        WdRoute::SetUrl(_) => {
            let url = match url_argument(request) {
                Ok(url) => url,
                Err(err) => return err.to_response(),
            };
            // The implicit switch: the navigate rides the session's
            // current window (the v0 posture — the realm/omnibox seams
            // ride the active tab).
            if handle != app.active_tab {
                let _ = dispatch_command(
                    app,
                    ControlCommand::SwitchTab {
                        index: handle as u64,
                    },
                );
            }
            match dispatch_command(app, ControlCommand::Navigate { url }) {
                Ok(_) => value_response(Json::Null),
                Err(err) => WdError::unknown_error(err).to_response(),
            }
        }
        WdRoute::Execute(_) => {
            let body = match parse_body_json(request) {
                Ok(body) => body,
                Err(err) => return err.to_response(),
            };
            let script = match body.get("script").and_then(Json::as_str) {
                Some(script) => script.to_owned(),
                None => {
                    return WdError::invalid_argument(
                        "the execute/sync command requires a string \"script\" argument",
                    )
                    .to_response();
                }
            };
            if let Some(args) = body.get("args") {
                match args {
                    Json::Array(items) if items.is_empty() => {}
                    Json::Array(_) => {
                        return WdError::invalid_argument(
                            "the v0 execute/sync does not bind arguments",
                        )
                        .to_response();
                    }
                    _ => {
                        return WdError::invalid_argument(
                            "the execute/sync \"args\" is not an array",
                        )
                        .to_response();
                    }
                }
            }
            // The implicit switch: the realm rides the active tab.
            if handle != app.active_tab {
                let _ = dispatch_command(
                    app,
                    ControlCommand::SwitchTab {
                        index: handle as u64,
                    },
                );
            }
            match dispatch_command(app, ControlCommand::Evaluate { script }) {
                Ok(result) => value_response(result.get("result").cloned().unwrap_or(Json::Null)),
                Err(err) => WdError::javascript_error(err).to_response(),
            }
        }
        WdRoute::Input(_) => {
            let body = match parse_body_json(request) {
                Ok(body) => body,
                Err(err) => return err.to_response(),
            };
            // The shared input grammar (leg 171 — D179): the MCP
            // `input` tool's arguments and this body ride one gate.
            let command = match parse_input_arguments(&body) {
                Ok(command) => command,
                Err(err) => return WdError::invalid_argument(err).to_response(),
            };
            // The implicit switch: the injection seams ride the active
            // tab's presented state (the SetUrl/Execute posture).
            if handle != app.active_tab {
                let _ = dispatch_command(
                    app,
                    ControlCommand::SwitchTab {
                        index: handle as u64,
                    },
                );
            }
            match dispatch_command(app, command) {
                Ok(value) => value_response(value),
                Err(err) => WdError::unknown_error(err).to_response(),
            }
        }
        WdRoute::Screenshot(_) => {
            // The implicit switch: the capture seams ride the active
            // tab's presented framebuffer (the SetUrl/Execute/Input
            // posture — the D162 freeze/thaw makes the presented frame
            // the active tab's).
            if handle != app.active_tab {
                let _ = dispatch_command(
                    app,
                    ControlCommand::SwitchTab {
                        index: handle as u64,
                    },
                );
            }
            // The W3C shape: the value rides the base64 PNG directly —
            // the shared capture seam (the MCP `screenshot` tool's
            // dispatch arm) is the single capture body (one body, both
            // surfaces — the D49 discipline).
            match dispatch_command(app, ControlCommand::Screenshot) {
                Ok(result) => value_response(result.get("png").cloned().unwrap_or(Json::Null)),
                Err(err) => WdError::unknown_error(err).to_response(),
            }
        }
        WdRoute::ListDownloads(_) => storage_route(app, "list_downloads", request),
        WdRoute::DeleteDownload(_) => storage_route(app, "delete_download", request),
        WdRoute::ClearDownloads(_) => storage_route(app, "clear_downloads", request),
        WdRoute::ListPreferences(_) => storage_route(app, "list_preferences", request),
        WdRoute::SetPreference(_) => storage_route(app, "set_preference", request),
        WdRoute::RemovePreference(_) => storage_route(app, "remove_preference", request),
        WdRoute::WindowHandles(_) => value_response(Json::Array(
            (0..app.tabs.len())
                .map(|index| Json::String(index.to_string()))
                .collect(),
        )),
        WdRoute::GetWindow(_) => value_response(Json::String(handle.to_string())),
        WdRoute::SwitchWindow(_) => {
            let target = match window_handle_argument(request) {
                Ok(target) => target,
                Err(err) => return err.to_response(),
            };
            if target >= app.tabs.len() {
                return WdError::no_such_window(format!(
                    "the window handle {target} does not exist"
                ))
                .to_response();
            }
            if target != app.active_tab {
                let _ = dispatch_command(
                    app,
                    ControlCommand::SwitchTab {
                        index: target as u64,
                    },
                );
            }
            if let Some(session) = sessions.get_mut(id) {
                session.current_handle = target;
            }
            value_response(Json::Null)
        }
        WdRoute::NewWindow(_) => {
            // The v0 posture: both window types ride the tab shape
            // (the recorded shape — the gate fails closed on the rest).
            if let Err(err) = window_type_argument(request) {
                return err.to_response();
            }
            match dispatch_command(app, ControlCommand::NewTab) {
                Ok(_) => {}
                Err(err) => return WdError::unknown_error(err).to_response(),
            }
            let handle = app.active_tab;
            if let Some(session) = sessions.get_mut(id) {
                session.current_handle = handle;
            }
            value_response(Json::String(handle.to_string()))
        }
        WdRoute::CloseWindow(_) => {
            match dispatch_command(
                app,
                ControlCommand::CloseTab {
                    index: handle as u64,
                },
            ) {
                Ok(_) => {}
                Err(err) => return WdError::unknown_error(err).to_response(),
            }
            // The strip never empties: the window picks the neighbour
            // and the session follows the new active tab.
            let handle = app.active_tab;
            if let Some(session) = sessions.get_mut(id) {
                session.current_handle = handle;
            }
            value_response(Json::Null)
        }
        _ => WdError::unknown_command("the route is not session-scoped").to_response(),
    }
}

/// The storage-route shape (leg 177 — the D179/D181 recorded
/// refinement's seat — the downloads + preferences WebDriver routes):
/// the body rides the shared MCP tool gate (the [`parse_command`]
/// vocabulary — one gate, both surfaces; the `/input` route's
/// `parse_input_arguments` shape extends) and the execution rides the
/// shared [`dispatch_command`] vocabulary (the D49 discipline). The
/// gate failure fails closed 400 (the invalid-argument band); the
/// dispatch failure rides 500 (the SetUrl/Input posture).
fn storage_route(app: &mut WindowApp, tool: &str, request: &HttpRequest) -> WdOutcome {
    let body = match parse_body_json(request) {
        Ok(body) => body,
        Err(err) => return err.to_response(),
    };
    let command = match parse_command(tool, &body) {
        Ok(command) => command,
        Err(err) => return WdError::invalid_argument(err).to_response(),
    };
    match dispatch_command(app, command) {
        Ok(value) => value_response(value),
        Err(err) => WdError::unknown_error(err).to_response(),
    }
}

/// The navigate gate: a non-empty, parseable URL string (the D159
/// harness contract — the shape mirrors the MCP navigate gate).
fn url_argument(request: &HttpRequest) -> Result<String, WdError> {
    let body = parse_body_json(request)?;
    let url = body.get("url").and_then(Json::as_str).ok_or_else(|| {
        WdError::invalid_argument("the url command requires a string \"url\" argument")
    })?;
    if url.is_empty() {
        return Err(WdError::invalid_argument("the url command's url is empty"));
    }
    if Url::parse(url).is_err() {
        return Err(WdError::invalid_argument(format!(
            "the url {url:?} does not parse"
        )));
    }
    Ok(url.to_owned())
}

/// The window-switch gate: a whole, in-range window handle string (the
/// D162 tab-index shape — the numeric parse fails closed).
fn window_handle_argument(request: &HttpRequest) -> Result<usize, WdError> {
    let body = parse_body_json(request)?;
    let handle = body.get("handle").and_then(Json::as_str).ok_or_else(|| {
        WdError::invalid_argument("the window command requires a string \"handle\" argument")
    })?;
    handle.parse().map_err(|_| {
        WdError::invalid_argument(format!("the window handle {handle:?} is not a number"))
    })
}

/// The new-window type gate (the v0 posture: `tab` + `window` ride the
/// same tab shape; an absent type rides `tab` — the recorded shape).
fn window_type_argument(request: &HttpRequest) -> Result<String, WdError> {
    let body = parse_body_json(request)?;
    match body.get("type") {
        None => Ok("tab".to_owned()),
        Some(Json::String(window_type)) => {
            if window_type == "tab" || window_type == "window" {
                Ok(window_type.to_owned())
            } else {
                Err(WdError::invalid_argument(format!(
                    "the window type {window_type:?} is not supported"
                )))
            }
        }
        Some(_) => Err(WdError::invalid_argument(
            "the window command requires a string \"type\" argument",
        )),
    }
}

/// The WebDriver-endpoint poll interval (leg 168 — the D175
/// `CONTROL_POLL_INTERVAL` sibling): while the surface rides, the tick
/// re-arms at this interval (the v0 shape has no socket readiness
/// notification).
pub(crate) const WEBDRIVER_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// The per-connection read-buffer cap (leg 168 — the AGENTS.md
/// payload-size bound): a connection whose buffer exceeds it fails
/// closed (the connection closes; the window survives — the D26
/// posture; the D175 session-cap sibling).
pub(crate) const WEBDRIVER_MAX_SESSION_BUFFER: usize = 1 << 20;

/// The WebDriver-endpoint transport v0 (leg 168 — the charter P1
/// control plane, D49): the localhost HTTP listener. The WebDriver
/// classic wire protocol over the from-scratch HTTP codec on a
/// 127.0.0.1 TCP connection — one active connection at a time (the v0
/// shape; pending connections ride the kernel backlog — the recorded
/// refinement: concurrent connections ride a later leg). The listener
/// is caller-driven (the tick pumps it — the D100/D175 shape); every
/// failing step reports and the window survives (the D26 posture).
pub(crate) struct WebDriverListener {
    listener: TcpListener,
    connection: Option<WdConnection>,
    sessions: WdSessionStore,
    local_addr: SocketAddr,
}

/// One WebDriver connection: the peer stream + its read/write buffers
/// (the read buffer rides the incremental HTTP frame scan — a partial
/// request buffers until its bytes land; the write buffer carries the
/// serialized responses across partial writes).
struct WdConnection {
    stream: TcpStream,
    read_buf: Vec<u8>,
    write_buf: Vec<u8>,
}

impl WebDriverListener {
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
            sessions: WdSessionStore::new(),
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
        let closed = pump_connection(&mut connection, app, &mut self.sessions);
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
                        "rowser-app: the webdriver connection's non-blocking set failed; the window survives"
                    );
                    return;
                }
                // The lifecycle report rides stderr (the diagnostics
                // band — the leg-174 stdio transport reserves stdout
                // for the JSON-RPC protocol when the surfaces coexist).
                eprintln!("rowser-app: webdriver session accepted from {addr}");
                self.connection = Some(WdConnection {
                    stream,
                    read_buf: Vec::new(),
                    write_buf: Vec::new(),
                });
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {}
            Err(err) => {
                eprintln!("rowser-app: the webdriver accept failed ({err}); the window survives");
            }
        }
    }
}

/// Pumps one connection: reads the pending bytes, frames the complete
/// HTTP requests (the keep-alive loop — every complete request in the
/// buffer rides before the wait), dispatches them over the window
/// state, and flushes the queued responses. `true` closes the
/// connection (the EOF band, a failed step, the buffer cap, or the
/// client's `Connection: close` — the window survives).
fn pump_connection(
    connection: &mut WdConnection,
    app: &mut WindowApp,
    sessions: &mut WdSessionStore,
) -> bool {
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
                if connection.read_buf.len() > WEBDRIVER_MAX_SESSION_BUFFER {
                    eprintln!(
                        "rowser-app: the webdriver connection exceeded the buffer cap; closing"
                    );
                    return true;
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => break,
            Err(err) => {
                eprintln!(
                    "rowser-app: the webdriver connection read failed ({err}); the window survives"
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
                let outcome = WdError::invalid_argument(format!("the request is malformed: {err}"))
                    .to_response();
                queue_response(connection, outcome, true);
                connection.read_buf.clear();
                close_after_flush = true;
                break;
            }
            HttpParse::Complete { request, consumed } => {
                connection.read_buf.drain(..consumed);
                let outcome = handle_request(app, sessions, &request);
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
                    "rowser-app: the webdriver connection write failed ({err}); the window survives"
                );
                return true;
            }
        }
    }
    peer_closed || close_after_flush
}

/// Serializes one outcome into the connection's write buffer (the
/// `close` flag rides the `Connection` header).
fn queue_response(connection: &mut WdConnection, outcome: WdOutcome, close: bool) {
    let response = HttpResponse {
        status: outcome.status,
        body: outcome.body.to_string().into_bytes(),
    };
    connection
        .write_buf
        .extend_from_slice(&response.to_bytes(close));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_assign_sequential_session_ids_when_sessions_are_created() {
        let mut store = WdSessionStore::new();
        let first = store.create(0);
        let second = store.create(1);
        assert_eq!(first, "session-1");
        assert_eq!(second, "session-2");
        assert_eq!(store.len(), 2);
        assert_eq!(store.get(&first).map(|s| s.current_handle), Some(0));
        assert_eq!(store.get(&second).map(|s| s.current_handle), Some(1));
    }

    #[test]
    fn should_find_and_remove_sessions_by_id() {
        let mut store = WdSessionStore::new();
        let id = store.create(0);
        assert!(store.get(&id).is_some());
        assert!(store.get("nope").is_none());
        assert!(store.remove(&id));
        assert!(!store.remove(&id));
        assert_eq!(store.len(), 0);
    }

    #[test]
    fn should_update_the_current_handle_when_the_session_switches() {
        let mut store = WdSessionStore::new();
        let id = store.create(0);
        store
            .get_mut(&id)
            .expect("the session rides")
            .current_handle = 2;
        assert_eq!(store.get(&id).map(|s| s.current_handle), Some(2));
    }

    #[test]
    fn should_map_the_error_codes_to_the_v0_status_set() {
        let invalid_argument = WdError::invalid_argument("x");
        assert_eq!(invalid_argument.status(), 400);
        let unknown_command = WdError::unknown_command("x");
        assert_eq!(unknown_command.status(), 404);
        let no_such_session = WdError::no_such_session("x");
        assert_eq!(no_such_session.status(), 404);
        let no_such_window = WdError::no_such_window("x");
        assert_eq!(no_such_window.status(), 404);
        let method_not_allowed = WdError::method_not_allowed("x");
        assert_eq!(method_not_allowed.status(), 405);
        let javascript_error = WdError::javascript_error("x");
        assert_eq!(javascript_error.status(), 500);
        let unknown_error = WdError::unknown_error("x");
        assert_eq!(unknown_error.status(), 500);
    }

    #[test]
    fn should_build_the_value_envelope_when_the_result_rides() {
        let outcome = value_response(Json::Bool(true));
        assert_eq!(outcome.status, 200);
        assert_eq!(
            outcome.body,
            Json::Object(vec![("value".to_owned(), Json::Bool(true))])
        );
    }

    #[test]
    fn should_build_the_error_envelope_with_the_code_message_and_stacktrace() {
        let err = WdError::invalid_argument("the gate message");
        let outcome = err.to_response();
        assert_eq!(outcome.status, 400);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(
            value.get("error"),
            Some(&Json::String("invalid argument".to_owned()))
        );
        assert_eq!(
            value.get("message"),
            Some(&Json::String("the gate message".to_owned()))
        );
        assert_eq!(value.get("stacktrace"), Some(&Json::String(String::new())));
    }

    #[test]
    fn should_classify_the_v0_route_shapes() {
        assert_eq!(classify("GET", "/status"), WdRoute::Status);
        assert_eq!(classify("POST", "/session"), WdRoute::NewSession);
        assert_eq!(
            classify("DELETE", "/session/abc"),
            WdRoute::DeleteSession("abc".to_owned())
        );
        assert_eq!(
            classify("GET", "/session/abc/url"),
            WdRoute::GetUrl("abc".to_owned())
        );
        assert_eq!(
            classify("POST", "/session/abc/url"),
            WdRoute::SetUrl("abc".to_owned())
        );
        assert_eq!(
            classify("GET", "/session/abc/title"),
            WdRoute::GetTitle("abc".to_owned())
        );
        assert_eq!(
            classify("POST", "/session/abc/execute/sync"),
            WdRoute::Execute("abc".to_owned())
        );
        assert_eq!(
            classify("GET", "/session/abc/window/handles"),
            WdRoute::WindowHandles("abc".to_owned())
        );
        assert_eq!(
            classify("GET", "/session/abc/window"),
            WdRoute::GetWindow("abc".to_owned())
        );
        assert_eq!(
            classify("POST", "/session/abc/window"),
            WdRoute::SwitchWindow("abc".to_owned())
        );
        assert_eq!(
            classify("POST", "/session/abc/window/new"),
            WdRoute::NewWindow("abc".to_owned())
        );
        assert_eq!(
            classify("DELETE", "/session/abc/window"),
            WdRoute::CloseWindow("abc".to_owned())
        );
    }

    #[test]
    fn should_report_method_not_allowed_when_the_path_shape_knows_the_method() {
        assert_eq!(classify("PUT", "/status"), WdRoute::MethodNotAllowed);
        assert_eq!(classify("GET", "/session"), WdRoute::MethodNotAllowed);
        assert_eq!(classify("GET", "/session/abc"), WdRoute::MethodNotAllowed);
        assert_eq!(
            classify("DELETE", "/session/abc/url"),
            WdRoute::MethodNotAllowed
        );
        assert_eq!(
            classify("GET", "/session/abc/window/new"),
            WdRoute::MethodNotAllowed
        );
        assert_eq!(
            classify("PUT", "/session/abc/execute/sync"),
            WdRoute::MethodNotAllowed
        );
    }

    #[test]
    fn should_report_unknown_command_when_the_path_shape_is_unlisted() {
        assert_eq!(classify("GET", "/nope"), WdRoute::UnknownCommand);
        assert_eq!(classify("GET", "/status/extra"), WdRoute::UnknownCommand);
        assert_eq!(
            classify("GET", "/session/abc/nope"),
            WdRoute::UnknownCommand
        );
        assert_eq!(
            classify("GET", "/session/abc/url/extra"),
            WdRoute::UnknownCommand
        );
        assert_eq!(classify("GET", "status"), WdRoute::UnknownCommand);
        assert_eq!(classify("GET", "/session//url"), WdRoute::UnknownCommand);
    }

    #[test]
    fn should_classify_the_storage_route_shapes() {
        assert_eq!(
            classify("GET", "/session/abc/downloads"),
            WdRoute::ListDownloads("abc".to_owned())
        );
        assert_eq!(
            classify("POST", "/session/abc/downloads/delete"),
            WdRoute::DeleteDownload("abc".to_owned())
        );
        assert_eq!(
            classify("POST", "/session/abc/downloads/clear"),
            WdRoute::ClearDownloads("abc".to_owned())
        );
        assert_eq!(
            classify("GET", "/session/abc/preferences"),
            WdRoute::ListPreferences("abc".to_owned())
        );
        assert_eq!(
            classify("POST", "/session/abc/preferences/set"),
            WdRoute::SetPreference("abc".to_owned())
        );
        assert_eq!(
            classify("POST", "/session/abc/preferences/remove"),
            WdRoute::RemovePreference("abc".to_owned())
        );
    }

    #[test]
    fn should_report_method_not_allowed_when_the_storage_routes_meet_a_bad_method() {
        assert_eq!(
            classify("DELETE", "/session/abc/downloads"),
            WdRoute::MethodNotAllowed
        );
        assert_eq!(
            classify("GET", "/session/abc/downloads/delete"),
            WdRoute::MethodNotAllowed
        );
        assert_eq!(
            classify("PUT", "/session/abc/downloads/clear"),
            WdRoute::MethodNotAllowed
        );
        assert_eq!(
            classify("POST", "/session/abc/preferences"),
            WdRoute::MethodNotAllowed
        );
        assert_eq!(
            classify("GET", "/session/abc/preferences/set"),
            WdRoute::MethodNotAllowed
        );
        assert_eq!(
            classify("DELETE", "/session/abc/preferences/remove"),
            WdRoute::MethodNotAllowed
        );
    }

    #[test]
    fn should_report_unknown_command_when_the_storage_path_is_unlisted() {
        assert_eq!(
            classify("GET", "/session/abc/downloads/nope"),
            WdRoute::UnknownCommand
        );
        assert_eq!(
            classify("GET", "/session/abc/preferences/nope"),
            WdRoute::UnknownCommand
        );
    }

    #[test]
    fn should_bind_the_loopback_listener_when_the_port_is_zero() {
        let listener = WebDriverListener::bind(0).expect("the bind succeeds");
        assert!(listener.local_addr().ip().is_loopback());
        assert!(listener.local_addr().port() > 0);
    }
}
