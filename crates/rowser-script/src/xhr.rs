//! XHR over the same fetch queue (docs/decisions.md D76, leg 68): the
//! `XMLHttpRequest` realm surface — `open`/`send`/`setRequestHeader`/
//! `readyState`/`onload`/`onerror` — riding the D75 fetch queue as-is
//! (the request headers ride the queue too — D89, leg 81; the response
//! surface carries the response headers — D90, leg 82).
//!
//! The queue and drain machinery are generic: `send` queues a typed
//! request (url/method/body/headers) into the hidden fetch store beside
//! the fetch entries (one id space, one registration order), the windowed tick's
//! drain step bridges it to the same net-stack client, and the settle
//! dispatches on the entry's kind — a fetch entry resolves its promise
//! (D75), an XHR entry settles the instance: `readyState` reaches DONE
//! (4), `status`/`responseText` carry the outcome (the response headers
//! ride the hidden response list — D90), and the realm-side
//! `onload`/`onerror` handler fires with the instance as `this`. The
//! recorded v0 shape: the instance's methods are own properties (no
//! prototype layer), the state machine is 0 → 1 (open) → 4 (settle) —
//! the intermediate HEADERS_RECEIVED/LOADING states are not observable
//! through the synchronous transport — and the async flag rides ignored.
//!
//! Every failure stays fail-closed on the [`ScriptError`](crate::ScriptError)
//! taxonomy — nothing panics, and no vendored-engine type crosses this
//! crate's API. The recorded v0 refinements live in D76.

use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    object::{FunctionObjectBuilder, ObjectInitializer, builtins::JsArray},
    property::Attribute,
};

use crate::dom::type_error;
use crate::engine::ScriptError;
use crate::fetch::{
    FetchOutcome, build_pair_array, check_header_pair, fetch_entries, fetch_store, is_method_token,
    read_next_id, read_pair_array, require_url_string,
};

/// The hidden marker property on an XHR instance — the receiver gate for
/// `open`/`send` (a foreign receiver is a `TypeError`, the browser shape).
const XHR_MARKER: &str = "__rowser_script_xhr";

/// The hidden property on an XHR instance carrying the settled response's
/// header pairs (leg 82, D90 — the D56 hidden-state discipline, the
/// `__headers` request-list sibling).
const RESPONSE_HEADERS_PROPERTY: &str = "__rowser_script_xhr_response_headers";

/// The readyState values the v0 state machine rides: UNSENT (0) before
/// `open`, OPENED (1) after `open` until the settle, DONE (4) after.
const READY_STATE_UNSENT: u32 = 0;
const READY_STATE_OPENED: u32 = 1;
const READY_STATE_DONE: u32 = 4;

/// Installs the `XMLHttpRequest` global into a fresh realm. Called from
/// [`JsEngine::new`](crate::JsEngine::new); fail-closed — a construction
/// failure is a [`ScriptError::Engine`].
pub(crate) fn install(context: &mut Context) -> Result<(), ScriptError> {
    let constructor = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(xhr_constructor),
    )
    .name("XMLHttpRequest")
    .length(0)
    .constructor(true)
    .build();
    context
        .global_object()
        .set(JsString::from("XMLHttpRequest"), constructor, true, context)
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    Ok(())
}

/// The `XMLHttpRequest` constructor (D76 + the D89 header list + the
/// D90 response surface): builds the instance — the initial state
/// (UNSENT, the empty result fields), the `open`/`send`/
/// `setRequestHeader`/`getResponseHeader`/`getAllResponseHeaders`
/// methods as own properties (the v0 shape — no prototype layer,
/// recorded), and the hidden receiver marker + request fields (the D89
/// header list + the D90 response list ride as hidden properties — the
/// D56 hidden-state discipline). The returned object rides as the `new`
/// result (the vendored engine's construct path takes the returned
/// object as the instance). A call without `new` is the browser's
/// `TypeError` shape.
fn xhr_constructor(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    if this.is_undefined() {
        return Err(type_error(
            "Failed to construct 'XMLHttpRequest': please use the 'new' operator",
        ));
    }
    let open = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(open_shim))
        .name("open")
        .length(2)
        .build();
    let send = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(send_shim))
        .name("send")
        .length(1)
        .build();
    let set_header = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(set_request_header_shim),
    )
    .name("setRequestHeader")
    .length(2)
    .build();
    let get_response_header = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(get_response_header_shim),
    )
    .name("getResponseHeader")
    .length(1)
    .build();
    let get_all_response_headers = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(get_all_response_headers_shim),
    )
    .name("getAllResponseHeaders")
    .length(0)
    .build();
    let headers = JsArray::new(context)?;
    let response_headers = JsArray::new(context)?;
    let instance = ObjectInitializer::new(context)
        .property(
            JsString::from("readyState"),
            READY_STATE_UNSENT,
            Attribute::all(),
        )
        .property(JsString::from("status"), 0u16, Attribute::all())
        .property(
            JsString::from("responseText"),
            JsValue::from(JsString::from("")),
            Attribute::all(),
        )
        .property(
            JsString::from("onload"),
            JsValue::undefined(),
            Attribute::all(),
        )
        .property(
            JsString::from("onerror"),
            JsValue::undefined(),
            Attribute::all(),
        )
        .property(JsString::from("open"), open, Attribute::all())
        .property(JsString::from("send"), send, Attribute::all())
        .property(
            JsString::from("setRequestHeader"),
            set_header,
            Attribute::all(),
        )
        .property(
            JsString::from("getResponseHeader"),
            get_response_header,
            Attribute::all(),
        )
        .property(
            JsString::from("getAllResponseHeaders"),
            get_all_response_headers,
            Attribute::all(),
        )
        .property(JsString::from(XHR_MARKER), true, Attribute::all())
        .property(
            JsString::from("__method"),
            JsValue::from(JsString::from("GET")),
            Attribute::all(),
        )
        .property(
            JsString::from("__url"),
            JsValue::from(JsString::from("")),
            Attribute::all(),
        )
        .property(
            JsString::from("__headers"),
            JsObject::from(headers),
            Attribute::all(),
        )
        .property(
            JsString::from(RESPONSE_HEADERS_PROPERTY),
            JsObject::from(response_headers),
            Attribute::all(),
        )
        .property(JsString::from("__sent"), false, Attribute::all())
        .build();
    Ok(instance.into())
}

