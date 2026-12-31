//! The realm-side `WebSocket` global v0: the plan §1 JS-APIs floor's
//! WebSocket item's realm surface (leg 92, D100) — the D96 frame codec +
//! D97 handshake + D98 state machine + D99 live transport's recorded
//! successor.
//!
//! The shape follows the D75 fetch-queue precedent and the D76 XHR
//! instance posture: `WebSocket` is a constructible global over a hidden
//! store (nextId/entries/sends); `new WebSocket(url[, protocols])` builds
//! the instance (the D56 hidden-state discipline — a marker + the id + the
//! close-queued flag) and records the open request in the store's entries
//! table; `send`/`close` enqueue typed commands; the host drains the
//! queues, rides the D99 [`LiveWebSocket`](rowseur_net::LiveWebSocket)
//! session, and delivers the lifecycle back through the seam methods
//! (readyState transitions + the `onopen`/`onmessage`/`onclose`/`onerror`
//! handler fires — the D76 `fire_handler` posture: the instance as `this`,
//! a missing or non-callable handler skipped, a throwing handler failing
//! the delivery after the transition is spent — the D56 timer posture).
//!
//! Every failure stays fail-closed on the [`ScriptError`](crate::ScriptError)
//! taxonomy — nothing panics, and no vendored-engine type crosses this
//! crate's API. The recorded v0 refinements live in D100.

use boa_engine::{
    Context, JsArgs, JsError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    object::{FunctionObjectBuilder, ObjectInitializer, builtins::JsArray},
    property::{Attribute, PropertyKey},
};

use crate::dom::type_error;
use crate::engine::{JsEngine, ScriptError, classify};

/// Maps a vendored-engine failure onto the seam taxonomy (the D56/D73
/// call-site posture — every binding owns every error it maps).
fn seam_error(error: JsError) -> ScriptError {
    classify(&error)
}

/// The hidden global property carrying the WebSocket store
/// (nextId/entries/sends). Page script could inspect or tamper with it —
/// the v0 realm has no isolation beyond the seam (the D56 recorded
/// class).
const STORE_PROPERTY: &str = "__rowser_script_ws_store";

/// The hidden marker property on a WebSocket instance — the receiver gate
/// for `send`/`close` (the D56/D76 class: a detached method or a foreign
/// receiver is a `TypeError`).
const WS_MARKER: &str = "__rowser_script_websocket";

/// The hidden property on a WebSocket instance carrying its store id
/// (the enqueue key for the sends queue).
const WS_ID_PROPERTY: &str = "__ws_id";

/// The hidden property on a WebSocket instance carrying the close-queued
/// flag (the second `close()` no-ops — the browser shape).
const CLOSE_QUEUED_PROPERTY: &str = "__ws_close_queued";

/// The readyState values (the browser's `WebSocket` constants — they ride
/// as constructor statics; the instance's `readyState` is a plain
/// property the delivery seam advances, the XHR shape).
const READY_STATE_CONNECTING: u32 = 0;
const READY_STATE_OPEN: u32 = 1;
const READY_STATE_CLOSING: u32 = 2;
const READY_STATE_CLOSED: u32 = 3;

/// The entry phase the open scan reads (the host advances it — the
/// delivery seam; a tampered or missing phase skips the entry, the D56
/// class).
const PHASE_CONNECTING: &str = "connecting";

/// The maximum close-reason length in UTF-8 bytes — the D98
/// `send_close` gate's 125-byte control-frame payload minus the 2-byte
/// status code (the D89 boundary-gate posture: the realm gates at the
/// boundary; the state machine's gate stays as defense in depth).
const MAX_CLOSE_REASON_BYTES: usize = 123;

/// One queued WebSocket open request as typed seam data (D100): the host
/// drains the entries table, rides the D99 transport, and delivers the
/// lifecycle back through the seam methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsOpenRequest {
    /// The instance's store id (registration order, from the store's
    /// `nextId`).
    pub id: u32,
    /// The request URL, verbatim as the page passed it (the v0 realm gate
    /// admits `ws:`/`wss:` URLs case-insensitively; the host parses the
    /// rest — a parse failure settles the connection as an error event).
    pub url: String,
}

/// One queued WebSocket send command (D100): the host rides it onto the
/// live session at the drain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsSend {
    /// A text message (the v0 realm surface sends strings only — the
    /// binary `send` shapes are recorded refinements).
    Text(String),
    /// The close frame (code, reason) — the D98 `send_close` ride.
    Close(u16, String),
}

/// One queued WebSocket send as typed seam data (D100): the instance id +
/// the command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsSendRequest {
    /// The instance's store id.
    pub id: u32,
    /// The command.
    pub send: WsSend,
}

/// Installs the WebSocket store, the `WebSocket` constructor (with the
/// readyState statics), and the global into a fresh realm. Called from
/// [`JsEngine::new`](crate::JsEngine::new); fail-closed — a construction
/// failure is a [`ScriptError::Engine`].
pub(crate) fn install(context: &mut Context) -> Result<(), ScriptError> {
    let entries = ObjectInitializer::new(context).build();
    let sends = JsArray::new(context).map_err(|error| ScriptError::Engine(error.to_string()))?;
    let store = ObjectInitializer::new(context)
        .property(JsString::from("nextId"), 1u32, Attribute::all())
        .property(JsString::from("entries"), entries, Attribute::all())
        .property(JsString::from("sends"), sends, Attribute::all())
        .build();
    context
        .global_object()
        .set(JsString::from(STORE_PROPERTY), store, true, context)
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    let constructor =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(ws_constructor))
            .name("WebSocket")
            .length(2)
            .constructor(true)
            .build();
    // The readyState statics ride the constructor (the browser shape —
    // `WebSocket.OPEN` and friends; no prototype layer, the D91/D93
    // posture).
    for (name, value) in [
        ("CONNECTING", READY_STATE_CONNECTING),
        ("OPEN", READY_STATE_OPEN),
        ("CLOSING", READY_STATE_CLOSING),
        ("CLOSED", READY_STATE_CLOSED),
    ] {
        constructor
            .set(JsString::from(name), value, true, context)
            .map_err(|error| ScriptError::Engine(error.to_string()))?;
    }
    context
        .global_object()
        .set(JsString::from("WebSocket"), constructor, true, context)
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    Ok(())
}

