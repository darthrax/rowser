//! The `history` v0 surface (docs/decisions.md D94, leg 86): the
//! WHATWG `History` API over a session-history stack in the realm's
//! hidden state (the D56 discipline) — `pushState`/`replaceState`
//! (with the url resolved through the D65 parser against the bound
//! document URL), `back`/`forward`/`go` (the index move + the
//! `popstate` dispatch over the D57/D61 event model), and the
//! `length`/`state`/`scrollRestoration` reads. The stack rides the
//! host-seeded shape: one entry per realm (the realm restarts per
//! navigation — the D79 posture), seeded by
//! [`bind_history`](crate::JsEngine::bind_history) from the document
//! URL. Every failure stays fail-closed on the
//! [`ScriptError`](crate::ScriptError) taxonomy — nothing panics, and
//! no vendored-engine type crosses this crate's API. The recorded v0
//! refinements live in D94.

use boa_engine::{
    Context, JsArgs, JsError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    native_function::NativeFunctionPointer,
    object::{FunctionObjectBuilder, ObjectInitializer, builtins::JsArray, builtins::JsFunction},
    property::Attribute,
};

use rowser_net::Url;

use crate::dom::{native_function, type_error};
use crate::engine::ScriptError;
use crate::events;

/// The global property carrying the `history` instance (`window ===
/// globalThis` — the D58 alias).
const HISTORY_PROPERTY: &str = "history";

/// The hidden marker tagging the realm's history instance (the D91/D76
/// receiver-gate discipline — a borrowed method or a foreign object fails
/// closed).
const MARKER_PROPERTY: &str = "__rowser_script_history";

/// The hidden marker the [`bind_history`](crate::JsEngine::bind_history)
/// seam sets — the one-shot gate (the D79/D84 bind precedent: a second
/// bind fails closed).
const BOUND_MARKER_PROPERTY: &str = "__rowser_script_history_bound";

/// The hidden property carrying the session-history stack (a `JsArray`
/// of entry objects — the D56 hidden-state discipline; the insertion
/// order is the stack order).
const STACK_PROPERTY: &str = "__rowser_script_history_stack";

/// The hidden property carrying the current index (a number — the entry
/// the realm rests on).
const INDEX_PROPERTY: &str = "__rowser_script_history_index";

/// The hidden property carrying one entry's url (a string — empty for
/// the unbound realm's seed).
const ENTRY_URL_PROPERTY: &str = "__rowser_script_history_entry_url";

/// The hidden property carrying one entry's state (any value — the v0
/// surface stores it as given; no structured clone, recorded).
const ENTRY_STATE_PROPERTY: &str = "__rowser_script_history_entry_state";

/// The hidden property carrying one entry's title (any value — stored
/// but not surfaced in v0, recorded).
const ENTRY_TITLE_PROPERTY: &str = "__rowser_script_history_entry_title";

/// The seam-error mapping (the D79/D84 bind precedent — a realm-state
/// failure is the engine taxonomy, never a panic).
fn seam_error(error: JsError) -> ScriptError {
    crate::engine::classify(&error)
}

/// Installs the `history` global into a fresh realm. Called from
/// [`JsEngine::new`](crate::JsEngine::new); fail-closed — a construction
/// failure is a [`ScriptError::Engine`]. The instance seeds a single
/// entry (the browser's `length >= 1` shape) with the empty url — the
/// unbound posture ([`bind_history`](crate::JsEngine::bind_history)
/// reseeds it from the document URL).
pub(crate) fn install(context: &mut Context) -> Result<(), ScriptError> {
    let history = build_history_instance(context).map_err(seam_error)?;
    context
        .global_object()
        .set(
            JsString::from(HISTORY_PROPERTY),
            JsValue::from(history),
            true,
            context,
        )
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    Ok(())
}