/// The `xhr.open(method[, url[, async]])` method (D76): gates the method
/// (a string — the empty token defaults to `GET`, the browser shape; a
/// non-empty token must pass the RFC 9110 token class — whitespace/CRLF
/// never rides the wire) and the URL (the v0 absolute `http:`/`https:`
/// gate — the D75 posture), then moves the instance to OPENED and resets
/// the result fields and the send() flag. The extra arguments (the async
/// flag, user, password) ride ignored — the surface is always
/// async-shaped (recorded). Fail-closed: every gate failure is a native
/// `TypeError`.
fn open_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_xhr_instance(this, context, "XMLHttpRequest.open")?;
    let method = match args.get_or_undefined(0).clone() {
        method if method.is_string() => {
            let token = method
                .as_string()
                .map(|text| text.to_std_string_lossy())
                .unwrap_or_default();
            if token.is_empty() {
                // The browser shape: an empty method defaults to GET.
                "GET".to_owned()
            } else if is_method_token(&token) {
                token
            } else {
                return Err(type_error(
                    "XMLHttpRequest.open: the method token is invalid",
                ));
            }
        }
        _ => {
            return Err(type_error(
                "XMLHttpRequest.open: the method must be a string",
            ));
        }
    };
    let url = require_url_string(args.get_or_undefined(1).clone(), "XMLHttpRequest.open")?;
    instance.set(
        JsString::from("__method"),
        JsValue::from(JsString::from(method)),
        true,
        context,
    )?;
    instance.set(
        JsString::from("__url"),
        JsValue::from(JsString::from(url)),
        true,
        context,
    )?;
    instance.set(
        JsString::from("readyState"),
        READY_STATE_OPENED,
        true,
        context,
    )?;
    instance.set(JsString::from("status"), 0u16, true, context)?;
    instance.set(
        JsString::from("responseText"),
        JsValue::from(JsString::from("")),
        true,
        context,
    )?;
    // The reopen clears the send() flag (the record does NOT abort an
    // in-flight entry — no AbortController, the D75 recorded class).
    instance.set(JsString::from("__sent"), false, true, context)?;
    // The reopen clears the header list too (the D89 shape — the previous
    // attempt's headers do not ride the new request).
    let fresh_headers = JsArray::new(context)?;
    instance.set(
        JsString::from("__headers"),
        JsObject::from(fresh_headers),
        true,
        context,
    )?;
    // The reopen clears the response surface too (the D90 shape — the
    // previous attempt's response headers do not ride the new request).
    let fresh_response_headers = JsArray::new(context)?;
    instance.set(
        JsString::from(RESPONSE_HEADERS_PROPERTY),
        JsObject::from(fresh_response_headers),
        true,
        context,
    )?;
    Ok(JsValue::undefined())
}