/// The `WebSocket` constructor (D100): gates the URL (the D90 string-gate
/// shape — a non-string or a non-`ws`/`wss` scheme is a `TypeError`, the
/// browser shape), validates the protocols argument shape (v0: string or
/// array of strings — the shape rides, the negotiation does not, the D99
/// record stands), builds the instance (the D56 hidden-state discipline —
/// the marker + the id + the close-queued flag; the `readyState`/`url`/
/// `protocol` properties + the four handler properties + the `send`/
/// `close` methods as own properties, the D76/D91 posture), and records
/// the open request in the store's entries table. A call without `new` is
/// the browser's `TypeError` shape.
/// The entry phase the delivery seam advances the entry to once the
/// connection is open (the host owns the lifecycle — the scan reads only
/// [`PHASE_CONNECTING`]).
const PHASE_OPEN: &str = "open";

/// The URL gate: a string value whose ASCII case-insensitive prefix is
/// `ws://` or `wss://` (the D90/`require_url_string` shape — relative URLs
/// and other schemes are `TypeError` shapes, the browser shape for an
/// unsupported URL). The string rides verbatim; the host parses it.
/// `who` names the receiver in the failure message.
fn require_ws_url_string(value: JsValue, who: &str) -> JsResult<String> {
    if !value.is_string() {
        return Err(type_error(format!("{who} expects a URL string")));
    }
    let url = value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default();
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("ws://") && !lower.starts_with("wss://") {
        return Err(type_error(format!("{who} expects an absolute ws(s) URL")));
    }
    Ok(url)
}

/// The protocols argument gate (the v0 shape subset — string or array of
/// strings; the negotiation does not ride, the D99 record stands). Every
/// other shape is a `TypeError` (the D90 gate shape — no Web IDL
/// coercion).
fn read_protocols(value: JsValue, context: &mut Context) -> JsResult<()> {
    if value.is_undefined() || value.is_null() || value.is_string() {
        return Ok(());
    }
    let object = value.as_object().ok_or_else(|| {
        type_error("the WebSocket protocols must be a string or an array of strings")
    })?;
    if let Ok(array) = JsArray::from_object(object) {
        let length = array.length(context)?;
        for index in 0..length {
            let member = array.at(index as i64, context)?;
            if !member.is_string() {
                return Err(type_error(
                    "the WebSocket protocols must be a string or an array of strings",
                ));
            }
        }
        return Ok(());
    }
    Err(type_error(
        "the WebSocket protocols must be a string or an array of strings",
    ))
}

/// The realm's WebSocket store. Fail-closed on a missing or malformed
/// value (the D56 class — the store is host-written).
fn ws_store(context: &mut Context) -> JsResult<JsObject> {
    let value = context
        .global_object()
        .get(JsString::from(STORE_PROPERTY), context)?;
    value.as_object().ok_or_else(|| {
        JsError::from_native(
            boa_engine::JsNativeError::typ()
                .with_message("the WebSocket store is missing from the realm"),
        )
    })
}

/// The store's `entries` table. Fail-closed like [`ws_store`].
fn ws_entries(store: &JsObject, context: &mut Context) -> JsResult<JsObject> {
    let value = store.get(JsString::from("entries"), context)?;
    value.as_object().ok_or_else(|| {
        JsError::from_native(
            boa_engine::JsNativeError::typ()
                .with_message("the WebSocket entries table is malformed"),
        )
    })
}

/// The store's `sends` queue. Fail-closed on a non-array queue (the
/// tampered D56 class — the D84 `state_queue` shape).
fn ws_sends(store: &JsObject, context: &mut Context) -> JsResult<JsArray> {
    let value = store.get(JsString::from("sends"), context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the WebSocket sends queue is malformed"))?;
    JsArray::from_object(object).map_err(|_| type_error("the WebSocket sends queue is malformed"))
}

/// The store's `nextId` counter as a [`u32`] (the id space — the
/// fetch `read_next_id` shape).
fn read_ws_next_id(store: &JsObject, context: &mut Context) -> JsResult<u32> {
    let value = store
        .get(JsString::from("nextId"), context)?
        .to_number(context)?;
    if !value.is_finite() || value < 0.0 {
        return Err(JsError::from_native(
            boa_engine::JsNativeError::typ().with_message("the WebSocket id counter is malformed"),
        ));
    }
    u32::try_from(value as u64).map_err(|_| {
        JsError::from_native(
            boa_engine::JsNativeError::typ().with_message("the WebSocket id space is exhausted"),
        )
    })
}

/// The instance's hidden store id. Fail-closed on a malformed value (the
/// D56 class).
fn read_ws_id(instance: &JsObject, context: &mut Context) -> JsResult<u32> {
    let value = instance.get(JsString::from(WS_ID_PROPERTY), context)?;
    if !value.is_number() {
        return Err(type_error("the WebSocket instance id is malformed"));
    }
    let number = value.as_number().unwrap_or(f64::NAN);
    if !number.is_finite() || number < 0.0 {
        return Err(type_error("the WebSocket instance id is malformed"));
    }
    u32::try_from(number as u64).map_err(|_| type_error("the WebSocket id space is exhausted"))
}

/// The instance's `readyState` as a number (the XHR read shape — a
/// tampered non-number rides the engine's coercion; the D56 recorded
/// class).
fn read_ready_state(instance: &JsObject, context: &mut Context) -> JsResult<f64> {
    instance
        .get(JsString::from("readyState"), context)?
        .to_number(context)
}

/// The receiver gate (the D56/D76 class — a detached method or a foreign
/// receiver is a `TypeError`). `who` names the member in the message.
fn require_ws_instance(this: &JsValue, context: &mut Context, who: &str) -> JsResult<JsObject> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} must be called on a WebSocket")))?;
    let marker = object.get(JsString::from(WS_MARKER), context)?;
    if marker.as_boolean() != Some(true) {
        return Err(type_error(format!("{who} must be called on a WebSocket")));
    }
    Ok(object)
}

/// The `InvalidStateError` shape (the send-state gate): a plain realm
/// `Error` carrying the rendered message in v0 — the browser's
/// DOMException shape is recorded (the D76 send-gate posture).
fn invalid_state_error(message: impl Into<std::borrow::Cow<'static, str>>) -> JsError {
    JsError::from_native(boa_engine::JsNativeError::error().with_message(message))
}

/// The entry the id carries in the store's entries table. An id the
/// store does not carry (never queued, or already consumed) is the D75
/// settle posture's `ScriptError::Engine`.
fn ws_require_entry(context: &mut Context, id: u32) -> Result<JsObject, ScriptError> {
    let store = ws_store(context).map_err(seam_error)?;
    let entries = ws_entries(&store, context).map_err(seam_error)?;
    let entry = entries
        .get(JsString::from(id.to_string()), context)
        .map_err(seam_error)?;
    entry
        .as_object()
        .ok_or_else(|| ScriptError::Engine(format!("no pending WebSocket with id {id}")))
}