impl crate::engine::JsEngine {
    /// Seeds the realm's history stack from the document URL (D94): the
    /// single seed entry carries the URL's serialization (the D65
    /// `Display` — the single source), `None` seeds the empty url (the
    /// file/default-page posture — a relative `pushState` url has no
    /// base to resolve against there). One-shot per engine (the D79/D84
    /// bind precedent — a second bind fails closed as
    /// [`ScriptError::Engine`]); the realm restarts per navigation, so
    /// each fresh surface re-seeds (the D79 posture — the app-side
    /// session stack is the recorded future shape).
    pub fn bind_history(&mut self, url: Option<&Url>) -> Result<(), ScriptError> {
        let context = &mut self.context;
        let history = context
            .global_object()
            .get(JsString::from(HISTORY_PROPERTY), context)
            .map_err(seam_error)?
            .as_object()
            .ok_or_else(|| ScriptError::Engine("the history global is missing".to_owned()))?;
        let bound = history
            .get(JsString::from(BOUND_MARKER_PROPERTY), context)
            .map_err(seam_error)?;
        if bound.as_boolean() == Some(true) {
            return Err(ScriptError::Engine(
                "history is already bound to this realm".to_owned(),
            ));
        }
        let url_text = url.map(|url| url.to_string()).unwrap_or_default();
        let seed =
            build_entry(url_text, JsValue::null(), JsValue::null(), context).map_err(seam_error)?;
        let stack = JsArray::new(context).map_err(seam_error)?;
        stack.push(seed, context).map_err(seam_error)?;
        history
            .set(
                JsString::from(STACK_PROPERTY),
                JsValue::from(JsObject::from(stack)),
                true,
                context,
            )
            .map_err(seam_error)?;
        history
            .set(
                JsString::from(INDEX_PROPERTY),
                JsValue::from(0),
                true,
                context,
            )
            .map_err(seam_error)?;
        history
            .set(
                JsString::from(BOUND_MARKER_PROPERTY),
                JsValue::from(true),
                true,
                context,
            )
            .map_err(seam_error)?;
        Ok(())
    }
}

/// Builds the `history` instance: the marker, the seeded stack (one
/// entry — the empty url, no state, no title), the index, the
/// `scrollRestoration` data property (the browser's default — inert in
/// v0, recorded), the `length`/`state` accessors (the `classList.length`
/// precedent — no setter in v0), and the five methods as own properties
/// (the D91/D93 no-prototype-layer posture, recorded).
fn build_history_instance(context: &mut Context) -> JsResult<JsObject> {
    let seed = build_entry(String::new(), JsValue::null(), JsValue::null(), context)?;
    let stack = JsArray::new(context)?;
    stack.push(seed, context)?;
    // The functions are built before the initializer borrows the context
    // mutably (the events.rs `make_event` precedent).
    let length_get = native_function(context, "length", length_get_shim);
    let state_get = native_function(context, "state", state_get_shim);
    let push_state = method(context, "pushState", 3, push_state_shim);
    let replace_state = method(context, "replaceState", 3, replace_state_shim);
    let back = method(context, "back", 0, back_shim);
    let forward = method(context, "forward", 0, forward_shim);
    let go = method(context, "go", 1, go_shim);
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(
            JsString::from(MARKER_PROPERTY),
            JsValue::from(true),
            Attribute::all(),
        )
        .property(
            JsString::from(STACK_PROPERTY),
            JsObject::from(stack),
            Attribute::all(),
        )
        .property(
            JsString::from(INDEX_PROPERTY),
            JsValue::from(0),
            Attribute::all(),
        )
        .property(
            JsString::from("scrollRestoration"),
            JsString::from("auto"),
            Attribute::all(),
        )
        .accessor(
            JsString::from("length"),
            Some(length_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("state"),
            Some(state_get),
            None,
            Attribute::all(),
        )
        .property(JsString::from("pushState"), push_state, Attribute::all())
        .property(
            JsString::from("replaceState"),
            replace_state,
            Attribute::all(),
        )
        .property(JsString::from("back"), back, Attribute::all())
        .property(JsString::from("forward"), forward, Attribute::all())
        .property(JsString::from("go"), go, Attribute::all());
    Ok(initializer.build())
}

/// One named native method (the url.rs constructor shape — the declared
/// length rides).
fn method(
    context: &mut Context,
    name: &str,
    length: usize,
    shim: NativeFunctionPointer,
) -> JsFunction {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(shim))
        .name(name)
        .length(length)
        .build()
}