/// The `xhr.send([body])` method (D76): gates the state (the instance
/// must be OPENED and not already sent — the send() flag; both failures
/// are the `InvalidStateError` shape, a plain realm `Error` in v0 —
/// DOMException recorded) and the body (a string, `null`/`undefined`
/// defaulting to empty — the v0 string-only posture), then queues the
/// typed request into the shared fetch store beside the fetch entries
/// (one id space) and sets the send() flag. The instance stays OPENED —
/// the request is in flight; the settle moves it to DONE.
fn send_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_xhr_instance(this, context, "XMLHttpRequest.send")?;
    let ready_state = instance
        .get(JsString::from("readyState"), context)?
        .to_number(context)?;
    let is_opened = ready_state == f64::from(READY_STATE_OPENED);
    let send_flag_set = instance
        .get(JsString::from("__sent"), context)?
        .as_boolean()
        == Some(true);
    if !is_opened || send_flag_set {
        return Err(invalid_state_error(
            "the XMLHttpRequest cannot send now — it must be opened and not already sent",
        ));
    }
    let body = match args.get_or_undefined(0).clone() {
        body if body.is_undefined() || body.is_null() => String::new(),
        body if body.is_string() => body
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default(),
        _ => {
            return Err(type_error(
                "XMLHttpRequest.send expects a string body (the v0 shape — string only)",
            ));
        }
    };
    let url = instance
        .get(JsString::from("__url"), context)?
        .to_string(context)?;
    let method = instance
        .get(JsString::from("__method"), context)?
        .to_string(context)?;
    // The header list rides the queued request (leg 81, D89): the pairs
    // the instance accumulated between open and send, copied at send time
    // (the browser shape — later list mutations cannot reach the queued
    // request; the D89 gate shape already settled at setRequestHeader).
    let headers = read_instance_headers(&instance, context)?;
    // Queue into the shared fetch store (the D75 queue, one id space):
    // the typed request beside the kind field and the instance reference
    // the settle fires over.
    let store = fetch_store(context)?;
    let next_id = read_next_id(&store, context)?;
    let id = next_id;
    let incremented = id.checked_add(1).ok_or_else(|| {
        JsError::from_native(JsNativeError::typ().with_message("the fetch id space is exhausted"))
    })?;
    // The headers property rides the entry (leg 81, D89) — built before
    // the initializer chain so the context borrows stay disjoint.
    let headers_value = build_pair_array(&headers, context)?;
    let entry = ObjectInitializer::new(context)
        .property(JsString::from("url"), JsValue::from(url), Attribute::all())
        .property(
            JsString::from("method"),
            JsValue::from(method),
            Attribute::all(),
        )
        .property(
            JsString::from("body"),
            JsValue::from(JsString::from(body)),
            Attribute::all(),
        )
        .property(JsString::from("headers"), headers_value, Attribute::all())
        .property(
            JsString::from("kind"),
            JsValue::from(JsString::from("xhr")),
            Attribute::all(),
        )
        .property(JsString::from("xhr"), instance.clone(), Attribute::all())
        .build();
    let entries = fetch_entries(&store, context)?;
    entries.set(JsString::from(id.to_string()), entry, true, context)?;
    store.set(
        JsString::from("nextId"),
        JsValue::from(incremented),
        true,
        context,
    )?;
    instance.set(JsString::from("__sent"), true, true, context)?;
    Ok(JsValue::undefined())
}

/// Settles one queued XHR request (D76): called by the fetch queue's
/// settle seam ([`settle_fetch`](crate::JsEngine::settle_fetch)) after
/// the entry is consumed — the instance reaches DONE, `status`/
/// `responseText` carry the outcome (a network error leaves the status
/// at 0 and the body empty), and the realm-side handler fires with the
/// instance as `this` (`onload` for a response, `onerror` for a network
/// error). A handler that throws fails the settle through the seam
/// taxonomy — the entry is already spent (the D56 timer posture).
pub(crate) fn settle_entry(
    context: &mut Context,
    entry: &JsObject,
    outcome: FetchOutcome,
) -> JsResult<()> {
    let instance = entry
        .get(JsString::from("xhr"), context)?
        .as_object()
        .ok_or_else(|| type_error("the queued request carries a malformed instance"))?;
    match outcome {
        FetchOutcome::Response {
            status,
            body,
            headers,
            ..
        } => {
            instance.set(
                JsString::from("readyState"),
                READY_STATE_DONE,
                true,
                context,
            )?;
            instance.set(JsString::from("status"), status, true, context)?;
            // The response headers ride the hidden response list (leg 82,
            // D90) — the pair-array shape the `send` header list rides
            // (the D89 shape).
            let response_headers = build_pair_array(&headers, context)?;
            instance.set(
                JsString::from(RESPONSE_HEADERS_PROPERTY),
                response_headers,
                true,
                context,
            )?;
            // The lossy UTF-8 decode — the D75 body posture (encoding
            // sniffing recorded).
            let text = String::from_utf8_lossy(&body).into_owned();
            instance.set(
                JsString::from("responseText"),
                JsValue::from(JsString::from(text)),
                true,
                context,
            )?;
            fire_handler(context, &instance, "onload")?;
        }
        FetchOutcome::NetworkError { .. } => {
            instance.set(
                JsString::from("readyState"),
                READY_STATE_DONE,
                true,
                context,
            )?;
            instance.set(JsString::from("status"), 0u16, true, context)?;
            // The network error leaves the response surface empty (the
            // D90 shape).
            let empty_response_headers = JsArray::new(context)?;
            instance.set(
                JsString::from(RESPONSE_HEADERS_PROPERTY),
                JsObject::from(empty_response_headers),
                true,
                context,
            )?;
            instance.set(
                JsString::from("responseText"),
                JsValue::from(JsString::from("")),
                true,
                context,
            )?;
            fire_handler(context, &instance, "onerror")?;
        }
    }
    Ok(())
}

/// Fires one realm-side handler (`onload`/`onerror`) with the instance as
/// `this`. A missing or non-callable handler value is skipped — the
/// browser's IDL posture toward non-callable handler assignments is
/// recorded. A handler that throws fails the settle (the entry is
/// already spent — the D56 timer posture).
fn fire_handler(context: &mut Context, instance: &JsObject, name: &str) -> JsResult<()> {
    let handler = instance.get(JsString::from(name), context)?;
    if let Some(callable) = handler.as_callable() {
        callable.call(
            &JsValue::from(instance.clone()),
            &[JsValue::undefined()],
            context,
        )?;
    }
    Ok(())
}