/// The entry's instance. Fail-closed on a malformed value (the D56
/// tamper class — the delivery cannot proceed).
fn ws_require_instance_of_entry(
    entry: &JsObject,
    context: &mut Context,
) -> Result<JsObject, JsError> {
    let value = entry.get(JsString::from("instance"), context)?;
    value
        .as_object()
        .ok_or_else(|| type_error("the WebSocket entry's instance is malformed"))
}

/// Advances the entry's phase (the host owns the lifecycle — the
/// delivery seam writes it before the handler fire, the D56 spend
/// posture).
fn ws_set_phase(entry: &JsObject, phase: &str, context: &mut Context) -> JsResult<()> {
    entry.set(
        JsString::from("phase"),
        JsValue::from(JsString::from(phase)),
        true,
        context,
    )?;
    Ok(())
}

/// Builds one lifecycle event object over the D57 event shape (the
/// `make_event` base — non-cancelable, non-composed) carrying the extra
/// properties the event class models (the v0 surface rides plain events
/// with the payload properties — the `MessageEvent`/`CloseEvent` class
/// shapes are recorded refinements).
fn ws_event(
    context: &mut Context,
    event_type: &str,
    bubbles: bool,
    extras: &[(&str, JsValue)],
) -> JsResult<JsObject> {
    let event =
        crate::events::make_event(context, event_type.to_owned(), bubbles, false, false, None)?;
    for (name, value) in extras {
        event.set(JsString::from(*name), value.clone(), true, context)?;
    }
    Ok(event)
}

/// Fires one realm-side handler (`onopen`/`onmessage`/`onclose`/
/// `onerror`) with the instance as `this` and the event as the argument
/// (the D76 `fire_handler` posture — a missing or non-callable handler
/// value is skipped; a handler that throws fails the delivery after the
/// transition is spent — the D56 timer posture).
fn fire_ws_handler(
    context: &mut Context,
    instance: &JsObject,
    name: &str,
    event: &JsObject,
) -> JsResult<()> {
    let handler = instance.get(JsString::from(name), context)?;
    if let Some(callable) = handler.as_callable() {
        callable.call(
            &JsValue::from(instance.clone()),
            &[JsValue::from(event.clone())],
            context,
        )?;
    }
    Ok(())
}

/// The `WebSocket` constructor (D100): gates the URL (the D90 string-gate
/// shape — a non-string or a non-`ws`/`wss` scheme is a `TypeError`, the
/// browser shape), validates the protocols argument shape (v0: string or
/// array of strings — the shape rides, the negotiation does not, the D99
/// record stands), builds the instance (the D56 hidden-state discipline —
/// the marker + the id + the close-queued flag; the `readyState`/`url`/
/// `protocol` properties + the four handler properties + the `send`/
/// `close` methods as own properties, the D76/D91 posture), and records
/// the open request in the store's entries table. A call without `new` is
/// the browser's `TypeError` shape.
fn ws_constructor(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    if this.is_undefined() {
        return Err(type_error(
            "Failed to construct 'WebSocket': please use the 'new' operator",
        ));
    }
    let url = require_ws_url_string(args.get_or_undefined(0).clone(), "WebSocket")?;
    read_protocols(args.get_or_undefined(1).clone(), context)?;
    let store = ws_store(context)?;
    let id = read_ws_next_id(&store, context)?;
    let incremented = id.checked_add(1).ok_or_else(|| {
        JsError::from_native(
            boa_engine::JsNativeError::typ().with_message("the WebSocket id space is exhausted"),
        )
    })?;
    let send = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(send_shim))
        .name("send")
        .length(1)
        .build();
    let close =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(close_shim))
            .name("close")
            .length(2)
            .build();
    let instance = ObjectInitializer::new(context)
        .property(
            JsString::from("readyState"),
            READY_STATE_CONNECTING,
            Attribute::all(),
        )
        .property(
            JsString::from("url"),
            JsValue::from(JsString::from(url.clone())),
            Attribute::all(),
        )
        .property(
            JsString::from("protocol"),
            JsValue::from(JsString::from("")),
            Attribute::all(),
        )
        .property(
            JsString::from("onopen"),
            JsValue::undefined(),
            Attribute::all(),
        )
        .property(
            JsString::from("onmessage"),
            JsValue::undefined(),
            Attribute::all(),
        )
        .property(
            JsString::from("onclose"),
            JsValue::undefined(),
            Attribute::all(),
        )
        .property(
            JsString::from("onerror"),
            JsValue::undefined(),
            Attribute::all(),
        )
        .property(JsString::from("send"), send, Attribute::all())
        .property(JsString::from("close"), close, Attribute::all())
        .property(JsString::from(WS_MARKER), true, Attribute::all())
        .property(JsString::from(WS_ID_PROPERTY), id, Attribute::all())
        .property(
            JsString::from(CLOSE_QUEUED_PROPERTY),
            false,
            Attribute::all(),
        )
        .build();
    // The entry records the open request (the D75 queue shape — the scan
    // reads the phase; the host advances it through the deliveries).
    let entry = ObjectInitializer::new(context)
        .property(
            JsString::from("instance"),
            instance.clone(),
            Attribute::all(),
        )
        .property(
            JsString::from("url"),
            JsValue::from(JsString::from(url)),
            Attribute::all(),
        )
        .property(
            JsString::from("phase"),
            JsValue::from(JsString::from(PHASE_CONNECTING)),
            Attribute::all(),
        )
        .build();
    let entries = ws_entries(&store, context)?;
    entries.set(JsString::from(id.to_string()), entry, true, context)?;
    store.set(
        JsString::from("nextId"),
        JsValue::from(incremented),
        true,
        context,
    )?;
    Ok(instance.into())
}

/// The `ws.send(data)` method (D100): gates the receiver (the D56 class),
/// the state (the instance must be OPEN — the `InvalidStateError` shape,
/// a plain realm `Error` in v0, the D76 send-gate posture), and the data
/// (a string — the v0 surface sends text only; the binary shapes are
/// recorded refinements), then enqueues the text command in the store's
/// sends queue (registration order — the D89 posture).
fn send_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_ws_instance(this, context, "WebSocket.send")?;
    let state = read_ready_state(&instance, context)?;
    if state != f64::from(READY_STATE_OPEN) {
        return Err(invalid_state_error(
            "Failed to execute 'send' on 'WebSocket': still not open",
        ));
    }
    let data = args.get_or_undefined(0).clone();
    if !data.is_string() {
        return Err(type_error(
            "WebSocket.send: the data must be a string (the v0 surface sends text only)",
        ));
    }
    let text = data
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default();
    let store = ws_store(context)?;
    let sends = ws_sends(&store, context)?;
    let id = read_ws_id(&instance, context)?;
    let entry = ObjectInitializer::new(context)
        .property(JsString::from("id"), JsValue::from(id), Attribute::all())
        .property(
            JsString::from("kind"),
            JsValue::from(JsString::from("text")),
            Attribute::all(),
        )
        .property(
            JsString::from("text"),
            JsValue::from(JsString::from(text)),
            Attribute::all(),
        )
        .build();
    sends.push(JsValue::from(entry), context)?;
    Ok(JsValue::undefined())
}