/// Builds one stack entry (the D56 hidden-state discipline — the url is
/// a string, the state and title ride as given: no structured clone in
/// v0, recorded).
fn build_entry(
    url: String,
    state: JsValue,
    title: JsValue,
    context: &mut Context,
) -> JsResult<JsObject> {
    Ok(ObjectInitializer::new(context)
        .property(
            JsString::from(ENTRY_URL_PROPERTY),
            JsString::from(url),
            Attribute::all(),
        )
        .property(
            JsString::from(ENTRY_STATE_PROPERTY),
            state,
            Attribute::all(),
        )
        .property(
            JsString::from(ENTRY_TITLE_PROPERTY),
            title,
            Attribute::all(),
        )
        .build())
}

/// The receiver gate (the D91/D76 marker discipline): `this` must be the
/// realm's history instance — a borrowed method or a foreign object is a
/// `TypeError`. `who` names the member in the message.
fn require_history_instance(
    this: &JsValue,
    who: &str,
    context: &mut Context,
) -> JsResult<JsObject> {
    let object = this.as_object().ok_or_else(|| {
        type_error(format!(
            "Failed to execute '{who}' on 'History': not a History instance"
        ))
    })?;
    let marker = object.get(JsString::from(MARKER_PROPERTY), context)?;
    if marker.as_boolean() != Some(true) {
        return Err(type_error(format!(
            "Failed to execute '{who}' on 'History': not a History instance"
        )));
    }
    Ok(object)
}

/// Reads the hidden stack (fail-closed — a foreign receiver reads
/// `undefined`, a tampered value a non-array; both are a `TypeError`,
/// the D56 class).
fn read_stack(history: &JsObject, context: &mut Context) -> JsResult<JsArray> {
    let value = history.get(JsString::from(STACK_PROPERTY), context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("history: the stack is malformed"))?;
    JsArray::from_object(object).map_err(|_| type_error("history: the stack is malformed"))
}

/// Reads the hidden index (fail-closed — a non-number, a non-finite,
/// a fractional, or an out-of-range index is a `TypeError`, the D56
/// class). `who` names the member in the message.
fn read_index(
    history: &JsObject,
    stack: &JsArray,
    who: &str,
    context: &mut Context,
) -> JsResult<usize> {
    let value = history.get(JsString::from(INDEX_PROPERTY), context)?;
    let number = value.to_number(context)?;
    if !number.is_finite() || number < 0.0 || number.fract() != 0.0 {
        return Err(type_error(format!(
            "Failed to execute '{who}' on 'History': the history index is malformed"
        )));
    }
    let index = number as usize;
    if index as u64 >= stack.length(context)? {
        return Err(type_error(format!(
            "Failed to execute '{who}' on 'History': the history index is malformed"
        )));
    }
    Ok(index)
}

/// Reads the entry at `index` (fail-closed — a tampered non-object
/// member is a `TypeError`, the D56 class).
fn read_entry_at(stack: &JsArray, index: usize, context: &mut Context) -> JsResult<JsObject> {
    let value = stack.at(index as i64, context)?;
    value
        .as_object()
        .ok_or_else(|| type_error("history: the entry is malformed"))
}