/// The `xhr.setRequestHeader(name, value)` method (leg 81, D89): gates
/// the state (the instance must be OPENED and not already sent — the
/// `InvalidStateError` shape, a plain realm `Error` in v0, the D76
/// send-gate posture), the name (a string passing the D89 token gate),
/// and the value (a string passing the D89 control-character gate), then
/// appends the pair to the instance's header list. Duplicate names ride
/// as separate pairs in v0 — the browser's comma-combining is a recorded
/// refinement. Fail-closed: every gate failure is a native `TypeError`
/// (the state gate is the realm `Error` shape).
fn set_request_header_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let instance = require_xhr_instance(this, context, "XMLHttpRequest.setRequestHeader")?;
    let ready_state = instance
        .get(JsString::from("readyState"), context)?
        .to_number(context)?;
    let is_opened = ready_state == f64::from(READY_STATE_OPENED);
    let send_flag_set = instance
        .get(JsString::from("__sent"), context)?
        .as_boolean()
        == Some(true);
    if !is_opened || send_flag_set {
        return Err(invalid_state_error(
            "the XMLHttpRequest cannot set a request header now — it must be opened and not already sent",
        ));
    }
    let name = match args.get_or_undefined(0).clone() {
        name if name.is_string() => name
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default(),
        _ => {
            return Err(type_error(
                "XMLHttpRequest.setRequestHeader: the name must be a string",
            ));
        }
    };
    let value = match args.get_or_undefined(1).clone() {
        value if value.is_string() => value
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default(),
        _ => {
            return Err(type_error(
                "XMLHttpRequest.setRequestHeader: the value must be a string",
            ));
        }
    };
    check_header_pair(&name, &value, "XMLHttpRequest.setRequestHeader")?;
    // Append the pair to the instance's header list (the hidden array of
    // pair arrays — the D56 hidden-state discipline).
    let list = header_list_of(&instance, context)?;
    let pair = JsArray::new(context)?;
    pair.push(JsValue::from(JsString::from(name)), context)?;
    pair.push(JsValue::from(JsString::from(value)), context)?;
    list.push(JsObject::from(pair), context)?;
    Ok(JsValue::undefined())
}

/// The instance's hidden header list as a [`JsArray`]. Fail-closed on a
/// malformed list (the D56 tamper class).
fn header_list_of(instance: &JsObject, context: &mut Context) -> JsResult<JsArray> {
    let value = instance.get(JsString::from("__headers"), context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the XMLHttpRequest header list is malformed"))?;
    JsArray::from_object(object)
        .map_err(|_| type_error("the XMLHttpRequest header list is malformed"))
}

/// The instance's accumulated header pairs (leg 81, D89) — the `send`
/// ride shape. Fail-closed on a malformed list (the D56 class).
fn read_instance_headers(
    instance: &JsObject,
    context: &mut Context,
) -> JsResult<Vec<(String, String)>> {
    read_pair_array(&header_list_of(instance, context)?, context)
}

/// The `xhr.getResponseHeader(name)` method (leg 82, D90): gates the
/// receiver (the D76 shape), reads the name (a string — a non-string is
/// the browser's `TypeError` shape), then looks the name up in the
/// instance's hidden response list — ASCII case-insensitive (the HTTP
/// field-name rule), first match wins, a missing name reads as `null`.
/// No state gate: the browser reads `null`/`""` before the settle too
/// (the empty response surface is the shape).
fn get_response_header_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let instance = require_xhr_instance(this, context, "XMLHttpRequest.getResponseHeader")?;
    let name = match args.get_or_undefined(0).clone() {
        name if name.is_string() => name
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default(),
        _ => {
            return Err(type_error(
                "XMLHttpRequest.getResponseHeader: the name must be a string",
            ));
        }
    };
    let pairs = read_response_headers(&instance, context)?;
    for (header_name, value) in pairs {
        if header_name.eq_ignore_ascii_case(&name) {
            return Ok(JsValue::from(JsString::from(value)));
        }
    }
    Ok(JsValue::null())
}

/// The `xhr.getAllResponseHeaders()` method (leg 82, D90; the D125
/// trailing-CRLF close): the instance's hidden response list as the
/// browser's header-string shape — each pair as `name: value`,
/// terminated by CRLF (the D125 probe-measured shape); an empty list
/// reads as the empty string. No state gate (the D90 posture).
fn get_all_response_headers_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let instance = require_xhr_instance(this, context, "XMLHttpRequest.getAllResponseHeaders")?;
    let pairs = read_response_headers(&instance, context)?;
    let rendered = pairs
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect::<String>();
    Ok(JsValue::from(JsString::from(rendered)))
}