/// The `ws.close([code[, reason]])` method (D100): gates the receiver
/// (the D56 class) and the state (CLOSING/CLOSED no-ops — the browser
/// shape; the close-queued flag no-ops the second call), then gates the
/// code (absent/`undefined` defaults to 1000; present it must be a finite
/// number in the `u16` range, truncated toward zero — the D74 numeric-gate
/// shape) and the reason (absent defaults to `""`; present it must be a
/// string no longer than [`MAX_CLOSE_REASON_BYTES`] UTF-8 bytes — the D98
/// control-frame gate at the boundary), and enqueues the close command.
fn close_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_ws_instance(this, context, "WebSocket.close")?;
    let state = read_ready_state(&instance, context)?;
    if state == f64::from(READY_STATE_CLOSING) || state == f64::from(READY_STATE_CLOSED) {
        // The browser shape: a close on a closing/closed socket no-ops.
        return Ok(JsValue::undefined());
    }
    let queued = instance.get(JsString::from(CLOSE_QUEUED_PROPERTY), context)?;
    if queued.as_boolean() == Some(true) {
        // The second close no-ops (the browser shape — the command
        // already rides the queue).
        return Ok(JsValue::undefined());
    }
    // The code gate (the D74/D92 numeric-gate shape — absent/undefined
    // defaults to 1000; present it must be a finite number in the u16
    // range, truncated toward zero).
    let code_value = args.get_or_undefined(0).clone();
    let code = if code_value.is_undefined() {
        1000u32
    } else {
        if !code_value.is_number() {
            return Err(type_error(
                "Failed to execute 'close' on 'WebSocket': the code must be a number",
            ));
        }
        let number = code_value.as_number().unwrap_or(f64::NAN);
        if !number.is_finite() {
            return Err(type_error(
                "Failed to execute 'close' on 'WebSocket': the code must be a finite number",
            ));
        }
        let truncated = number.trunc();
        if !(0.0..=65535.0).contains(&truncated) {
            return Err(type_error(
                "Failed to execute 'close' on 'WebSocket': the code must be in the 0-65535 range",
            ));
        }
        // The range check above makes the cast safe.
        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
        {
            truncated as u32
        }
    };
    // The reason gate (the D89 boundary-gate posture — the D98
    // control-frame gate stays as defense in depth).
    let reason_value = args.get_or_undefined(1).clone();
    let reason = if reason_value.is_undefined() {
        String::new()
    } else {
        if !reason_value.is_string() {
            return Err(type_error(
                "Failed to execute 'close' on 'WebSocket': the reason must be a string",
            ));
        }
        let text = reason_value
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default();
        if text.len() > MAX_CLOSE_REASON_BYTES {
            return Err(type_error(
                "Failed to execute 'close' on 'WebSocket': the reason must be at most 123 UTF-8 bytes",
            ));
        }
        text
    };
    instance.set(JsString::from(CLOSE_QUEUED_PROPERTY), true, true, context)?;
    let store = ws_store(context)?;
    let sends = ws_sends(&store, context)?;
    let id = read_ws_id(&instance, context)?;
    let entry = ObjectInitializer::new(context)
        .property(JsString::from("id"), JsValue::from(id), Attribute::all())
        .property(
            JsString::from("kind"),
            JsValue::from(JsString::from("close")),
            Attribute::all(),
        )
        .property(
            JsString::from("code"),
            JsValue::from(code),
            Attribute::all(),
        )
        .property(
            JsString::from("reason"),
            JsValue::from(JsString::from(reason)),
            Attribute::all(),
        )
        .build();
    sends.push(JsValue::from(entry), context)?;
    Ok(JsValue::undefined())
}

impl JsEngine {
    /// The queued WebSocket open requests as typed seam data (D100) — the
    /// host drain's snapshot. The read is a **scan, not a take**: the
    /// entries stay until the delivery seam advances their phase (the
    /// host owns the lifecycle — the D75 snapshot posture); entries whose
    /// phase is not `connecting` (connected, tampered, malformed) are
    /// skipped (the D56 class); a malformed store fails closed (the D56
    /// class).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::JsEngine;
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine
    ///     .evaluate("new WebSocket('ws://example.test/chat');")
    ///     .expect("valid source");
    /// let opens = engine.take_websocket_opens().expect("the scan resolves");
    /// assert_eq!(opens.len(), 1);
    /// assert_eq!(opens[0].id, 1);
    /// assert_eq!(opens[0].url, "ws://example.test/chat");
    /// ```
    pub fn take_websocket_opens(&mut self) -> Result<Vec<WsOpenRequest>, ScriptError> {
        let context = &mut self.context;
        let store = ws_store(context).map_err(seam_error)?;
        let entries = ws_entries(&store, context).map_err(seam_error)?;
        let mut read = Vec::new();
        for key in entries.own_property_keys(context).map_err(seam_error)? {
            let id = match &key {
                PropertyKey::Index(index) => index.get(),
                PropertyKey::String(text) => match text.to_std_string_lossy().parse::<u32>() {
                    Ok(id) => id,
                    Err(_) => continue,
                },
                PropertyKey::Symbol(_) => continue,
            };
            let entry = match entries
                .get(JsString::from(id.to_string()), context)
                .map_err(seam_error)?
                .as_object()
            {
                Some(entry) => entry,
                None => continue,
            };
            // The phase gate: only `connecting` entries ride the scan (a
            // tampered or missing phase skips — the D56 class). The url
            // rides the same skip posture.
            let phase = match entry
                .get(JsString::from("phase"), context)
                .map_err(seam_error)?
                .as_string()
            {
                Some(phase) => phase.to_std_string_lossy(),
                None => continue,
            };
            if phase != PHASE_CONNECTING {
                continue;
            }
            let url = match entry
                .get(JsString::from("url"), context)
                .map_err(seam_error)?
                .as_string()
            {
                Some(url) => url.to_std_string_lossy(),
                None => continue,
            };
            read.push(WsOpenRequest { id, url });
        }
        // Registration order: the store's keys are numeric strings, which
        // surface in ascending index order — sort explicitly so the drain
        // order stays deterministic regardless of the key shape (the D75
        // posture).
        read.sort_by_key(|open| open.id);
        Ok(read)
    }