/// Reads one entry's url (fail-closed — a tampered non-string is a
/// `TypeError`; the empty string is legal — the unbound seed).
fn read_entry_url(entry: &JsObject, context: &mut Context) -> JsResult<String> {
    let value = entry.get(JsString::from(ENTRY_URL_PROPERTY), context)?;
    if !value.is_string() {
        return Err(type_error("history: the entry url is malformed"));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// The url argument of `pushState`/`replaceState` (the browser's shape):
/// absent or `null` keeps the current entry's url; a string parses —
/// absolute through the D65 parser, relative resolved against the
/// current entry's url (an empty or unparseable current url fails
/// closed — the D65 posture); anything else is a `TypeError` (the D90
/// string-gate shape — no Web IDL coercion, recorded). The result is
/// the normalized serialization (the D65 `Display` — the single source).
fn resolve_entry_url(
    history: &JsObject,
    url: JsValue,
    who: &str,
    context: &mut Context,
) -> JsResult<String> {
    if url.is_undefined() || url.is_null() {
        let stack = read_stack(history, context)?;
        let index = read_index(history, &stack, who, context)?;
        let entry = read_entry_at(&stack, index, context)?;
        return read_entry_url(&entry, context);
    }
    if !url.is_string() {
        return Err(type_error(format!(
            "Failed to execute '{who}' on 'History': the url must be a string"
        )));
    }
    let text = url
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default();
    if let Ok(parsed) = Url::parse(&text) {
        return Ok(parsed.to_string());
    }
    let stack = read_stack(history, context)?;
    let index = read_index(history, &stack, who, context)?;
    let entry = read_entry_at(&stack, index, context)?;
    let current = read_entry_url(&entry, context)?;
    if current.is_empty() {
        return Err(invalid_url_error(who));
    }
    let base = Url::parse(&current).map_err(|_| invalid_url_error(who))?;
    base.resolve(&text)
        .map(|resolved| resolved.to_string())
        .map_err(|_| invalid_url_error(who))
}

/// The browser's `TypeError` shape for a url the D65 parser cannot land.
fn invalid_url_error(who: &str) -> JsError {
    type_error(format!(
        "Failed to execute '{who}' on 'History': the url is invalid"
    ))
}

/// The `history.pushState(state[, title[, url]])` method: appends one
/// entry after the current index — discarding the forward entries (the
/// browser shape — a push after `back` truncates the discarded runs)
/// — and moves the index onto it. `popstate` does not fire (the browser
/// shape). The state and title ride as given (no structured clone,
/// recorded); the url gate rides [`resolve_entry_url`].
fn push_state_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let history = require_history_instance(this, "pushState", context)?;
    let state = args.get_or_undefined(0).clone();
    let title = args.get_or_undefined(1).clone();
    let url_text = resolve_entry_url(
        &history,
        args.get_or_undefined(2).clone(),
        "pushState",
        context,
    )?;
    let stack = read_stack(&history, context)?;
    let index = read_index(&history, &stack, "pushState", context)?;
    truncate_forward(&stack, index, context)?;
    let entry = build_entry(url_text, state, title, context)?;
    stack.push(entry, context)?;
    let new_index = stack.length(context)? - 1;
    history.set(
        JsString::from(INDEX_PROPERTY),
        JsValue::from(new_index as f64),
        true,
        context,
    )?;
    Ok(JsValue::undefined())
}

/// The `history.replaceState(state[, title[, url]])` method: replaces
/// the entry the index rests on (discarding the forward entries — the
/// same truncation as `pushState`, the browser shape). The index does
/// not move and `popstate` does not fire.
fn replace_state_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let history = require_history_instance(this, "replaceState", context)?;
    let state = args.get_or_undefined(0).clone();
    let title = args.get_or_undefined(1).clone();
    let url_text = resolve_entry_url(
        &history,
        args.get_or_undefined(2).clone(),
        "replaceState",
        context,
    )?;
    let stack = read_stack(&history, context)?;
    let index = read_index(&history, &stack, "replaceState", context)?;
    truncate_forward(&stack, index, context)?;
    let entry = build_entry(url_text, state, title, context)?;
    let replacement = [JsValue::from(entry)];
    stack.splice(index as u32, Some(1), &replacement, context)?;
    Ok(JsValue::undefined())
}