/// The instance's hidden response list as a [`JsArray`]. Fail-closed on
/// a malformed list (the D56 tamper class).
fn response_header_list_of(instance: &JsObject, context: &mut Context) -> JsResult<JsArray> {
    let value = instance.get(JsString::from(RESPONSE_HEADERS_PROPERTY), context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the XMLHttpRequest response header list is malformed"))?;
    JsArray::from_object(object)
        .map_err(|_| type_error("the XMLHttpRequest response header list is malformed"))
}

/// The instance's response header pairs (leg 82, D90). Fail-closed on a
/// malformed list (the D56 class).
fn read_response_headers(
    instance: &JsObject,
    context: &mut Context,
) -> JsResult<Vec<(String, String)>> {
    read_pair_array(&response_header_list_of(instance, context)?, context)
}

/// The receiver gate: `this` must carry the hidden instance marker (a
/// foreign receiver — `open.call({})` — is a `TypeError`, the browser
/// shape).
fn require_xhr_instance(this: &JsValue, context: &mut Context, who: &str) -> JsResult<JsObject> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} must be called on an XMLHttpRequest")))?;
    let marker = object.get(JsString::from(XHR_MARKER), context)?;
    if marker.as_boolean() != Some(true) {
        return Err(type_error(format!(
            "{who} must be called on an XMLHttpRequest"
        )));
    }
    Ok(object)
}

/// The `InvalidStateError` shape (the send-state gate): a plain realm
/// `Error` carrying the rendered message in v0 — the browser's
/// DOMException shape is recorded.
fn invalid_state_error(message: impl Into<std::borrow::Cow<'static, str>>) -> JsError {
    JsError::from_native(JsNativeError::error().with_message(message))
}

#[cfg(test)]
mod tests {
    use crate::engine::{JsEngine, ScriptError, ScriptValue};
    use crate::fetch::FetchOutcome;

    /// Settles the single queued request with a `200` response over `body`.
    fn settle_ok(engine: &mut JsEngine, body: &[u8]) {
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(pending.len(), 1, "exactly one request is queued");
        engine
            .settle_fetch(
                pending[0].id,
                FetchOutcome::Response {
                    status: 200,
                    url: "http://example.com/api".to_owned(),
                    body: body.to_vec(),
                    headers: Vec::new(),
                },
            )
            .expect("the settle resolves");
    }