    /// The queued WebSocket send commands in registration order (D100) —
    /// the host drain's take. The queue **empties** on the take (the D84
    /// cookie-queue posture — the commands ride the next pump); malformed
    /// entries are skipped (the D56 posture); a malformed store fails
    /// closed (the D56 class).
    pub fn take_websocket_sends(&mut self) -> Result<Vec<WsSendRequest>, ScriptError> {
        let context = &mut self.context;
        let store = ws_store(context).map_err(seam_error)?;
        let sends = ws_sends(&store, context).map_err(seam_error)?;
        let length = sends.length(context).map_err(seam_error)?;
        let mut read = Vec::new();
        for index in 0..length {
            // JS array lengths cap at 2^32-1, so the index always fits an i64.
            let value = sends.at(index as i64, context).map_err(seam_error)?;
            let Some(entry) = value.as_object() else {
                continue; // the D56 skip posture
            };
            let Some(id) = read_entry_u32(&entry, "id", context) else {
                continue;
            };
            let kind = match read_entry_string(&entry, "kind", context) {
                Some(kind) => kind,
                None => continue,
            };
            let send = match kind.as_str() {
                "text" => match read_entry_string(&entry, "text", context) {
                    Some(text) => WsSend::Text(text),
                    None => continue,
                },
                "close" => {
                    let code = read_entry_u32(&entry, "code", context);
                    let reason = read_entry_string(&entry, "reason", context);
                    match (code, reason) {
                        (Some(code), Some(reason)) => match u16::try_from(code) {
                            Ok(code) => WsSend::Close(code, reason),
                            Err(_) => continue,
                        },
                        _ => continue,
                    }
                }
                _ => continue, // an unknown kind skips (the D56 class)
            };
            read.push(WsSendRequest { id, send });
        }
        // Empty the queue (the array-replacement shape — the D84
        // cookie-queue precedent: arrays have no in-place clear in the
        // safe API).
        let empty = JsArray::new(context).map_err(seam_error)?;
        store
            .set(
                JsString::from("sends"),
                JsObject::from(empty),
                true,
                context,
            )
            .map_err(seam_error)?;
        Ok(read)
    }

    /// Delivers one connection-opened lifecycle step (D100): the entry's
    /// phase advances to `open`, the instance's `readyState` moves to
    /// OPEN, and `onopen` fires with the event (the D76 posture — the
    /// instance as `this`; a throwing handler fails the delivery **after**
    /// the transition is spent — the D56 timer posture). An id the store
    /// does not carry is a [`ScriptError::Engine`] (the D75 settle
    /// posture).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::{JsEngine, ScriptValue};
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine
    ///     .evaluate(
    ///         "var ws = new WebSocket('ws://example.test/'); \
    ///          ws.onopen = function () { window.__open = ws.readyState; };",
    ///     )
    ///     .expect("valid source");
    /// engine.deliver_websocket_open(1).expect("the delivery resolves");
    /// assert_eq!(
    ///     engine.evaluate("window.__open").expect("valid source"),
    ///     ScriptValue::Number(1.0),
    /// );
    /// ```
    pub fn deliver_websocket_open(&mut self, id: u32) -> Result<(), ScriptError> {
        let context = &mut self.context;
        let entry = ws_require_entry(context, id)?;
        // The phase advances before the fire (the D56 spend posture — a
        // throwing handler does not re-open the connection).
        ws_set_phase(&entry, PHASE_OPEN, context).map_err(seam_error)?;
        let instance = ws_require_instance_of_entry(&entry, context).map_err(seam_error)?;
        instance
            .set(
                JsString::from("readyState"),
                READY_STATE_OPEN,
                true,
                context,
            )
            .map_err(seam_error)?;
        let event = ws_event(context, "open", false, &[]).map_err(seam_error)?;
        fire_ws_handler(context, &instance, "onopen", &event).map_err(seam_error)?;
        Ok(())
    }

    /// Delivers one received message (D100): `onmessage` fires with the
    /// message event carrying the data (the v0 surface delivers text only
    /// — the binary delivery decodes lossily at the app drain, the D75
    /// body posture). The entry is not consumed (the session stays
    /// live).
    pub fn deliver_websocket_message(&mut self, id: u32, data: &str) -> Result<(), ScriptError> {
        let context = &mut self.context;
        let entry = ws_require_entry(context, id)?;
        let instance = ws_require_instance_of_entry(&entry, context).map_err(seam_error)?;
        let event = ws_event(
            context,
            "message",
            true,
            &[("data", JsValue::from(JsString::from(data)))],
        )
        .map_err(seam_error)?;
        fire_ws_handler(context, &instance, "onmessage", &event).map_err(seam_error)?;
        Ok(())
    }

    /// Delivers one close-initiated lifecycle step (D100): the instance's
    /// `readyState` moves to CLOSING (the D98 `send_close` state — no
    /// event fires; the browser's closing step is silent).
    pub fn deliver_websocket_closing(&mut self, id: u32) -> Result<(), ScriptError> {
        let context = &mut self.context;
        let entry = ws_require_entry(context, id)?;
        let instance = ws_require_instance_of_entry(&entry, context).map_err(seam_error)?;
        instance
            .set(
                JsString::from("readyState"),
                READY_STATE_CLOSING,
                true,
                context,
            )
            .map_err(seam_error)?;
        Ok(())
    }

    /// Delivers one connection-closed lifecycle step (D100): the entry is
    /// **consumed** (the D56 timer posture — the settle spends the entry
    /// even if the handler throws), the instance's `readyState` moves to
    /// CLOSED, and `onclose` fires with the close event carrying the code
    /// (the `None` echo reads the 1005 pseudo-code — the D96/D98 posture),
    /// the reason, and `wasClean`.
    pub fn deliver_websocket_close(
        &mut self,
        id: u32,
        code: Option<u16>,
        reason: &str,
        was_clean: bool,
    ) -> Result<(), ScriptError> {
        let context = &mut self.context;
        let entry = ws_require_entry(context, id)?;
        let instance = ws_require_instance_of_entry(&entry, context).map_err(seam_error)?;
        // Consume before delivering (the D56 timer posture — a throwing
        // handler spends the delivery like a browser's task).
        ws_require_store_entries(context)?
            .delete_property_or_throw(JsString::from(id.to_string()), context)
            .map_err(seam_error)?;
        instance
            .set(
                JsString::from("readyState"),
                READY_STATE_CLOSED,
                true,
                context,
            )
            .map_err(seam_error)?;
        // The empty echo reads the 1005 pseudo-code (the D96/D98
        // posture — the status never rides the wire empty).
        let code = code.unwrap_or(1005);
        let event = ws_event(
            context,
            "close",
            true,
            &[
                ("code", JsValue::from(u32::from(code))),
                ("reason", JsValue::from(JsString::from(reason))),
                ("wasClean", JsValue::from(was_clean)),
            ],
        )
        .map_err(seam_error)?;
        fire_ws_handler(context, &instance, "onclose", &event).map_err(seam_error)?;
        Ok(())
    }