/// Drops every entry after `index` (the push/replace truncation — the
/// browser's shape: the forward runs a `back` parked on are discarded
/// by the next mutation).
fn truncate_forward(stack: &JsArray, index: usize, context: &mut Context) -> JsResult<()> {
    let length = stack.length(context)?;
    if length > (index + 1) as u64 {
        stack.splice((index + 1) as u32, None, &[], context)?;
    }
    Ok(())
}

/// The `history.back()` method: the index minus one.
fn back_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    move_history(this, -1, "back", context)
}

/// The `history.forward()` method: the index plus one.
fn forward_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    move_history(this, 1, "forward", context)
}

/// The `history.go([delta])` method: the index plus `delta` (truncated
/// toward zero — the v0 numeric gate, the classList.item posture; a
/// non-number or a non-finite delta is a `TypeError`, recorded — no
/// Web IDL coercion). The absent delta and the zero delta are no-ops —
/// the reload surface is not modeled in v0 (recorded).
fn go_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = args.get_or_undefined(0);
    if value.is_undefined() {
        return Ok(JsValue::undefined());
    }
    if !value.is_number() {
        return Err(type_error(
            "Failed to execute 'go' on 'History': the delta must be a number",
        ));
    }
    let number = value.as_number().unwrap_or(f64::NAN);
    if !number.is_finite() {
        return Err(type_error(
            "Failed to execute 'go' on 'History': the delta must be a finite number",
        ));
    }
    let delta = number.trunc() as i64;
    if delta == 0 {
        return Ok(JsValue::undefined());
    }
    move_history(this, delta, "go", context)
}

/// The shared index move (back/forward/go): out-of-range targets are
/// no-ops (the browser shape — no error, no dispatch); an in-range move
/// sets the index first (the `popstate` listener reads the moved
/// `history.state` — the browser's shape), then dispatches `popstate`
/// over the realm's global object (the `window` target — the D57/D61
/// event model) carrying the landed entry's state.
fn move_history(this: &JsValue, delta: i64, who: &str, context: &mut Context) -> JsResult<JsValue> {
    let history = require_history_instance(this, who, context)?;
    let stack = read_stack(&history, context)?;
    let index = read_index(&history, &stack, who, context)? as i64;
    let length = stack.length(context)? as i64;
    let target = index + delta;
    if target < 0 || target >= length {
        return Ok(JsValue::undefined());
    }
    history.set(
        JsString::from(INDEX_PROPERTY),
        JsValue::from(target as f64),
        true,
        context,
    )?;
    let entry = read_entry_at(&stack, target as usize, context)?;
    let state = entry.get(JsString::from(ENTRY_STATE_PROPERTY), context)?;
    let event = events::make_event(context, "popstate".to_owned(), true, false, false, None)?;
    event.set(JsString::from("state"), state, true, context)?;
    let window = context.global_object();
    // Script-originated (the back/forward/go shim runs inside the caller's
    // JS frame): the jobs defer to the script task's end (D115).
    events::dispatch_event_object(context, &window, &event, events::DispatchDrain::Deferred)?;
    Ok(JsValue::undefined())
}

/// The `history.length` getter: the stack's length (the browser's
/// `length >= 1` shape — the realm seeds one entry).
fn length_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let history = require_history_instance(this, "length", context)?;
    let stack = read_stack(&history, context)?;
    Ok(JsValue::from(stack.length(context)? as f64))
}

/// The `history.state` getter: the entry the index rests on's state
/// (`null` for the seed — the browser's shape).
fn state_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let history = require_history_instance(this, "state", context)?;
    let stack = read_stack(&history, context)?;
    let index = read_index(&history, &stack, "state", context)?;
    let entry = read_entry_at(&stack, index, context)?;
    entry.get(JsString::from(ENTRY_STATE_PROPERTY), context)
}