    #[test]
    fn should_start_unsent_when_xmlhttprequest_is_constructed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 window.__rs = x.readyState; \
                 window.__st = x.status; \
                 window.__rt = x.responseText; \
                 window.__open = typeof x.open; \
                 window.__send = typeof x.send;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__rs").expect("valid source"),
            ScriptValue::Number(0.0),
            "a fresh instance is UNSENT"
        );
        assert_eq!(
            engine.evaluate("window.__st").expect("valid source"),
            ScriptValue::Number(0.0)
        );
        assert_eq!(
            engine.evaluate("window.__rt").expect("valid source"),
            ScriptValue::String(String::new())
        );
        assert_eq!(
            engine.evaluate("window.__open").expect("valid source"),
            ScriptValue::String("function".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__send").expect("valid source"),
            ScriptValue::String("function".to_owned())
        );
    }

    #[test]
    fn should_queue_a_typed_request_when_send_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('POST', 'http://example.com/api', true); \
                 window.__rs_open = x.readyState; \
                 x.send('q=1'); \
                 window.__rs_sent = x.readyState;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__rs_open").expect("valid source"),
            ScriptValue::Number(1.0),
            "open moves the instance to OPENED"
        );
        assert_eq!(
            engine.evaluate("window.__rs_sent").expect("valid source"),
            ScriptValue::Number(1.0),
            "send leaves the instance OPENED — the request is in flight"
        );
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(pending.len(), 1, "send queued exactly one request");
        assert_eq!(pending[0].url, "http://example.com/api");
        assert_eq!(pending[0].method, "POST");
        assert_eq!(pending[0].body, b"q=1".to_vec());
    }

    #[test]
    fn should_default_the_method_to_get_when_opened_with_an_empty_method() {
        // The browser shape: an empty method token defaults to GET.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('', 'http://example.com/api'); \
                 x.send();",
            )
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].method, "GET", "the empty method defaults to GET");
    }

    #[test]
    fn should_fail_closed_when_the_open_gates_fail() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "var x = new XMLHttpRequest(); x.open(42, 'http://example.com/');",
            "var x = new XMLHttpRequest(); x.open('GET\\r\\nX: 1', 'http://example.com/');",
            "var x = new XMLHttpRequest(); x.open('GET', 42);",
            "var x = new XMLHttpRequest(); x.open('GET', 'ftp://example.com/');",
            "var x = new XMLHttpRequest(); x.open('GET', '/relative');",
            "var x = new XMLHttpRequest(); x.open('GET', '');",
        ] {
            let error = engine
                .evaluate(source)
                .expect_err("the malformed open fails closed");
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
            assert_eq!(
                engine.evaluate("x.readyState").expect("valid source"),
                ScriptValue::Number(0.0),
                "{source} left the instance UNSENT"
            );
        }
        assert!(
            engine
                .pending_fetches()
                .expect("the scan resolves")
                .is_empty(),
            "the gated opens queue nothing"
        );
    }

    #[test]
    fn should_fail_closed_when_send_is_not_allowed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        // Before open: the instance is UNSENT.
        let error = engine
            .evaluate("var x = new XMLHttpRequest(); x.send();")
            .expect_err("send before open fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            engine
                .pending_fetches()
                .expect("the scan resolves")
                .is_empty(),
            "the gated send queued nothing"
        );
        // The send() flag: a second send before the settle fails closed.
        let error = engine
            .evaluate(
                "var y = new XMLHttpRequest(); y.open('GET', 'http://example.com/a'); \
                 y.send(); y.send();",
            )
            .expect_err("the second send fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        // A non-string body fails closed (the v0 string-only posture).
        let error = engine
            .evaluate(
                "var w = new XMLHttpRequest(); w.open('GET', 'http://example.com/c'); \
                 w.send(42);",
            )
            .expect_err("the non-string body fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        // The only queued request is y's first send; settle it — the
        // instance reaches DONE and a further send fails closed.
        settle_ok(&mut engine, b"");
        let error = engine
            .evaluate("y.send();")
            .expect_err("send after DONE fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_settle_the_instance_with_onload_when_the_response_arrives() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/api'); \
                 x.onload = function () { \
                     window.__rs = x.readyState; \
                     window.__st = x.status; \
                     window.__rt = x.responseText; \
                     window.__this_rs = this.readyState; \
                     window.__this_st = this.status; \
                 }; \
                 x.send();",
            )
            .expect("valid source");
        settle_ok(&mut engine, b"hi");
        assert_eq!(
            engine.evaluate("window.__rs").expect("valid source"),
            ScriptValue::Number(4.0),
            "the settle moves the instance to DONE"
        );
        assert_eq!(
            engine.evaluate("window.__st").expect("valid source"),
            ScriptValue::Number(200.0)
        );
        assert_eq!(
            engine.evaluate("window.__rt").expect("valid source"),
            ScriptValue::String("hi".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__this_rs").expect("valid source"),
            ScriptValue::Number(4.0),
            "the handler runs with the instance as `this`"
        );
        assert_eq!(
            engine.evaluate("window.__this_st").expect("valid source"),
            ScriptValue::Number(200.0)
        );
    }

    #[test]
    fn should_settle_the_instance_with_onerror_when_the_network_fails() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/api'); \
                 x.onerror = function () { \
                     window.__rs = x.readyState; \
                     window.__st = x.status; \
                     window.__rt = x.responseText; \
                 }; \
                 x.send();",
            )
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        engine
            .settle_fetch(
                pending[0].id,
                FetchOutcome::NetworkError {
                    message: "connection refused".to_owned(),
                },
            )
            .expect("the settle resolves");
        assert_eq!(
            engine.evaluate("window.__rs").expect("valid source"),
            ScriptValue::Number(4.0),
            "the network error still reaches DONE"
        );
        assert_eq!(
            engine.evaluate("window.__st").expect("valid source"),
            ScriptValue::Number(0.0),
            "a network error leaves the status at 0"
        );
        assert_eq!(
            engine.evaluate("window.__rt").expect("valid source"),
            ScriptValue::String(String::new())
        );
    }

    #[test]
    fn should_settle_without_firing_when_no_handler_is_set() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/api'); \
                 x.send();",
            )
            .expect("valid source");
        settle_ok(&mut engine, b"hi");
        assert_eq!(
            engine.evaluate("x.readyState").expect("valid source"),
            ScriptValue::Number(4.0),
            "the instance settles even without handlers"
        );
        assert_eq!(
            engine.evaluate("x.status").expect("valid source"),
            ScriptValue::Number(200.0)
        );
    }

    #[test]
    fn should_report_a_handler_failure_and_consume_the_entry_when_a_handler_throws() {
        // The D56 timer posture extends: the settle consumes the entry
        // before the callback runs — a throwing handler spends the entry
        // and the failure reports through the seam taxonomy.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/api'); \
                 x.onload = function () { throw new Error('boom'); }; \
                 x.send();",
            )
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        let error = engine
            .settle_fetch(
                pending[0].id,
                FetchOutcome::Response {
                    status: 200,
                    url: "http://example.com/api".to_owned(),
                    body: b"hi".to_vec(),
                    headers: Vec::new(),
                },
            )
            .expect_err("the throwing handler fails the settle");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            engine
                .pending_fetches()
                .expect("the scan resolves")
                .is_empty(),
            "the entry is consumed even when the handler throws"
        );
    }

    #[test]
    fn should_ride_the_same_queue_as_fetch_when_mixed() {
        // One queue, one id space: the fetch queues first, the XHR send
        // second — registration order through the shared store.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/x'); \
                 fetch('http://example.com/f').then(function (r) { window.__fetch = r.status; }); \
                 x.onload = function () { window.__xhr = x.status; }; \
                 x.send();",
            )
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(pending.len(), 2, "the mixed queue carries both");
        assert_eq!(pending[0].url, "http://example.com/f");
        assert_eq!(pending[1].url, "http://example.com/x");
        engine
            .settle_fetch(
                pending[0].id,
                FetchOutcome::Response {
                    status: 200,
                    url: "http://example.com/f".to_owned(),
                    body: Vec::new(),
                    headers: Vec::new(),
                },
            )
            .expect("the settle resolves");
        engine
            .settle_fetch(
                pending[1].id,
                FetchOutcome::Response {
                    status: 201,
                    url: "http://example.com/x".to_owned(),
                    body: Vec::new(),
                    headers: Vec::new(),
                },
            )
            .expect("the settle resolves");
        engine.run_jobs().expect("the jobs flush");
        assert_eq!(
            engine.evaluate("window.__fetch").expect("valid source"),
            ScriptValue::Number(200.0)
        );
        assert_eq!(
            engine.evaluate("window.__xhr").expect("valid source"),
            ScriptValue::Number(201.0)
        );
    }

    #[test]
    fn should_reopen_reset_the_instance_when_open_runs_again() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/a'); \
                 x.send();",
            )
            .expect("valid source");
        settle_ok(&mut engine, b"one");
        engine
            .evaluate(
                "x.open('POST', 'http://example.com/b'); \
                 window.__rs = x.readyState; \
                 window.__st = x.status; \
                 window.__rt = x.responseText;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__rs").expect("valid source"),
            ScriptValue::Number(1.0),
            "the reopen resets to OPENED"
        );
        assert_eq!(
            engine.evaluate("window.__st").expect("valid source"),
            ScriptValue::Number(0.0)
        );
        assert_eq!(
            engine.evaluate("window.__rt").expect("valid source"),
            ScriptValue::String(String::new())
        );
        // The send() flag cleared: the reopened instance sends again.
        engine.evaluate("x.send('q=2');").expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].method, "POST");
        assert_eq!(pending[0].body, b"q=2".to_vec());
    }

    // --- Request headers (leg 81, D89) ---------------------------------------

    #[test]
    fn should_accumulate_and_ride_set_request_headers() {
        // The header list accumulates between open and send and rides the
        // queued request in call order (the D75 queue shape's extension).
        // Duplicate names ride as separate pairs in v0 — the browser's
        // comma-combining is a recorded refinement.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/api'); \
                 x.setRequestHeader('X-Token', 'abc'); \
                 x.setRequestHeader('Accept', 'text/plain'); \
                 x.setRequestHeader('Accept', 'application/json'); \
                 x.send();",
            )
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].headers,
            vec![
                ("X-Token".to_owned(), "abc".to_owned()),
                ("Accept".to_owned(), "text/plain".to_owned()),
                ("Accept".to_owned(), "application/json".to_owned()),
            ],
            "the pairs ride in call order; duplicates stay separate (v0)"
        );
    }

    #[test]
    fn should_fail_closed_when_set_request_headers_runs_outside_the_opened_state() {
        // The state gate (the InvalidStateError shape — a plain realm
        // Error in v0, the D76 send-gate posture): before open and after
        // send the header list is closed.
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.setRequestHeader('A', '1');",
            )
            .expect_err("setRequestHeader before open fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate(
                "var y = new XMLHttpRequest(); \
                 y.open('GET', 'http://example.com/a'); \
                 y.send(); \
                 y.setRequestHeader('A', '1');",
            )
            .expect_err("setRequestHeader after send fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(
            pending.len(),
            1,
            "only y's send queued (the gated header calls queue nothing)"
        );
    }

    #[test]
    fn should_reset_the_headers_when_open_runs_again() {
        // The reopen posture (the D76 send-flag reset's sibling): open()
        // clears the header list — the previous attempt's headers do not
        // ride the new request.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/a'); \
                 x.setRequestHeader('A', '1'); \
                 x.open('GET', 'http://example.com/b'); \
                 x.send();",
            )
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].headers,
            Vec::new(),
            "the reopen cleared the header list"
        );
        assert_eq!(pending[0].url, "http://example.com/b");
    }

    #[test]
    fn should_fail_closed_on_malformed_set_request_header() {
        // The gate class (the D89 shape — the fetch init's gates' sibling):
        // a non-string, a name outside the token class, and a value
        // carrying control characters all fail closed; the queue stays empty.
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "var x = new XMLHttpRequest(); x.open('GET', 'http://example.com/'); x.setRequestHeader(42, '1');",
            "var x = new XMLHttpRequest(); x.open('GET', 'http://example.com/'); x.setRequestHeader('A', 42);",
            "var x = new XMLHttpRequest(); x.open('GET', 'http://example.com/'); x.setRequestHeader('A B', '1');",
            // The escape sequences keep the JS source on one line; the
            // parsed value carries the CR/LF the gate rejects.
            "var x = new XMLHttpRequest(); x.open('GET', 'http://example.com/'); x.setRequestHeader('A\\r\\nB', '1');",
            "var x = new XMLHttpRequest(); x.open('GET', 'http://example.com/'); x.setRequestHeader('A', '1\\r\\nB: 2');",
            "var x = new XMLHttpRequest(); x.open('GET', 'http://example.com/'); x.setRequestHeader('', '1');",
        ] {
            let error = engine
                .evaluate(source)
                .expect_err(&format!("{source} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
        assert!(
            engine
                .pending_fetches()
                .expect("the scan resolves")
                .is_empty(),
            "the gated header calls queue nothing"
        );
    }

    #[test]
    fn should_fail_closed_when_set_request_headers_is_called_on_a_foreign_object() {
        // The D76 receiver gate extends to the new method.
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/a'); \
                 var set = x.setRequestHeader; \
                 set.call({}, 'A', '1');",
            )
            .expect_err("setRequestHeader on a foreign object fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_a_method_is_called_on_a_foreign_object() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 var open = x.open; \
                 open.call({});",
            )
            .expect_err("open on a foreign object fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 var send = x.send; \
                 send.call({});",
            )
            .expect_err("send on a foreign object fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        // A call without `new` is the browser's construct-failure shape.
        let error = engine
            .evaluate("XMLHttpRequest();")
            .expect_err("a call without new fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    // --- Response headers (leg 82, D90) ---------------------------------------

    /// Settles the single queued request with a `200` response carrying
    /// `headers` (the D90 response-header shape — the `settle_ok` sibling).
    fn settle_with_headers(engine: &mut JsEngine, headers: Vec<(String, String)>) {
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(pending.len(), 1, "exactly one request is queued");
        engine
            .settle_fetch(
                pending[0].id,
                FetchOutcome::Response {
                    status: 200,
                    url: "http://example.com/api".to_owned(),
                    body: b"hi".to_vec(),
                    headers,
                },
            )
            .expect("the settle resolves");
    }

    #[test]
    fn should_expose_response_headers_via_get_response_header() {
        // The D90 shape: the settle's response headers ride the instance's
        // hidden response list; getResponseHeader looks the name up
        // case-insensitively (the HTTP field-name rule), first match wins,
        // a missing name reads as null.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/a'); \
                 x.send();",
            )
            .expect("valid source");
        settle_with_headers(
            &mut engine,
            vec![
                ("Content-Type".to_owned(), "text/plain".to_owned()),
                ("X-Server".to_owned(), "nav".to_owned()),
            ],
        );
        engine
            .evaluate(
                "window.__ct = x.getResponseHeader('content-type'); \
                 window.__server = x.getResponseHeader('X-SERVER'); \
                 window.__missing = x.getResponseHeader('X-Nope');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__ct").expect("valid source"),
            ScriptValue::String("text/plain".to_owned()),
            "the lookup is ASCII case-insensitive"
        );
        assert_eq!(
            engine.evaluate("window.__server").expect("valid source"),
            ScriptValue::String("nav".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__missing").expect("valid source"),
            ScriptValue::Null,
            "a missing name reads as null"
        );
    }

    #[test]
    fn should_format_get_all_response_headers() {
        // The browser's header-string shape (the D125 probe-measured
        // shape — the D90 recorded trailing-CRLF item closes): each pair
        // as `name: value`, terminated by CRLF.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/a'); \
                 x.send();",
            )
            .expect("valid source");
        settle_with_headers(
            &mut engine,
            vec![
                ("Content-Type".to_owned(), "text/plain".to_owned()),
                ("X-Server".to_owned(), "nav".to_owned()),
            ],
        );
        engine
            .evaluate("window.__all = x.getAllResponseHeaders();")
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__all").expect("valid source"),
            ScriptValue::String("Content-Type: text/plain\r\nX-Server: nav\r\n".to_owned()),
            "each pair rides as `name: value` terminated by CRLF (the D125 probe shape)"
        );
    }

    #[test]
    fn should_expose_no_response_headers_after_a_network_error() {
        // The network-error settle leaves the response surface empty —
        // the lookup reads null, the whole-string read is empty.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/a'); \
                 x.send();",
            )
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        engine
            .settle_fetch(
                pending[0].id,
                FetchOutcome::NetworkError {
                    message: "the mock connector failed".to_owned(),
                },
            )
            .expect("the settle resolves");
        engine
            .evaluate(
                "window.__ct = x.getResponseHeader('Content-Type'); \
                 window.__all = x.getAllResponseHeaders();",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__ct").expect("valid source"),
            ScriptValue::Null
        );
        assert_eq!(
            engine.evaluate("window.__all").expect("valid source"),
            ScriptValue::String(String::new())
        );
    }

    #[test]
    fn should_reset_response_headers_when_open_runs_again() {
        // The reopen posture (the D89 header-list reset's sibling): open()
        // clears the response surface — the previous attempt's headers do
        // not ride the new request.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 x.open('GET', 'http://example.com/a'); \
                 x.send();",
            )
            .expect("valid source");
        settle_with_headers(&mut engine, vec![("X-Server".to_owned(), "nav".to_owned())]);
        engine
            .evaluate(
                "x.open('GET', 'http://example.com/b'); \
                 window.__ct = x.getResponseHeader('X-Server'); \
                 window.__all = x.getAllResponseHeaders();",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__ct").expect("valid source"),
            ScriptValue::Null,
            "the reopen cleared the response surface"
        );
        assert_eq!(
            engine.evaluate("window.__all").expect("valid source"),
            ScriptValue::String(String::new())
        );
    }

    #[test]
    fn should_fail_closed_when_a_response_method_is_called_on_a_foreign_object() {
        // The receiver gate (the D76 shape) extends to the D90 methods.
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 var get = x.getResponseHeader; \
                 get.call({});",
            )
            .expect_err("getResponseHeader on a foreign object fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate(
                "var x = new XMLHttpRequest(); \
                 var all = x.getAllResponseHeaders; \
                 all.call({});",
            )
            .expect_err("getAllResponseHeaders on a foreign object fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }
}