    /// Delivers one failure lifecycle step (D100): `onerror` fires with
    /// the error event (the D76 posture — the event carries no payload in
    /// v0; the rendered failure message stays host-side for reporting).
    /// The entry is **not** consumed — the app follows with
    /// [`deliver_websocket_close`](JsEngine::deliver_websocket_close)
    /// (the browser's error-then-close pairing).
    pub fn deliver_websocket_error(&mut self, id: u32) -> Result<(), ScriptError> {
        let context = &mut self.context;
        let entry = ws_require_entry(context, id)?;
        let instance = ws_require_instance_of_entry(&entry, context).map_err(seam_error)?;
        let event = ws_event(context, "error", false, &[]).map_err(seam_error)?;
        fire_ws_handler(context, &instance, "onerror", &event).map_err(seam_error)?;
        Ok(())
    }
}

/// The store's entries table (the delivery seam's read — fail-closed).
fn ws_require_store_entries(context: &mut Context) -> Result<JsObject, ScriptError> {
    let store = ws_store(context).map_err(seam_error)?;
    ws_entries(&store, context).map_err(seam_error)
}

/// One entry field as an owned [`u32`] — `None` for a missing or
/// malformed value (the D56 skip posture; the entry shape is
/// host-written).
fn read_entry_u32(entry: &JsObject, name: &str, context: &mut Context) -> Option<u32> {
    let value = entry.get(JsString::from(name), context).ok()?;
    if !value.is_number() {
        return None;
    }
    let number = value.as_number().unwrap_or(f64::NAN);
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    u32::try_from(number as u64).ok()
}