/// The realm's `history` global object (fail-closed — a missing global is
/// a `TypeError`, the D56 class). The `location` surface rides the
/// current entry through these helpers (the D94 recorded companion —
/// the push/replace url update is observable through `location`).
pub(crate) fn global_history(context: &mut Context) -> JsResult<JsObject> {
    context
        .global_object()
        .get(JsString::from(HISTORY_PROPERTY), context)?
        .as_object()
        .ok_or_else(|| type_error("history: the global is missing"))
}

/// Reads the current history entry's url (the entry the index rests on).
/// Fail-closed on a missing history global or a tampered stack/index/
/// entry (the D56 class — the same readers the `history` methods ride).
pub(crate) fn read_current_entry_url(context: &mut Context) -> JsResult<String> {
    let history = global_history(context)?;
    let stack = read_stack(&history, context)?;
    let index = read_index(&history, &stack, "location", context)?;
    let entry = read_entry_at(&stack, index, context)?;
    read_entry_url(&entry, context)
}

/// Replaces the current history entry's url in place (the `location.hash`
/// same-document mutation — the entry mutates, no new entry is pushed,
/// recorded). Fail-closed on a missing history global or a tampered
/// stack/index/entry (the D56 class).
pub(crate) fn set_current_entry_url(context: &mut Context, url: String) -> JsResult<()> {
    let history = global_history(context)?;
    let stack = read_stack(&history, context)?;
    let index = read_index(&history, &stack, "location", context)?;
    let entry = read_entry_at(&stack, index, context)?;
    entry.set(
        JsString::from(ENTRY_URL_PROPERTY),
        JsValue::from(JsString::from(url)),
        true,
        context,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::engine::{JsEngine, ScriptError, ScriptValue};
    use rowser_net::Url;

    fn engine() -> JsEngine {
        JsEngine::new().expect("the engine builds")
    }

    fn flag(engine: &mut JsEngine, name: &str) -> ScriptValue {
        engine
            .evaluate(&format!("window.{name}"))
            .expect("valid source")
    }

    #[test]
    fn should_seed_a_single_entry_and_expose_the_v0_surface() {
        let mut engine = engine();
        engine
            .evaluate(
                "window.__len = history.length; \
                 window.__state = history.state; \
                 window.__scroll = history.scrollRestoration; \
                 window.__identity = window.history === history; \
                 window.__typeof = typeof history;",
            )
            .expect("valid source");
        assert_eq!(
            flag(&mut engine, "__len"),
            ScriptValue::Number(1.0),
            "the realm seeds a single history entry (the browser's length >= 1 shape)"
        );
        assert_eq!(
            flag(&mut engine, "__state"),
            ScriptValue::Null,
            "the seed entry carries no state"
        );
        assert_eq!(
            flag(&mut engine, "__scroll"),
            ScriptValue::String("auto".to_owned()),
            "scrollRestoration rides the browser's default (inert in v0 — recorded)"
        );
        assert_eq!(
            flag(&mut engine, "__identity"),
            ScriptValue::Boolean(true),
            "history is the window property (window === globalThis — the D58 alias)"
        );
        assert_eq!(
            flag(&mut engine, "__typeof"),
            ScriptValue::String("object".to_owned())
        );
    }

    #[test]
    fn should_push_state_grow_the_stack_and_truncate_forward_entries() {
        let mut engine = engine();
        engine
            .evaluate(
                "history.pushState({step: 1}, ''); \
                 history.pushState({step: 2}, ''); \
                 window.__len = history.length; \
                 window.__state = history.state.step; \
                 history.back(); \
                 window.__after_back = history.state.step; \
                 window.__len_after_back = history.length; \
                 history.pushState({step: 3}, ''); \
                 window.__len_after_push = history.length; \
                 window.__state_after_push = history.state.step;",
            )
            .expect("valid source");
        assert_eq!(flag(&mut engine, "__len"), ScriptValue::Number(3.0));
        assert_eq!(
            flag(&mut engine, "__state"),
            ScriptValue::Number(2.0),
            "the state reads the entry the index rests on"
        );
        assert_eq!(
            flag(&mut engine, "__after_back"),
            ScriptValue::Number(1.0),
            "back moves the index to the previous entry"
        );
        assert_eq!(
            flag(&mut engine, "__len_after_back"),
            ScriptValue::Number(3.0),
            "back moves the index — it does not shrink the stack"
        );
        assert_eq!(
            flag(&mut engine, "__len_after_push"),
            ScriptValue::Number(3.0),
            "pushState after back truncates the forward entry and appends one — the count stays, the forward content is gone (no truncation would read 4)"
        );
        assert_eq!(
            flag(&mut engine, "__state_after_push"),
            ScriptValue::Number(3.0)
        );
    }

    #[test]
    fn should_replace_state_in_place_without_growing_the_stack() {
        let mut engine = engine();
        engine
            .evaluate(
                "history.pushState({a: 1}, ''); \
                 history.replaceState({b: 2}, ''); \
                 window.__len = history.length; \
                 window.__state = history.state.b;",
            )
            .expect("valid source");
        assert_eq!(
            flag(&mut engine, "__len"),
            ScriptValue::Number(2.0),
            "replaceState replaces in place — the stack does not grow"
        );
        assert_eq!(flag(&mut engine, "__state"), ScriptValue::Number(2.0));
    }

    #[test]
    fn should_fire_popstate_with_the_entry_state_when_moving_and_not_when_pushing() {
        let mut engine = engine();
        engine
            .evaluate(
                "window.__fired = 'none'; \
                 window.addEventListener('popstate', function (e) { \
                     window.__fired = e.type + ':' + \
                         (e.state === null ? 'null' : e.state.step); \
                 }); \
                 history.pushState({step: 1}, ''); \
                 history.pushState({step: 2}, ''); \
                 window.__after_push = window.__fired; \
                 history.back(); \
                 window.__after_back = window.__fired; \
                 history.forward();",
            )
            .expect("valid source");
        assert_eq!(
            flag(&mut engine, "__after_push"),
            ScriptValue::String("none".to_owned()),
            "pushState does not fire popstate (the browser shape)"
        );
        assert_eq!(
            flag(&mut engine, "__after_back"),
            ScriptValue::String("popstate:1".to_owned()),
            "the move fires popstate carrying the entry's state"
        );
        assert_eq!(
            flag(&mut engine, "__fired"),
            ScriptValue::String("popstate:2".to_owned()),
            "forward moves the index back up and fires again"
        );
    }

    #[test]
    fn should_resolve_a_push_state_url_against_the_bound_document_url() {
        let mut engine = engine();
        let base = Url::parse("http://a.com/dir/page").expect("the test url parses");
        engine
            .bind_history(Some(&base))
            .expect("the binding resolves");
        engine
            .evaluate(
                "history.pushState(null, '', 'next.html'); \
                 window.__relative = \
                     history.__rowser_script_history_stack[1].__rowser_script_history_entry_url; \
                 history.pushState(null, '', 'http://b.com/x'); \
                 window.__absolute = \
                     history.__rowser_script_history_stack[2].__rowser_script_history_entry_url; \
                 history.pushState(null); \
                 window.__kept = \
                     history.__rowser_script_history_stack[3].__rowser_script_history_entry_url;",
            )
            .expect("valid source");
        assert_eq!(
            flag(&mut engine, "__relative"),
            ScriptValue::String("http://a.com/dir/next.html".to_owned()),
            "the relative url resolves through the D65 rules against the bound document URL"
        );
        assert_eq!(
            flag(&mut engine, "__absolute"),
            ScriptValue::String("http://b.com/x".to_owned()),
            "the absolute url rides as given (normalized by the D65 parse)"
        );
        assert_eq!(
            flag(&mut engine, "__kept"),
            ScriptValue::String("http://b.com/x".to_owned()),
            "a push without a url keeps the current entry's url"
        );
    }

    #[test]
    fn should_fail_closed_on_a_malformed_or_non_string_push_state_url() {
        // The unbound realm's seed url is empty — a relative url has no
        // base to resolve against, and a malformed absolute url has no
        // parser to land on: both fail closed (the D65 posture).
        for source in [
            "history.pushState(null, '', 'next.html');",
            "history.pushState(null, '', 'not a url');",
            "history.pushState(null, '', 42);",
            "history.pushState(null, '', true);",
        ] {
            let mut engine = engine();
            let error = engine
                .evaluate(source)
                .expect_err(&format!("{source} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
        let mut engine = engine();
        let base = Url::parse("http://a.com/").expect("the test url parses");
        engine
            .bind_history(Some(&base))
            .expect("the binding resolves");
        let error = engine
            .evaluate("history.pushState(null, '', 'http://exa mple.com/');")
            .expect_err("a malformed url fails closed even against a valid base");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_on_a_foreign_or_tampered_receiver() {
        // The D56 tamper class: the hidden stack/index/entries are
        // host-written; a borrowed method or a tampered field fails
        // closed rather than failing the read.
        for source in [
            "var f = history.pushState; f({}, '');",
            "var g = history.back; g();",
            "history.__rowser_script_history_index = 99; history.state;",
            "history.__rowser_script_history_index = -1; history.state;",
            "history.__rowser_script_history_stack = 42; history.length;",
            "history.__rowser_script_history_stack = 42; history.back();",
            "history.__rowser_script_history_stack[0] = 42; history.state;",
        ] {
            let mut engine = engine();
            let error = engine
                .evaluate(source)
                .expect_err(&format!("{source} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_no_op_at_the_stack_edges_and_on_a_zero_delta() {
        let mut engine = engine();
        engine
            .evaluate(
                "window.__fired = 'none'; \
                 window.addEventListener('popstate', function () { \
                     window.__fired = 'fired'; \
                 }); \
                 history.back(); \
                 history.go(0); \
                 history.go(); \
                 history.go(99); \
                 history.go(-99); \
                 history.pushState({x: 1}, ''); \
                 history.go(1); \
                 window.__state = history.state === null ? 'null' : history.state.x;",
            )
            .expect("valid source");
        assert_eq!(
            flag(&mut engine, "__fired"),
            ScriptValue::String("none".to_owned()),
            "the edges and the zero/absent delta never move — no popstate, no error"
        );
        assert_eq!(
            flag(&mut engine, "__state"),
            ScriptValue::Number(1.0),
            "the stack still holds the pushed entry"
        );
    }

    #[test]
    fn should_fail_closed_on_a_non_numeric_go_delta() {
        for source in [
            "history.go('1');",
            "history.go(NaN);",
            "history.go(Infinity);",
            "history.go({});",
        ] {
            let mut engine = engine();
            let error = engine
                .evaluate(source)
                .expect_err(&format!("{source} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_truncate_a_fractional_go_delta_toward_zero() {
        let mut engine = engine();
        engine
            .evaluate(
                "history.pushState({x: 1}, ''); \
                 window.__fired = 'none'; \
                 window.addEventListener('popstate', function () { \
                     window.__fired = 'moved'; \
                 }); \
                 history.go(-1.5); \
                 window.__state = history.state === null ? 'null' : history.state.x;",
            )
            .expect("valid source");
        assert_eq!(
            flag(&mut engine, "__fired"),
            ScriptValue::String("moved".to_owned()),
            "-1.5 truncates toward zero to -1 — the move happens"
        );
        assert_eq!(
            flag(&mut engine, "__state"),
            ScriptValue::String("null".to_owned()),
            "the move lands on the seed entry (no state)"
        );
    }
}