/// One entry field as an owned [`String`] — `None` for a missing or
/// non-string value (the D56 skip posture — the fetch `string_field`
/// shape).
fn read_entry_string(entry: &JsObject, name: &str, context: &mut Context) -> Option<String> {
    let value = entry.get(JsString::from(name), context).ok()?;
    value.as_string().map(|text| text.to_std_string_lossy())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ScriptValue;

    /// The instance's store id from a fresh realm's single constructor —
    /// the test-side seam read (the D56/D76 shape: evaluate → read).
    fn construct(engine: &mut JsEngine, url: &str) {
        engine
            .evaluate(&format!(
                "var ws = new WebSocket({url:?}); window.__ws = ws;"
            ))
            .expect("valid source");
    }

    /// The realm flag as a [`ScriptValue`] (the D56/D76 assertion shape).
    fn flag(engine: &mut JsEngine, name: &str) -> ScriptValue {
        engine
            .evaluate(&format!("window.{name}"))
            .expect("valid source")
    }

    /// The error name a throwing script surfaces (the D56 probe shape —
    /// the catch records `e.name`, `none` when nothing threw).
    fn catch_name(engine: &mut JsEngine, source: &str) -> ScriptValue {
        engine
            .evaluate(&format!(
                "try {{ {source}; window.__err = 'none'; }} \
                 catch (e) {{ window.__err = e.name; }}"
            ))
            .expect("the probe source");
        flag(engine, "__err")
    }

    #[test]
    fn should_construct_an_instance_with_the_browser_defaults() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/chat");
        assert_eq!(
            engine.evaluate("typeof window.__ws").expect("valid source"),
            ScriptValue::String("object".to_owned()),
            "the constructor returns the instance"
        );
        assert_eq!(
            flag(&mut engine, "__ws.readyState"),
            ScriptValue::Number(0.0),
            "the instance starts CONNECTING"
        );
        assert_eq!(
            flag(&mut engine, "__ws.url"),
            ScriptValue::String("ws://example.test/chat".to_owned()),
            "the url rides as given"
        );
        assert_eq!(
            flag(&mut engine, "__ws.protocol"),
            ScriptValue::String(String::new()),
            "no subprotocol negotiates in v0"
        );
        for name in ["onopen", "onmessage", "onclose", "onerror"] {
            assert_eq!(
                flag(&mut engine, &format!("__ws.{name}")),
                ScriptValue::Undefined,
                "the {name} handler starts undefined"
            );
        }
        // The readyState statics ride the constructor (the browser shape).
        for (name, value) in [
            ("CONNECTING", 0.0),
            ("OPEN", 1.0),
            ("CLOSING", 2.0),
            ("CLOSED", 3.0),
        ] {
            assert_eq!(
                engine
                    .evaluate(&format!("WebSocket.{name}"))
                    .expect("valid source"),
                ScriptValue::Number(value),
                "the {name} static"
            );
        }
    }

    #[test]
    fn should_fail_closed_when_constructed_without_new() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            catch_name(&mut engine, "WebSocket('ws://example.test/');"),
            ScriptValue::String("TypeError".to_owned()),
            "a call without `new` is the browser's TypeError shape"
        );
    }

    #[test]
    fn should_fail_closed_on_a_non_string_or_non_websocket_url() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for url in ["42", "'http://example.test/'", "''", "'wsx://x/'", "null"] {
            assert_eq!(
                catch_name(&mut engine, &format!("new WebSocket({url});")),
                ScriptValue::String("TypeError".to_owned()),
                "the url {url} fails the D90 string-gate shape"
            );
        }
        // The gate is case-insensitive on the scheme (the D90 posture).
        assert_eq!(
            catch_name(&mut engine, "new WebSocket('WS://example.test/');"),
            ScriptValue::String("none".to_owned()),
            "the ws scheme is case-insensitive"
        );
    }

    #[test]
    fn should_validate_the_protocols_argument_shape() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            catch_name(&mut engine, "new WebSocket('ws://example.test/', 'chat');"),
            ScriptValue::String("none".to_owned()),
            "a string protocol rides"
        );
        assert_eq!(
            catch_name(
                &mut engine,
                "new WebSocket('ws://example.test/', ['chat', 'super']);"
            ),
            ScriptValue::String("none".to_owned()),
            "an array of strings rides"
        );
        assert_eq!(
            catch_name(
                &mut engine,
                "new WebSocket('ws://example.test/', ['chat', 42]);"
            ),
            ScriptValue::String("TypeError".to_owned()),
            "a non-string array member fails closed"
        );
        assert_eq!(
            catch_name(&mut engine, "new WebSocket('ws://example.test/', 42);"),
            ScriptValue::String("TypeError".to_owned()),
            "a non-string, non-array protocols fails closed"
        );
    }

    #[test]
    fn should_enqueue_the_open_requests_in_registration_order() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        construct(&mut engine, "wss://example.test/b");
        let opens = engine.take_websocket_opens().expect("the scan resolves");
        assert_eq!(opens.len(), 2, "both constructors enqueued");
        assert_eq!(opens[0].id, 1, "ids follow the store's nextId");
        assert_eq!(opens[0].url, "ws://example.test/a");
        assert_eq!(opens[1].id, 2);
        assert_eq!(opens[1].url, "wss://example.test/b");
        // The scan is not a take (the D75 posture): the entries stay
        // until the delivery seam advances their phase.
        let again = engine.take_websocket_opens().expect("the scan resolves");
        assert_eq!(again.len(), 2, "the scan does not consume");
    }

    #[test]
    fn should_skip_a_tampered_entry_on_the_open_scan() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        // The D56 tamper class: a non-`connecting` phase skips the entry.
        engine
            .evaluate("__rowser_script_ws_store.entries['1'].phase = 'bogus';")
            .expect("valid source");
        assert!(
            engine
                .take_websocket_opens()
                .expect("the scan resolves")
                .is_empty(),
            "a tampered phase skips the entry"
        );
        // A missing phase also skips (the malformed D56 class).
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        engine
            .evaluate("delete __rowser_script_ws_store.entries['1'].phase;")
            .expect("valid source");
        assert!(
            engine
                .take_websocket_opens()
                .expect("the scan resolves")
                .is_empty(),
            "a missing phase skips the entry"
        );
    }

    #[test]
    fn should_deliver_open_and_fire_onopen_with_the_instance_as_this() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        engine
            .evaluate(
                "window.__ws.onopen = function (ev) { \
                     window.__rs = window.__ws.readyState; \
                     window.__this_rs = this.readyState; \
                     window.__type = ev.type; \
                 };",
            )
            .expect("valid source");
        engine
            .deliver_websocket_open(1)
            .expect("the delivery resolves");
        assert_eq!(
            flag(&mut engine, "__rs"),
            ScriptValue::Number(1.0),
            "the delivery moves the instance to OPEN"
        );
        assert_eq!(
            flag(&mut engine, "__this_rs"),
            ScriptValue::Number(1.0),
            "the handler runs with the instance as `this`"
        );
        assert_eq!(
            flag(&mut engine, "__type"),
            ScriptValue::String("open".to_owned()),
            "the open event carries its type"
        );
        // The phase advanced: the entry leaves the open scan.
        assert!(
            engine
                .take_websocket_opens()
                .expect("the scan resolves")
                .is_empty(),
            "the connected entry leaves the scan"
        );
    }

    #[test]
    fn should_deliver_a_message_with_the_event_data() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        engine
            .deliver_websocket_open(1)
            .expect("the delivery resolves");
        engine
            .evaluate(
                "window.__ws.onmessage = function (ev) { \
                     window.__data = ev.data; \
                     window.__type = ev.type; \
                 };",
            )
            .expect("valid source");
        engine
            .deliver_websocket_message(1, "hello")
            .expect("the delivery resolves");
        assert_eq!(
            flag(&mut engine, "__data"),
            ScriptValue::String("hello".to_owned())
        );
        assert_eq!(
            flag(&mut engine, "__type"),
            ScriptValue::String("message".to_owned())
        );
        // The session stays live: a second message rides.
        engine
            .deliver_websocket_message(1, "again")
            .expect("the delivery resolves");
        assert_eq!(
            flag(&mut engine, "__data"),
            ScriptValue::String("again".to_owned())
        );
    }

    #[test]
    fn should_deliver_closing_then_close_and_consume_the_entry() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        engine
            .deliver_websocket_open(1)
            .expect("the delivery resolves");
        engine
            .evaluate(
                "window.__ws.onclose = function (ev) { \
                     window.__code = ev.code; \
                     window.__reason = ev.reason; \
                     window.__clean = ev.wasClean; \
                 };",
            )
            .expect("valid source");
        engine
            .deliver_websocket_closing(1)
            .expect("the delivery resolves");
        assert_eq!(
            flag(&mut engine, "__ws.readyState"),
            ScriptValue::Number(2.0),
            "closing moves the instance to CLOSING"
        );
        engine
            .deliver_websocket_close(1, Some(1000), "bye", true)
            .expect("the delivery resolves");
        assert_eq!(
            flag(&mut engine, "__ws.readyState"),
            ScriptValue::Number(3.0),
            "the close moves the instance to CLOSED"
        );
        assert_eq!(flag(&mut engine, "__code"), ScriptValue::Number(1000.0));
        assert_eq!(
            flag(&mut engine, "__reason"),
            ScriptValue::String("bye".to_owned())
        );
        assert_eq!(flag(&mut engine, "__clean"), ScriptValue::Boolean(true));
        // The entry is consumed (the D56 timer posture).
        assert!(
            engine.deliver_websocket_close(1, None, "", true).is_err(),
            "a second close for the consumed id fails closed"
        );
        assert!(
            engine.deliver_websocket_open(1).is_err(),
            "the consumed id leaves every delivery fail-closed"
        );
    }

    #[test]
    fn should_report_the_1005_shape_on_an_empty_close_echo() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        engine
            .deliver_websocket_open(1)
            .expect("the delivery resolves");
        engine
            .evaluate(
                "window.__ws.onclose = function (ev) { \
                     window.__code = ev.code; \
                     window.__clean = ev.wasClean; \
                 };",
            )
            .expect("valid source");
        engine
            .deliver_websocket_close(1, None, "", true)
            .expect("the delivery resolves");
        assert_eq!(
            flag(&mut engine, "__code"),
            ScriptValue::Number(1005.0),
            "the empty echo reads the 1005 pseudo-code"
        );
        assert_eq!(flag(&mut engine, "__clean"), ScriptValue::Boolean(true));
    }

    #[test]
    fn should_deliver_error_without_consuming_the_entry() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        engine
            .evaluate("window.__ws.onerror = function (ev) { window.__type = ev.type; };")
            .expect("valid source");
        engine
            .deliver_websocket_error(1)
            .expect("the delivery resolves");
        assert_eq!(
            flag(&mut engine, "__type"),
            ScriptValue::String("error".to_owned())
        );
        // The error does not consume: the close ride follows (the
        // browser's error-then-close pairing).
        engine
            .deliver_websocket_close(1, Some(1006), "", false)
            .expect("the close ride resolves");
        assert_eq!(
            flag(&mut engine, "__ws.readyState"),
            ScriptValue::Number(3.0)
        );
        assert_eq!(flag(&mut engine, "__ws.onclose"), ScriptValue::Undefined);
    }

    #[test]
    fn should_fail_closed_on_delivering_to_an_unknown_id() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert!(engine.deliver_websocket_open(99).is_err());
        assert!(engine.deliver_websocket_message(99, "x").is_err());
        assert!(engine.deliver_websocket_closing(99).is_err());
        assert!(engine.deliver_websocket_close(99, None, "", false).is_err());
        assert!(engine.deliver_websocket_error(99).is_err());
    }

    #[test]
    fn should_enqueue_a_text_send_only_when_open() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        // The state gate: CONNECTING fails closed (the D76 send-gate
        // posture — a plain realm Error).
        assert_eq!(
            catch_name(&mut engine, "window.__ws.send('early');"),
            ScriptValue::String("Error".to_owned()),
            "a send while CONNECTING fails the state gate"
        );
        engine
            .deliver_websocket_open(1)
            .expect("the delivery resolves");
        engine
            .evaluate("window.__ws.send('hello');")
            .expect("valid source");
        let sends = engine.take_websocket_sends().expect("the take resolves");
        assert_eq!(sends.len(), 1);
        assert_eq!(sends[0].id, 1);
        assert_eq!(sends[0].send, WsSend::Text("hello".to_owned()));
        // The queue empties on the take (the D84 posture).
        assert!(
            engine
                .take_websocket_sends()
                .expect("the take resolves")
                .is_empty(),
            "the take empties the queue"
        );
    }

    #[test]
    fn should_fail_closed_on_a_non_string_send() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        engine
            .deliver_websocket_open(1)
            .expect("the delivery resolves");
        assert_eq!(
            catch_name(&mut engine, "window.__ws.send(42);"),
            ScriptValue::String("TypeError".to_owned()),
            "the v0 surface sends text only"
        );
    }

    #[test]
    fn should_fail_closed_on_a_detached_send_or_close() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        engine
            .deliver_websocket_open(1)
            .expect("the delivery resolves");
        assert_eq!(
            catch_name(&mut engine, "var s = window.__ws.send; s('x');"),
            ScriptValue::String("TypeError".to_owned()),
            "a detached send fails the receiver gate"
        );
        assert_eq!(
            catch_name(&mut engine, "var c = window.__ws.close; c();"),
            ScriptValue::String("TypeError".to_owned()),
            "a detached close fails the receiver gate"
        );
        // A foreign receiver fails the same gate (the D56 class).
        assert_eq!(
            catch_name(&mut engine, "window.__ws.send.call({}, 'x');"),
            ScriptValue::String("TypeError".to_owned()),
            "a foreign receiver fails the receiver gate"
        );
    }

    #[test]
    fn should_enqueue_close_with_the_defaults_and_the_argument_gates() {
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        engine
            .deliver_websocket_open(1)
            .expect("the delivery resolves");
        // The defaults: close() enqueues (1000, "").
        engine
            .evaluate("window.__ws.close();")
            .expect("valid source");
        let sends = engine.take_websocket_sends().expect("the take resolves");
        assert_eq!(sends.len(), 1);
        assert_eq!(sends[0].send, WsSend::Close(1000, String::new()));
        // The second close no-ops (the close-queued flag — the browser
        // shape).
        engine
            .evaluate("window.__ws.close();")
            .expect("valid source");
        assert!(
            engine
                .take_websocket_sends()
                .expect("the take resolves")
                .is_empty(),
            "the second close no-ops"
        );
        // The argument gates (a fresh realm per gate — the flag rides).
        for (source, expected) in [
            ("window.__ws2.close('1000');", "TypeError"),
            ("window.__ws2.close(NaN);", "TypeError"),
            ("window.__ws2.close(Infinity);", "TypeError"),
            ("window.__ws2.close(70000);", "TypeError"),
            ("window.__ws2.close(-1);", "TypeError"),
            ("window.__ws2.close(1000, 'x'.repeat(124));", "TypeError"),
            ("window.__ws2.close(1000, 42);", "TypeError"),
            ("window.__ws2.close(1000.9);", "none"),
            ("window.__ws2.close(1000, 'x'.repeat(123));", "none"),
        ] {
            let mut engine = JsEngine::new().expect("the engine builds");
            engine
                .evaluate(
                    "var ws2 = new WebSocket('ws://example.test/a'); \
                     window.__ws2 = ws2;",
                )
                .expect("valid source");
            engine
                .deliver_websocket_open(1)
                .expect("the delivery resolves");
            assert_eq!(
                catch_name(&mut engine, source),
                ScriptValue::String(expected.to_owned()),
                "the close gate for {source}"
            );
        }
    }

    #[test]
    fn should_enqueue_close_while_connecting() {
        // The recorded v0 shape: a close during CONNECTING enqueues the
        // command — the drain rides it after the connect (the browser
        // aborts instead; the D100 refinement list records it).
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        engine
            .evaluate("window.__ws.close(1000, 'bye');")
            .expect("valid source");
        let sends = engine.take_websocket_sends().expect("the take resolves");
        assert_eq!(sends.len(), 1, "the close enqueued while connecting");
        assert_eq!(sends[0].send, WsSend::Close(1000, "bye".to_owned()));
    }

    #[test]
    fn should_spend_the_transition_when_a_handler_throws() {
        // The D56 timer posture: a throwing handler fails the delivery,
        // but the transition is already spent — the entry leaves the open
        // scan and the readyState stands.
        let mut engine = JsEngine::new().expect("the engine builds");
        construct(&mut engine, "ws://example.test/a");
        engine
            .evaluate("window.__ws.onopen = function () { throw new Error('boom'); };")
            .expect("valid source");
        assert!(
            engine.deliver_websocket_open(1).is_err(),
            "the throwing handler fails the delivery"
        );
        assert_eq!(
            flag(&mut engine, "__ws.readyState"),
            ScriptValue::Number(1.0),
            "the transition is spent even though the handler threw"
        );
        assert!(
            engine
                .take_websocket_opens()
                .expect("the scan resolves")
                .is_empty(),
            "the spent entry leaves the scan"
        );
    }
}
