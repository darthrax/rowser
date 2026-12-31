//! Event model v0: the event surface over the JS seam
//! (docs/decisions.md D57, leg 49; propagation D61, leg 53; listener
//! options + capture-qualified removal D112, leg 104; the event-phase
//! property + the phase constants D113, leg 105; registration dedup
//! D116, leg 108).
//!
//! The `Event`/`CustomEvent` constructors and the
//! `addEventListener`/`removeEventListener`/`dispatchEvent` methods land atop
//! the D56 binding pattern: safe function-pointer shims (the workspace denies
//! `unsafe_code`; the constructors ride Boa's safe `FunctionObjectBuilder`
//! constructor path), and the listener state rides the target object itself —
//! a hidden `__rowser_script_event_listeners` property per target. Targets
//! include the realm's global object, the DOM bridge's per-element nodes
//! (D58), and any object the methods are borrowed onto.
//!
//! Dispatch walks the realm tree (D61): the target's `parent` chain builds
//! the propagation path — the window (the realm's global object) joins it
//! ahead of the document when the chain root is the document — and the
//! event runs capture phase (outermost inward, `capture: true`
//! registrations), at-target (registration order, both kinds), and bubble
//! phase (innermost outward, gated on the event's `bubbles` flag). The
//! event's `eventPhase` property tracks the running phase (1 capturing,
//! 2 at-target, 3 bubbling — the probe-measured browser shape) and resets
//! to NONE (0) at the dispatch tail (D113). The microtask-drain policy
//! (D115) follows the probe-measured browser rule — the checkpoint runs
//! when the JS execution-context stack empties: a host-originated dispatch
//! (the app's click path) drains its jobs **between listeners**, and a
//! script-originated dispatch (the `dispatchEvent`/`click()` shims,
//! popstate, hashchange) defers them to the script task's end — the host
//! tick's job checkpoint or an explicit `run_jobs`. A target
//! without DOM state (the global object, a borrowed-method plain object) or
//! a detached node is its own path — the window never joins. Listeners fire
//! in registration order per node; `stopImmediatePropagation` skips the rest
//! of the node and every later node; `stopPropagation` completes the current
//! node's listeners and halts every later node (the spec scoping); a
//! throwing listener ends the dispatch without consuming the registration
//! (browsers report-and-continue — the v0 seam fails closed, recorded); and
//! the listener's promise jobs drain per the dispatch's drain policy
//! ([`DispatchDrain`]). Identical registrations are deduplicated at add
//! time (the DOM "add" rule — D116): an existing registration matching the
//! event type, the callback identity, and the capture flag wins — the new
//! registration is not added, consumes no id, and the existing entry's
//! `once`/`passive` flags ride.
//! Every failure stays fail-closed on the
//! [`ScriptError`](crate::ScriptError) taxonomy — nothing panics, and no
//! vendored-engine type crosses this crate's API.

use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    native_function::NativeFunctionPointer,
    object::{FunctionObjectBuilder, ObjectInitializer},
    property::{Attribute, PropertyKey},
};

use crate::engine::ScriptError;

/// The per-target hidden property carrying the listener store
/// (`nextId`/`entries`). Page script could inspect or tamper with it — the
/// v0 realm has no isolation beyond the seam (the recorded D56 refinement
/// class).
const LISTENERS_PROPERTY: &str = "__rowser_script_event_listeners";

/// The event object's hidden `stopPropagation` flag (set by the method; read
/// by the dispatcher — a plain-object property like the rest of the event's
/// state, recorded in the D56 tamper class).
const STOP_PROPAGATION_FLAG: &str = "__stopPropagation";

/// The event object's hidden `stopImmediatePropagation` flag.
const STOP_IMMEDIATE_PROPAGATION_FLAG: &str = "__stopImmediatePropagation";

/// The event object's hidden passive-call marker (D112): the dispatcher
/// sets it around a `passive: true` listener's invocation and [`prevent_default_shim`]
/// reads it — a passive listener's `preventDefault` is ignored (the
/// probe-measured browser shape: `defaultPrevented` stays `false` and the
/// dispatch result stays `true`). A plain-object property like the rest of
/// the event's state (the D56 tamper class — a tampered non-boolean marker
/// reads inert through [`read_flag`], and the dispatcher resets it after
/// every passive invocation so it never leaks into a later listener).
const PASSIVE_CALL_FLAG: &str = "__passiveListenerCall";

/// The event-phase values (the browser's `Event` constants — the DOM spec's
/// phase shape; the probe-measured values, D113). The `eventPhase` property
/// is a plain data property like the rest of the event's state (the D57
/// plain-object posture — the browser's getter-only shape is the recorded
/// divergence, the D56 tamper class).
const PHASE_NONE: u32 = 0;
/// The capturing phase value (`Event.CAPTURING_PHASE`).
const PHASE_CAPTURING: u32 = 1;
/// The at-target phase value (`Event.AT_TARGET`).
const PHASE_AT_TARGET: u32 = 2;
/// The bubbling phase value (`Event.BUBBLING_PHASE`).
const PHASE_BUBBLING: u32 = 3;

/// The dispatch's microtask-drain policy (D115 — the probe-measured browser
/// rule: the microtask checkpoint runs when the JS execution-context stack
/// empties). A **host-originated** dispatch (the app's click path — no JS
/// frame is on the stack when the dispatch runs) empties the stack at every
/// listener return, so its jobs drain **between listeners**: listener N's
/// microtask runs before listener N+1, and a microtask drained mid-dispatch
/// reads the event's running phase. A **script-originated** dispatch (the
/// `dispatchEvent`/`click()` shims, popstate, hashchange — the caller's JS
/// frame stays on the stack through the dispatch) never empties it
/// mid-dispatch, so its jobs stay pending through the dispatch and drain at
/// the script task's end — the host tick's job checkpoint (the D73 drain
/// step) or an explicit [`JsEngine::run_jobs`](crate::JsEngine::run_jobs);
/// by then the phase has reset, so those microtasks read NONE (D113).
#[derive(Clone, Copy)]
pub(crate) enum DispatchDrain {
    /// Drain promise jobs after every successful listener invocation
    /// (host-originated dispatch).
    PerListener,
    /// Keep the jobs pending through the dispatch; the host tick's job
    /// checkpoint (or an explicit `run_jobs`) drains them (script-originated
    /// dispatch).
    Deferred,
}

/// Installs the event-model globals into a fresh realm. Called from
/// [`JsEngine::new`](crate::JsEngine::new); fail-closed — a construction
/// failure is a [`ScriptError::Engine`].
pub(crate) fn install(context: &mut Context) -> Result<(), ScriptError> {
    register_callable(context, "addEventListener", 2, add_event_listener_shim)?;
    register_callable(
        context,
        "removeEventListener",
        2,
        remove_event_listener_shim,
    )?;
    register_callable(context, "dispatchEvent", 1, dispatch_event_shim)?;
    let event_constructor = register_constructor(context, "Event", 1, event_shim)?;
    // The phase constants ride the constructor (the browser shape —
    // `Event.NONE` and friends, the D100 WebSocket-statics precedent; not
    // on the global object — the probe-measured shape: the browser's
    // `window.CAPTURING_PHASE` is `undefined`). `CustomEvent` does not
    // inherit them — no prototype layer (the D91/D93 posture; the browser's
    // prototype-chain access is the recorded divergence).
    for (name, value) in [
        ("NONE", PHASE_NONE),
        ("CAPTURING_PHASE", PHASE_CAPTURING),
        ("AT_TARGET", PHASE_AT_TARGET),
        ("BUBBLING_PHASE", PHASE_BUBBLING),
    ] {
        event_constructor
            .set(JsString::from(name), value, true, context)
            .map_err(|error| ScriptError::Engine(error.to_string()))?;
    }
    register_constructor(context, "CustomEvent", 1, custom_event_shim)?;
    Ok(())
}

/// Registers a non-constructible global builtin callable (the D56 form).
fn register_callable(
    context: &mut Context,
    name: &str,
    length: usize,
    shim: NativeFunctionPointer,
) -> Result<(), ScriptError> {
    context
        .register_global_builtin_callable(
            JsString::from(name),
            length,
            NativeFunction::from_fn_ptr(shim),
        )
        .map_err(|error| ScriptError::Engine(error.to_string()))
}

/// Registers a constructible global function (the safe
/// `FunctionObjectBuilder::constructor(true)` path — no `unsafe` closure
/// capture). The shim ignores `this` and returns the object it built, so the
/// same shim serves `new Event(...)` (Boa's construct path takes a returned
/// object as the result) and a plain call.
fn register_constructor(
    context: &mut Context,
    name: &str,
    length: usize,
    shim: NativeFunctionPointer,
) -> Result<JsObject, ScriptError> {
    let function = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(shim))
        .constructor(true)
        .name(name)
        .length(length)
        .build();
    context
        .global_object()
        .set(JsString::from(name), function.clone(), true, context)
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    Ok(function.into())
}

/// A native `TypeError` for the fail-closed binding failures.
fn type_error(message: impl Into<std::borrow::Cow<'static, str>>) -> JsError {
    JsError::from_native(JsNativeError::typ().with_message(message))
}

/// Resolves the event target from the shim's `this`. A bare global call
/// arrives with `this` undefined (Boa does not apply the sloppy-mode
/// coercion for native function calls — probe-verified), so undefined/null
/// fall back to the realm's global object, reproducing the browser's
/// `window` target; any other non-object target fails closed (recorded D57
/// refinement — a strict-mode detached call falls back too rather than
/// throwing).
fn resolve_target(this: &JsValue, context: &mut Context, who: &str) -> JsResult<JsObject> {
    if this.is_undefined() || this.is_null() {
        return Ok(context.global_object());
    }
    this.as_object()
        .ok_or_else(|| type_error(format!("{who} called without an object target")))
}

/// The `Event(type, options?)` constructor: builds the event object.
fn event_shim(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    build_event(context, args, false).map(JsValue::from)
}

/// The `CustomEvent(type, options?)` constructor: the `Event` shape plus the
/// `detail` value (default `null`).
fn custom_event_shim(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    build_event(context, args, true).map(JsValue::from)
}

/// Builds one event object from the constructor arguments. The type must be
/// a string (fail-closed — the browser DOMString coercion is a recorded
/// refinement); the options must be an object or null/undefined, and its
/// `bubbles`/`cancelable`/`composed` flags must be booleans when present
/// (fail-closed — the Web IDL truthy coercion is a recorded refinement).
/// `detail` (CustomEvent only) accepts any value and defaults to `null`.
fn build_event(context: &mut Context, args: &[JsValue], with_detail: bool) -> JsResult<JsObject> {
    let type_value = args.get_or_undefined(0);
    if !type_value.is_string() {
        return Err(type_error("Event expects a string type"));
    }
    let event_type = type_value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default();

    let options = args.get_or_undefined(1);
    let options_object = if options.is_undefined() || options.is_null() {
        None
    } else {
        Some(
            options
                .as_object()
                .ok_or_else(|| type_error("the event options must be an object"))?,
        )
    };
    let bubbles = read_init_bool(options_object.as_ref(), context, "bubbles")?;
    let cancelable = read_init_bool(options_object.as_ref(), context, "cancelable")?;
    let composed = read_init_bool(options_object.as_ref(), context, "composed")?;
    let detail = if with_detail {
        Some(
            read_init_value(options_object.as_ref(), context, "detail")?
                .unwrap_or_else(JsValue::null),
        )
    } else {
        None
    };
    make_event(context, event_type, bubbles, cancelable, composed, detail)
}

/// Builds one event object from already-parsed fields. Crate-visible: the
/// DOM bridge's `click()` builds the same event shape without a constructor
/// call (D58).
///
/// `detail` is `None` for a plain `Event` (no `detail` property) and `Some`
/// for a `CustomEvent` (the property lands, defaulting to the caller's value).
pub(crate) fn make_event(
    context: &mut Context,
    event_type: String,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    detail: Option<JsValue>,
) -> JsResult<JsObject> {
    // The methods are stateless shims over `this` — built before the
    // initializer borrows the context mutably.
    let prevent_default = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(prevent_default_shim),
    )
    .name("preventDefault")
    .build();
    let stop_propagation = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(stop_propagation_shim),
    )
    .name("stopPropagation")
    .build();
    let stop_immediate = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(stop_immediate_propagation_shim),
    )
    .name("stopImmediatePropagation")
    .build();

    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(
            JsString::from("type"),
            JsString::from(event_type),
            Attribute::all(),
        )
        .property(JsString::from("bubbles"), bubbles, Attribute::all())
        .property(JsString::from("cancelable"), cancelable, Attribute::all())
        .property(JsString::from("composed"), composed, Attribute::all())
        .property(JsString::from("target"), JsValue::null(), Attribute::all())
        .property(
            JsString::from("currentTarget"),
            JsValue::null(),
            Attribute::all(),
        )
        .property(JsString::from("defaultPrevented"), false, Attribute::all())
        .property(JsString::from("eventPhase"), PHASE_NONE, Attribute::all())
        .property(
            JsString::from(STOP_PROPAGATION_FLAG),
            false,
            Attribute::all(),
        )
        .property(
            JsString::from(STOP_IMMEDIATE_PROPAGATION_FLAG),
            false,
            Attribute::all(),
        )
        .property(
            JsString::from("preventDefault"),
            prevent_default,
            Attribute::all(),
        )
        .property(
            JsString::from("stopPropagation"),
            stop_propagation,
            Attribute::all(),
        )
        .property(
            JsString::from("stopImmediatePropagation"),
            stop_immediate,
            Attribute::all(),
        );
    if let Some(detail) = detail {
        initializer.property(JsString::from("detail"), detail, Attribute::all());
    }
    Ok(initializer.build())
}

/// Reads one boolean init flag from the options object (absent or nullish
/// options default to `false`; a present non-boolean fails closed).
fn read_init_bool(options: Option<&JsObject>, context: &mut Context, name: &str) -> JsResult<bool> {
    let Some(options) = options else {
        return Ok(false);
    };
    let value = options.get(JsString::from(name), context)?;
    if value.is_undefined() {
        return Ok(false);
    }
    if !value.is_boolean() {
        return Err(type_error(format!(
            "the event options' {name} must be a boolean"
        )));
    }
    Ok(value.as_boolean().unwrap_or(false))
}

/// Reads one arbitrary-value init field from the options object (`None` when
/// absent — the caller applies the default).
fn read_init_value(
    options: Option<&JsObject>,
    context: &mut Context,
    name: &str,
) -> JsResult<Option<JsValue>> {
    let Some(options) = options else {
        return Ok(None);
    };
    let value = options.get(JsString::from(name), context)?;
    if value.is_undefined() {
        Ok(None)
    } else {
        Ok(Some(value))
    }
}

/// The `preventDefault()` method: a no-op unless the event is cancelable
/// (the spec behaviour), otherwise it flips `defaultPrevented`. A call made
/// while a `passive: true` listener is invoking is ignored outright (D112 —
/// the probe-measured browser shape: the flag stays `false` and the dispatch
/// result stays `true`).
fn prevent_default_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let event = this
        .as_object()
        .ok_or_else(|| type_error("preventDefault called on a non-object"))?;
    if read_flag(&event, PASSIVE_CALL_FLAG, context)? {
        return Ok(JsValue::undefined());
    }
    if read_flag(&event, "cancelable", context)? {
        event.set(JsString::from("defaultPrevented"), true, true, context)?;
    }
    Ok(JsValue::undefined())
}

/// The `stopPropagation()` method: sets the flag. It scopes to other nodes:
/// the current node's remaining listeners still run, every later node stays
/// silent (the spec scoping — D61 made the flag real; on v0's single-node
/// paths it was inert).
fn stop_propagation_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let event = this
        .as_object()
        .ok_or_else(|| type_error("stopPropagation called on a non-object"))?;
    event.set(JsString::from(STOP_PROPAGATION_FLAG), true, true, context)?;
    Ok(JsValue::undefined())
}

/// The `stopImmediatePropagation()` method: sets the flag the dispatcher
/// checks between listeners.
fn stop_immediate_propagation_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let event = this
        .as_object()
        .ok_or_else(|| type_error("stopImmediatePropagation called on a non-object"))?;
    event.set(
        JsString::from(STOP_IMMEDIATE_PROPAGATION_FLAG),
        true,
        true,
        context,
    )?;
    Ok(JsValue::undefined())
}

/// The `addEventListener(type, callback, options?)` method: registers
/// `callback` for `type` on `this`. The type must be a string and the
/// callback callable (native `TypeError` otherwise — the D56 fail-closed
/// form); the options argument carries the `capture` flag (D61), the
/// `once` auto-removal flag, and the `passive` preventDefault-suppression
/// flag (D112): a boolean is the browser shorthand (the capture flag only —
/// `once`/`passive` stay `false`), an object's fields are read (absent →
/// `false`), anything else fails closed (the D57 class — the Web IDL
/// coercion is a recorded refinement; the probe-measured browser coerces a
/// non-boolean flag instead). Identical registrations are deduplicated (the
/// DOM "add" rule — D116): an existing registration matching the event type,
/// the callback identity, and the capture flag wins; the new registration is
/// not added and the existing entry's `once`/`passive` flags ride (the
/// probe-measured browser shapes A–F).
///
/// Crate-visible: the DOM bridge attaches the same shim to every element so
/// elements work as event targets (D58).
pub(crate) fn add_event_listener_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let target = resolve_target(this, context, "addEventListener")?;
    let event_type = require_type_string(args.get_or_undefined(0), "addEventListener")?;
    let callback = args.get_or_undefined(1).clone();
    if !callback.is_callable() {
        return Err(type_error("addEventListener expects a callable callback"));
    }
    let options = read_listener_options(args.get_or_undefined(2), context)?;

    let store = ensure_listeners_store(&target, context)?;
    let entries = entries_object(&store, context)?;
    // The DOM "add" dedup rule (D116): an existing registration matching the
    // event type, the callback identity, and the capture flag wins — the new
    // registration is not added and consumes no id.
    if has_matching_registration(&entries, &event_type, &callback, options.capture, context)? {
        return Ok(JsValue::undefined());
    }
    let next_id = read_next_id(&store, context)?;
    let entry = ObjectInitializer::new(context)
        .property(
            JsString::from("type"),
            JsString::from(event_type),
            Attribute::all(),
        )
        .property(JsString::from("callback"), callback, Attribute::all())
        .property(JsString::from("capture"), options.capture, Attribute::all())
        .property(JsString::from("once"), options.once, Attribute::all())
        .property(JsString::from("passive"), options.passive, Attribute::all())
        .build();
    let incremented = next_id
        .checked_add(1)
        .ok_or_else(|| type_error("the listener registration id space is exhausted"))?;
    entries.set(JsString::from(next_id.to_string()), entry, true, context)?;
    store.set(
        JsString::from("nextId"),
        JsValue::from(incremented),
        true,
        context,
    )?;
    Ok(JsValue::undefined())
}

/// The `removeEventListener(type, callback, options?)` method: removes the
/// first matching registration (type + callback identity + capture flag,
/// registration order — D112: the capture qualifier participates in the
/// match, the D61-recorded divergence closes). A bare call (or one whose
/// options read `capture: false`) matches only non-capture registrations;
/// `{ capture: true }` (or the boolean shorthand) matches only capture
/// registrations. The options argument rides the same reader as the
/// registration options (a malformed one fails closed — the D57 class; only
/// the `capture` flag participates). A non-callable callback removes
/// nothing (the browser behaviour); an absent store or an unknown pair is a
/// no-op.
///
/// Crate-visible: the DOM bridge attaches the same shim to every element
/// (D58).
pub(crate) fn remove_event_listener_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let target = resolve_target(this, context, "removeEventListener")?;
    let event_type = require_type_string(args.get_or_undefined(0), "removeEventListener")?;
    let callback = args.get_or_undefined(1).clone();
    if !callback.is_callable() {
        return Ok(JsValue::undefined());
    }
    let options = read_listener_options(args.get_or_undefined(2), context)?;

    if let Some(store) = listeners_store(&target, context)? {
        let entries = entries_object(&store, context)?;
        let mut registrations = collect_registrations(&entries, context)?;
        registrations.sort_by_key(|registration| registration.id);
        for registration in registrations {
            if registration.event_type != event_type {
                continue;
            }
            if registration.capture != options.capture {
                continue;
            }
            if same_callback(&registration.callback, &callback) {
                entries.delete_property_or_throw(
                    JsString::from(registration.id.to_string()),
                    context,
                )?;
                break;
            }
        }
    }
    Ok(JsValue::undefined())
}

/// The `dispatchEvent(event)` method: runs the event over `this` and its
/// ancestors/descendants per the propagation path (D61). The event must be
/// an object with a string `type` (fail-closed otherwise); the dispatch
/// itself rides [`dispatch_event_object`].
///
/// Crate-visible: the DOM bridge attaches the same shim to every element
/// (D58).
pub(crate) fn dispatch_event_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let target = resolve_target(this, context, "dispatchEvent")?;
    let event = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| type_error("dispatchEvent expects an event object"))?;
    // Script-originated: the caller's JS frame keeps the stack busy through
    // the dispatch, so the jobs defer to the script task's end (D115).
    let result = dispatch_event_object(context, &target, &event, DispatchDrain::Deferred)?;
    Ok(JsValue::from(result))
}

/// The dispatch core over an already-resolved target and event object.
///
/// `target` is set before the phases; `currentTarget` tracks the firing
/// node; the event's `eventPhase` tracks the running phase (1 capturing,
/// 2 at-target, 3 bubbling — D113) and resets to NONE (0) at the dispatch
/// tail (a throwing listener ends the dispatch before the reset — the
/// realm's fail-closed posture, recorded). The propagation path
/// (D61) runs capture phase (outermost inward,
/// `capture` registrations), at-target (registration order — both kinds),
/// and bubble phase (innermost outward, gated on the event's `bubbles`
/// flag); a target without DOM state or a detached node is its own path.
/// `stopPropagation` completes the current node's listeners and halts every
/// later node; `stopImmediatePropagation` skips the rest of the node and
/// every later node; a throwing listener ends the dispatch without
/// consuming the registration (recorded); and the listener's promise jobs
/// drain per `drain` ([`DispatchDrain`] — D115: between listeners for a
/// host-originated dispatch, deferred to the script task's end for a
/// script-originated one); the return
/// is `!(cancelable && defaultPrevented)` (the spec dispatch result).
/// Crate-visible: the `dispatchEvent` shim and the DOM bridge's `click()`
/// share it (D58).
pub(crate) fn dispatch_event_object(
    context: &mut Context,
    target: &JsObject,
    event: &JsObject,
    drain: DispatchDrain,
) -> JsResult<bool> {
    let type_value = event.get(JsString::from("type"), context)?;
    if !type_value.is_string() {
        return Err(type_error("the dispatched event has no string type"));
    }
    let event_type = type_value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default();

    event.set(
        JsString::from("target"),
        JsValue::from(target.clone()),
        true,
        context,
    )?;
    event.set(
        JsString::from("currentTarget"),
        JsValue::from(target.clone()),
        true,
        context,
    )?;

    let path = propagation_path(context, target)?;
    let bubbles = read_flag(event, "bubbles", context)?;
    let event_value = JsValue::from(event.clone());

    // Capture phase: outermost → the target's parent.
    set_event_phase(context, event, PHASE_CAPTURING)?;
    for node in path[..path.len() - 1].iter() {
        if stopped(context, event)? {
            break;
        }
        set_current_target(context, node, event)?;
        invoke_phase(
            context,
            node,
            &event_value,
            &event_type,
            Phase::Capture,
            event,
            drain,
        )?;
    }

    // At-target: registration order, capture and non-capture alike.
    if !stopped(context, event)? {
        set_current_target(context, target, event)?;
        set_event_phase(context, event, PHASE_AT_TARGET)?;
        invoke_phase(
            context,
            target,
            &event_value,
            &event_type,
            Phase::AtTarget,
            event,
            drain,
        )?;
    }

    // Bubble phase (gated on the event's `bubbles` flag): innermost outward.
    if bubbles {
        set_event_phase(context, event, PHASE_BUBBLING)?;
        for node in path[..path.len() - 1].iter().rev() {
            if stopped(context, event)? {
                break;
            }
            set_current_target(context, node, event)?;
            invoke_phase(
                context,
                node,
                &event_value,
                &event_type,
                Phase::Bubble,
                event,
                drain,
            )?;
        }
    }

    // The phase resets to NONE at the dispatch tail (D113) — the reset
    // rides before the deferred drain (a script-originated listener's
    // microtask reads NONE), while a host-originated drain already ran
    // mid-dispatch against the running phase (the probe-measured browser
    // shape, D115). A throwing listener ends the dispatch before the
    // reset — the realm's fail-closed posture, recorded.
    set_event_phase(context, event, PHASE_NONE)?;

    let cancelable = read_flag(event, "cancelable", context)?;
    let prevented = read_flag(event, "defaultPrevented", context)?;
    Ok(!(cancelable && prevented))
}

/// The dispatch phase a node's listeners run in (D61).
enum Phase {
    /// Capture: only `capture: true` registrations fire.
    Capture,
    /// At-target: every registration fires, in registration order.
    AtTarget,
    /// Bubble: only `capture: false` registrations fire.
    Bubble,
}

/// Whether the dispatch is stopped between nodes: either stop flag set by
/// any listener so far halts the later nodes (the spec scoping —
/// `stopPropagation` completes the current node's listeners first).
fn stopped(context: &mut Context, event: &JsObject) -> JsResult<bool> {
    Ok(read_flag(event, STOP_PROPAGATION_FLAG, context)?
        || read_flag(event, STOP_IMMEDIATE_PROPAGATION_FLAG, context)?)
}

/// Points the event's `currentTarget` at the firing node.
fn set_current_target(context: &mut Context, node: &JsObject, event: &JsObject) -> JsResult<()> {
    event
        .set(
            JsString::from("currentTarget"),
            JsValue::from(node.clone()),
            true,
            context,
        )
        .map(|_| ())
}

/// Points the event's `eventPhase` at one of the browser's numeric phase
/// values (D113 — the probe-measured shape: 1 capturing, 2 at-target,
/// 3 bubbling, 0 none). A plain data property write like the rest of the
/// event's state (the D57 plain-object posture — the browser's getter-only
/// shape is the recorded divergence, the D56 tamper class).
fn set_event_phase(context: &mut Context, event: &JsObject, phase: u32) -> JsResult<()> {
    event
        .set(
            JsString::from("eventPhase"),
            JsValue::from(phase),
            true,
            context,
        )
        .map(|_| ())
}

/// Runs one node's listeners for one phase: the matching registrations fire
/// in registration order with `this` = the firing node (the spec's
/// currentTarget identity); `stopImmediatePropagation` skips the rest. A
/// `once` registration's entry is consumed **before** its invocation (the
/// D56 timer posture — a throwing once listener is spent; the probe-measured
/// browser removes it at the invocation attempt too). A `passive` registration
/// invokes under the event's passive-call marker so its `preventDefault`
/// call is ignored (D112); the marker is reset after every passive
/// invocation — even when the listener throws — so it never leaks into a
/// later listener. Under [`DispatchDrain::PerListener`] the promise jobs
/// drain after every successful invocation (the D115 host shape — after the
/// marker reset, so a drained microtask's `preventDefault` applies); a
/// throwing listener ends the dispatch before its drain (the fail-closed
/// posture — the pending jobs ride the tick checkpoint, recorded).
fn invoke_phase(
    context: &mut Context,
    node: &JsObject,
    event_value: &JsValue,
    event_type: &str,
    phase: Phase,
    event: &JsObject,
    drain: DispatchDrain,
) -> JsResult<()> {
    let store = listeners_store(node, context)?;
    let mut registrations = match store.as_ref() {
        Some(store) => {
            let entries = entries_object(store, context)?;
            collect_registrations(&entries, context)?
                .into_iter()
                .filter(|registration| registration.event_type == event_type)
                .collect::<Vec<_>>()
        }
        None => Vec::new(),
    };
    registrations.sort_by_key(|registration| registration.id);

    for registration in registrations {
        if read_flag(event, STOP_IMMEDIATE_PROPAGATION_FLAG, context)? {
            break;
        }
        let matches = match phase {
            Phase::Capture => registration.capture,
            Phase::Bubble => !registration.capture,
            Phase::AtTarget => true,
        };
        if !matches {
            continue;
        }
        if registration.once
            && let Some(store) = store.as_ref()
        {
            let entries = entries_object(store, context)?;
            entries
                .delete_property_or_throw(JsString::from(registration.id.to_string()), context)?;
        }
        let callable = registration
            .callback
            .as_callable()
            .ok_or_else(|| type_error("a registered event listener is no longer callable"))?;
        if registration.passive {
            event.set(JsString::from(PASSIVE_CALL_FLAG), true, true, context)?;
        }
        let result = callable.call(
            &JsValue::from(node.clone()),
            std::slice::from_ref(event_value),
            context,
        );
        if registration.passive {
            event.set(JsString::from(PASSIVE_CALL_FLAG), false, true, context)?;
        }
        result?;
        // The D115 host drain: after a successful invocation the JS stack
        // empties (host-originated dispatch), so the checkpoint runs here —
        // after the passive-marker reset, so a drained microtask's
        // `preventDefault` is not suppressed.
        if matches!(drain, DispatchDrain::PerListener) {
            context.run_jobs()?;
        }
    }
    Ok(())
}

/// Builds the propagation path for a dispatch: outermost first, the target
/// last. A target without DOM state (the realm's global object, a
/// borrowed-method plain object) is its own path — the window never joins a
/// detached target. An attached target walks its `parent` chain to the root;
/// when the root is the document, the realm's global object (the `window`
/// target) joins the path ahead of it — the browser's window → document → …
/// shape. Fail-closed on a tampered chain (the D56 class).
fn propagation_path(context: &mut Context, target: &JsObject) -> JsResult<Vec<JsObject>> {
    if !crate::dom::has_node_state(target, context)? {
        return Ok(vec![target.clone()]);
    }
    let mut path: Vec<JsObject> = crate::dom::ancestor_chain(target, context)?;
    path.reverse(); // innermost-first → outermost-first
    let root = path
        .first()
        .ok_or_else(|| type_error("the DOM parent chain is malformed"))?;
    let root_state = crate::dom::node_state(root, context)?;
    if crate::dom::state_kind(&root_state, context)? == crate::dom::KIND_DOCUMENT {
        path.insert(0, context.global_object());
    }
    Ok(path)
}

/// The target's hidden listener store, if present. Fail-closed on a
/// non-object store (tampering or corruption — the D56 class).
fn listeners_store(target: &JsObject, context: &mut Context) -> JsResult<Option<JsObject>> {
    let value = target.get(JsString::from(LISTENERS_PROPERTY), context)?;
    if value.is_undefined() {
        return Ok(None);
    }
    value
        .as_object()
        .map(Some)
        .ok_or_else(|| type_error("the event listener store is malformed"))
}

/// The target's listener store, creating it on first use.
fn ensure_listeners_store(target: &JsObject, context: &mut Context) -> JsResult<JsObject> {
    if let Some(store) = listeners_store(target, context)? {
        return Ok(store);
    }
    let entries = ObjectInitializer::new(context).build();
    let store = ObjectInitializer::new(context)
        .property(JsString::from("nextId"), 1u32, Attribute::all())
        .property(JsString::from("entries"), entries, Attribute::all())
        .build();
    target.set(
        JsString::from(LISTENERS_PROPERTY),
        store.clone(),
        true,
        context,
    )?;
    Ok(store)
}

/// The store's `entries` table. Fail-closed like [`listeners_store`].
fn entries_object(store: &JsObject, context: &mut Context) -> JsResult<JsObject> {
    let value = store.get(JsString::from("entries"), context)?;
    value
        .as_object()
        .ok_or_else(|| type_error("the event listener entries table is malformed"))
}

/// The store's `nextId` counter as a [`u32`] (the registration id space).
/// Fail-closed on a malformed counter.
fn read_next_id(store: &JsObject, context: &mut Context) -> JsResult<u32> {
    let value = store
        .get(JsString::from("nextId"), context)?
        .to_number(context)?;
    if !value.is_finite() || value < 0.0 {
        return Err(type_error("the listener id counter is malformed"));
    }
    u32::try_from(value as u64)
        .map_err(|_| type_error("the listener registration id space is exhausted"))
}

/// One collected listener registration (the store-entry shape the dispatch
/// and the removal match ride — D112 grew it from the D61 quadruple).
struct Registration {
    /// The store key (the registration id).
    id: u32,
    /// The registered event type.
    event_type: String,
    /// The registered callback (as stored — a tampered non-callable fails
    /// the dispatch closed at the invocation site).
    callback: JsValue,
    /// The `capture` flag (D61).
    capture: bool,
    /// The `once` auto-removal flag (D112).
    once: bool,
    /// The `passive` preventDefault-suppression flag (D112).
    passive: bool,
}

/// Collects the registrations as [`Registration`] values. Malformed entries
/// (a non-object value, a non-string type, a non-numeric key) are skipped
/// rather than registered — the store is host-written and page-tampering is
/// the recorded D56 refinement class. A missing or non-boolean `capture` /
/// `once` / `passive` flag reads as `false` (the fail-toward-inert tamper
/// direction — a tampered `once` never auto-removes).
fn collect_registrations(entries: &JsObject, context: &mut Context) -> JsResult<Vec<Registration>> {
    let mut registrations = Vec::new();
    for key in entries.own_property_keys(context)? {
        let id = match &key {
            PropertyKey::Index(index) => index.get(),
            PropertyKey::String(text) => match text.to_std_string_lossy().parse::<u32>() {
                Ok(id) => id,
                Err(_) => continue,
            },
            PropertyKey::Symbol(_) => continue,
        };
        let entry = match entries
            .get(JsString::from(id.to_string()), context)?
            .as_object()
        {
            Some(entry) => entry,
            None => continue,
        };
        let stored_type = entry.get(JsString::from("type"), context)?;
        if !stored_type.is_string() {
            continue;
        }
        let stored_type = stored_type
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default();
        let callback = entry.get(JsString::from("callback"), context)?;
        let capture = read_flag(&entry, "capture", context)?;
        let once = read_flag(&entry, "once", context)?;
        let passive = read_flag(&entry, "passive", context)?;
        registrations.push(Registration {
            id,
            event_type: stored_type,
            callback,
            capture,
            once,
            passive,
        });
    }
    Ok(registrations)
}

/// The listener registration options (D61 `capture` + D112 `once`/`passive`).
struct ListenerOptions {
    /// The capture flag (D61).
    capture: bool,
    /// The once auto-removal flag (D112).
    once: bool,
    /// The passive preventDefault-suppression flag (D112).
    passive: bool,
}

/// Reads the listener options argument (D61/D112): undefined/null → all
/// flags `false`; a boolean → the capture flag (the browser shorthand —
/// `once`/`passive` stay `false`); an object → its `capture`/`once`/`passive`
/// fields (absent → `false`). Anything else — or a present non-boolean flag
/// — fails closed (the D57 fail-closed class — the probe-measured browser
/// Web IDL-coerces a non-boolean flag instead; recorded divergence).
fn read_listener_options(value: &JsValue, context: &mut Context) -> JsResult<ListenerOptions> {
    if value.is_undefined() || value.is_null() {
        return Ok(ListenerOptions {
            capture: false,
            once: false,
            passive: false,
        });
    }
    if value.is_boolean() {
        return Ok(ListenerOptions {
            capture: value.as_boolean().unwrap_or(false),
            once: false,
            passive: false,
        });
    }
    let options = value
        .as_object()
        .ok_or_else(|| type_error("the listener options must be an object or a boolean"))?;
    Ok(ListenerOptions {
        capture: read_option_bool(&options, "capture", context)?,
        once: read_option_bool(&options, "once", context)?,
        passive: read_option_bool(&options, "passive", context)?,
    })
}

/// Reads one boolean field off the options object (absent → `false`; a
/// present non-boolean fails closed — the D57 class).
fn read_option_bool(options: &JsObject, name: &str, context: &mut Context) -> JsResult<bool> {
    let value = options.get(JsString::from(name), context)?;
    if value.is_undefined() {
        return Ok(false);
    }
    if !value.is_boolean() {
        return Err(type_error(format!(
            "the listener options' {name} must be a boolean"
        )));
    }
    Ok(value.as_boolean().unwrap_or(false))
}

/// Reads one boolean flag off an object. A missing or non-boolean flag reads
/// as `false` (a tampered store fails toward "not stopped"/"not prevented" —
/// the recorded D56 tamper class).
fn read_flag(object: &JsObject, key: &str, context: &mut Context) -> JsResult<bool> {
    let value = object.get(JsString::from(key), context)?;
    if value.is_boolean() {
        Ok(value.as_boolean().unwrap_or(false))
    } else {
        Ok(false)
    }
}

/// The DOM "add" dedup rule (D116): an existing registration matching the
/// event type, the callback identity, and the capture flag wins — the new
/// registration is not added (the probe-measured browser shapes: the existing
/// entry's `once`/`passive` flags ride; a bare re-add of a `{once: true}`
/// registration keeps the once entry). The scan rides the same collector as
/// the removal match (D112) — a malformed entry never matches (the D56 tamper
/// class), and a deduped add consumes no registration id.
fn has_matching_registration(
    entries: &JsObject,
    event_type: &str,
    callback: &JsValue,
    capture: bool,
    context: &mut Context,
) -> JsResult<bool> {
    for registration in collect_registrations(entries, context)? {
        if registration.event_type != event_type || registration.capture != capture {
            continue;
        }
        if same_callback(&registration.callback, callback) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The callback-identity comparison the dedup (D116) and the removal match
/// (D112) ride: two callbacks are the same registration's callback when both
/// are objects and the same object; anything else — including a non-object —
/// never matches.
fn same_callback(left: &JsValue, right: &JsValue) -> bool {
    match (left.as_object(), right.as_object()) {
        (Some(l), Some(r)) => l == r,
        _ => false,
    }
}

/// Validates an event-type argument: it must be a string (fail-closed — the
/// browser DOMString coercion is a recorded refinement).
fn require_type_string(value: &JsValue, who: &str) -> JsResult<String> {
    if !value.is_string() {
        return Err(type_error(format!("{who} expects a string event type")));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use crate::{JsEngine, ScriptError, engine::ScriptValue};

    /// The error's rendered message — every seam error must carry one.
    fn message(error: &ScriptError) -> String {
        error.to_string()
    }

    #[test]
    fn should_invoke_a_listener_with_the_event_and_target_as_this_when_dispatched() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var got = ''; \
                 addEventListener('x', function (e) { got = e.type + ',' + (this === globalThis); });",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine
                .evaluate("dispatchEvent(new Event('x'))")
                .expect("the dispatch runs"),
            ScriptValue::Boolean(true),
            "nothing prevents the default"
        );
        assert_eq!(
            engine.evaluate("got").expect("valid source"),
            ScriptValue::String("x,true".to_owned()),
            "the listener saw the event type and the global target as `this`"
        );
    }

    #[test]
    fn should_invoke_listeners_in_registration_order_when_several_are_added() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var order = []; \
                 addEventListener('x', function () { order.push('a'); }); \
                 addEventListener('x', function () { order.push('b'); }); \
                 addEventListener('x', function () { order.push('c'); });",
            )
            .expect("valid source evaluates");
        engine
            .evaluate("dispatchEvent(new Event('x'));")
            .expect("the dispatch runs");
        assert_eq!(
            engine.evaluate("order.join(',')").expect("valid source"),
            ScriptValue::String("a,b,c".to_owned()),
            "listeners fire in registration order"
        );
    }

    #[test]
    fn should_skip_later_listeners_when_stop_immediate_propagation_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var order = []; \
                 addEventListener('x', function (e) { order.push('a'); e.stopImmediatePropagation(); }); \
                 addEventListener('x', function () { order.push('b'); });",
            )
            .expect("valid source evaluates");
        engine
            .evaluate("dispatchEvent(new Event('x'));")
            .expect("the dispatch runs");
        assert_eq!(
            engine.evaluate("order.join(',')").expect("valid source"),
            ScriptValue::String("a".to_owned()),
            "the immediate-stop flag skips the remaining listeners"
        );
    }

    #[test]
    fn should_not_skip_later_listeners_when_only_stop_propagation_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var order = []; \
                 addEventListener('x', function (e) { order.push('a'); e.stopPropagation(); }); \
                 addEventListener('x', function () { order.push('b'); });",
            )
            .expect("valid source evaluates");
        engine
            .evaluate("dispatchEvent(new Event('x'));")
            .expect("the dispatch runs");
        assert_eq!(
            engine.evaluate("order.join(',')").expect("valid source"),
            ScriptValue::String("a,b".to_owned()),
            "stopPropagation affects other nodes only — same-target listeners still run (D61)"
        );
    }

    #[test]
    fn should_remove_only_the_matching_listener_when_remove_event_listener_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var n = 0; var other = 0; \
                 var f = function () { n += 1; }; \
                 var g = function () { other += 1; }; \
                 addEventListener('x', f); \
                 addEventListener('x', g); \
                 removeEventListener('x', f);",
            )
            .expect("valid source evaluates");
        engine
            .evaluate("dispatchEvent(new Event('x'));")
            .expect("the dispatch runs");
        assert_eq!(
            engine.evaluate("n + ',' + other").expect("valid source"),
            ScriptValue::String("0,1".to_owned()),
            "the removed callback never ran; the sibling listener did"
        );
    }

    #[test]
    fn should_noop_when_remove_event_listener_removes_an_unknown_callback() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("removeEventListener('x', function () {});")
                .expect("an unknown callback is a no-op"),
            ScriptValue::Undefined,
            "removeEventListener returns undefined"
        );
        assert_eq!(
            engine
                .evaluate("removeEventListener('y', function () {});")
                .expect("a target without listeners is a no-op"),
            ScriptValue::Undefined,
            "an unknown type on a fresh target is a no-op"
        );
    }

    #[test]
    fn should_prevent_default_and_report_false_when_dispatching_a_cancelable_event() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var dp = null; \
                 addEventListener('x', function (e) { e.preventDefault(); dp = e.defaultPrevented; });",
            )
            .expect("valid source evaluates");
        assert_eq!(
            engine
                .evaluate("dispatchEvent(new Event('x', { cancelable: true }))")
                .expect("the dispatch runs"),
            ScriptValue::Boolean(false),
            "a prevented cancelable event dispatches as false"
        );
        assert_eq!(
            engine.evaluate("dp").expect("valid source"),
            ScriptValue::Boolean(true),
            "defaultPrevented is true after preventDefault"
        );
    }

    #[test]
    fn should_not_prevent_default_when_the_event_is_not_cancelable() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("addEventListener('x', function (e) { e.preventDefault(); });")
            .expect("valid source evaluates");
        assert_eq!(
            engine
                .evaluate(
                    "var e = new Event('x'); \
                     var ret = dispatchEvent(e); \
                     ret + ',' + e.defaultPrevented"
                )
                .expect("the dispatch runs"),
            ScriptValue::String("true,false".to_owned()),
            "preventDefault on a non-cancelable event is a no-op (the spec behaviour)"
        );
    }

    #[test]
    fn should_return_true_when_no_listener_prevents_default() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("dispatchEvent(new Event('x', { cancelable: true }))")
                .expect("the dispatch runs"),
            ScriptValue::Boolean(true),
            "an unprevented event dispatches as true"
        );
    }

    #[test]
    fn should_build_an_event_object_with_defaults_when_new_event_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var e = new Event('x', { bubbles: true, cancelable: true }); \
                     e.type + ',' + e.bubbles + ',' + e.cancelable + ',' + e.composed + ',' \
                         + e.defaultPrevented + ',' + (e.target === null) + ',' + (e.currentTarget === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("x,true,true,false,false,true,true".to_owned()),
            "the init flags land and the dispatch fields start null"
        );
    }

    #[test]
    fn should_build_a_custom_event_with_its_detail_when_new_custom_event_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("new CustomEvent('load', { detail: 42 }).detail")
                .expect("valid source evaluates"),
            ScriptValue::Number(42.0),
            "the detail value carries through"
        );
        assert_eq!(
            engine
                .evaluate("new CustomEvent('z').detail === null")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the detail defaults to null"
        );
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_the_callback_is_not_callable() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("addEventListener('x', 42);")
            .expect_err("a non-callable callback fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(!message(&error).is_empty(), "the error carries a message");
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_the_type_is_not_a_string() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("addEventListener(42, function () {});")
            .expect_err("a non-string type fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_the_event_has_no_string_type() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("dispatchEvent({});")
            .expect_err("a typeless object fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate("dispatchEvent(42);")
            .expect_err("a non-object event fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_a_listener_throws() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("addEventListener('x', function () { throw new Error('boom'); });")
            .expect("valid source evaluates");
        let error = engine
            .evaluate("dispatchEvent(new Event('x'));")
            .expect_err("a throwing listener fails the dispatch closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        // The listener is not consumed: the next dispatch still fires it.
        let error = engine
            .evaluate("dispatchEvent(new Event('x'));")
            .expect_err("the listener stays registered");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_defer_the_listener_microtask_to_the_job_checkpoint_when_dispatched_from_script() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var seq = []; \
                 addEventListener('x', function () { \
                     Promise.resolve().then(function () { seq.push('job'); }); \
                 });",
            )
            .expect("valid source evaluates");
        engine
            .evaluate("dispatchEvent(new Event('x'));")
            .expect("the dispatch runs");
        assert_eq!(
            engine.evaluate("seq.join(',')").expect("valid source"),
            ScriptValue::String(String::new()),
            "the script-originated dispatch defers the listener's microtask to the \
             job checkpoint — the browser's checkpoint runs after the script \
             task, not inside dispatchEvent"
        );
        engine.run_jobs().expect("the job checkpoint flushes");
        assert_eq!(
            engine.evaluate("seq.join(',')").expect("valid source"),
            ScriptValue::String("job".to_owned()),
            "the job checkpoint drains the listener's microtask"
        );
    }

    #[test]
    fn should_not_interleave_microtasks_between_listeners_when_dispatched_from_script() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var order = []; \
                     addEventListener('x', function () { \
                         order.push('l1'); \
                         Promise.resolve().then(function () { order.push('m1'); }); \
                     }); \
                     addEventListener('x', function () { \
                         order.push('l2-saw-m1=' + order.includes('m1')); \
                     }); \
                     dispatchEvent(new Event('x')); \
                     order.join(',')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("l1,l2-saw-m1=false".to_owned()),
            "the script-originated dispatch keeps the caller's JS frame on the \
             stack through the dispatch, so no microtask interleaves between \
             listeners (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_drain_the_listener_microtask_between_listeners_when_dispatched_from_host() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = rowser_dom::parse("<body><button id=\"b\">AB</button></body>");
        engine.hydrate(&document).expect("the page hydrates");
        engine
            .evaluate(
                "window.__order = []; \
                 document.getElementById('b').addEventListener('click', function () { \
                     window.__order.push('l1'); \
                     Promise.resolve().then(function () { window.__order.push('m1'); }); \
                 }); \
                 document.getElementById('b').addEventListener('click', function () { \
                     window.__order.push('l2-saw-m1=' + window.__order.includes('m1')); \
                 });",
            )
            .expect("the registrations evaluate");
        // The ids follow start-tag order (D60): body 0, button 1.
        engine
            .dispatch_click(1)
            .expect("the button dispatch resolves");
        assert_eq!(
            engine
                .evaluate("window.__order.join(',')")
                .expect("valid source"),
            ScriptValue::String("l1,m1,l2-saw-m1=true".to_owned()),
            "the host-originated dispatch drains between listeners — the JS \
             stack empties at every listener return, so listener N's microtask \
             runs before listener N+1 (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_read_the_running_phase_in_a_host_dispatched_listener_microtask() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document =
            rowser_dom::parse("<body><div id=\"p\"><span id=\"c\">AB</span></div></body>");
        engine.hydrate(&document).expect("the page hydrates");
        engine
            .evaluate(
                "window.__cap = 'unset'; window.__at = 'unset'; \
                 document.getElementById('p').addEventListener('click', function (e) { \
                     Promise.resolve().then(function () { \
                         window.__cap = String(e.eventPhase); \
                     }); \
                 }, { capture: true }); \
                 document.getElementById('c').addEventListener('click', function (e) { \
                     Promise.resolve().then(function () { \
                         window.__at = String(e.eventPhase); \
                     }); \
                 });",
            )
            .expect("the registrations evaluate");
        // The ids follow start-tag order (D60): body 0, div 1, span 2.
        engine
            .dispatch_click(2)
            .expect("the span dispatch resolves");
        assert_eq!(
            engine.evaluate("window.__cap").expect("valid source"),
            ScriptValue::String("1".to_owned()),
            "the capture listener's microtask reads the running capturing phase"
        );
        assert_eq!(
            engine.evaluate("window.__at").expect("valid source"),
            ScriptValue::String("2".to_owned()),
            "the at-target listener's microtask reads the running at-target phase"
        );
    }

    #[test]
    fn should_not_suppress_the_prevent_default_of_a_microtask_drained_after_a_passive_listener() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = rowser_dom::parse("<body><button id=\"b\">AB</button></body>");
        engine.hydrate(&document).expect("the page hydrates");
        engine
            .evaluate(
                "window.__seen = 'unset'; \
                 document.getElementById('b').addEventListener('click', function (e) { \
                     Promise.resolve().then(function () { e.preventDefault(); }); \
                 }, { passive: true }); \
                 document.getElementById('b').addEventListener('click', function (e) { \
                     window.__seen = String(e.defaultPrevented); \
                 });",
            )
            .expect("the registrations evaluate");
        // The host path's bool is the element-found flag (the D60 posture —
        // the dispatch result is discarded there); the observable preventDefault
        // effect rides the second listener's read.
        engine
            .dispatch_click(1)
            .expect("the button dispatch resolves");
        assert_eq!(
            engine.evaluate("window.__seen").expect("valid source"),
            ScriptValue::String("true".to_owned()),
            "the passive marker is reset before the drain — the microtask's \
             preventDefault applies (the D112 marker discipline)"
        );
    }

    #[test]
    fn should_keep_the_pending_microtasks_when_a_host_dispatch_listener_throws() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let document = rowser_dom::parse("<body><button id=\"b\">AB</button></body>");
        engine.hydrate(&document).expect("the page hydrates");
        engine
            .evaluate(
                "window.__log = []; \
                 document.getElementById('b').addEventListener('click', function () { \
                     Promise.resolve().then(function () { window.__log.push('m'); }); \
                     throw new Error('listener throws'); \
                 });",
            )
            .expect("the registrations evaluate");
        let error = engine
            .dispatch_click(1)
            .expect_err("the throwing listener ends the dispatch");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert_eq!(
            engine
                .evaluate("window.__log.join(',')")
                .expect("valid source"),
            ScriptValue::String(String::new()),
            "the fail-closed throw path keeps the queued microtask pending (the \
             browser's checkpoint runs at the throw boundary — recorded divergence)"
        );
        engine.run_jobs().expect("the job checkpoint flushes");
        assert_eq!(
            engine
                .evaluate("window.__log.join(',')")
                .expect("valid source"),
            ScriptValue::String("m".to_owned()),
            "the pending microtask drains at the job checkpoint"
        );
    }

    #[test]
    fn should_dispatch_on_a_plain_object_target_when_the_methods_are_borrowed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var t = {}; \
                     t.addEventListener = addEventListener; \
                     t.dispatchEvent = dispatchEvent; \
                     var who = ''; \
                     t.addEventListener('x', function (e) { who = (this === t) + ',' + (e.target === t); }); \
                     t.dispatchEvent(new Event('x')); \
                     who"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true".to_owned()),
            "any object works as a target — `this` and `target` are the object"
        );
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_the_event_type_argument_is_missing() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("new Event();")
            .expect_err("a missing type fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fire_the_same_listener_once_when_it_is_registered_twice() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var n = 0; \
                 var f = function () { n += 1; }; \
                 addEventListener('x', f); \
                 addEventListener('x', f);",
            )
            .expect("valid source evaluates");
        engine
            .evaluate("dispatchEvent(new Event('x'));")
            .expect("the dispatch runs");
        assert_eq!(
            engine.evaluate("n").expect("valid source"),
            ScriptValue::Number(1.0),
            "an identical registration is deduplicated (the D116 probe-measured browser shape)"
        );
    }

    #[test]
    fn should_set_target_and_current_target_on_the_event_when_dispatched() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var ids = ''; \
                 addEventListener('x', function (e) { \
                     ids = (e.target === globalThis) + ',' + (e.currentTarget === globalThis); \
                 });",
            )
            .expect("valid source evaluates");
        engine
            .evaluate("dispatchEvent(new Event('x'));")
            .expect("the dispatch runs");
        assert_eq!(
            engine.evaluate("ids").expect("valid source"),
            ScriptValue::String("true,true".to_owned()),
            "the dispatch fields point at the target"
        );
    }

    // --- Event propagation v0 (leg 53, D61) ---------------------------------
    //
    // The realm tree exists (the D58 node state carries `parent`; hydration
    // links it), so a dispatch walks the propagation path: capture phase
    // (outermost inward), at-target (registration order), bubble phase
    // (innermost outward, gated on the event's `bubbles` flag).

    /// The three-level attached tree the propagation tests share, written
    /// inline in each fixture: the realm body carries `div`, which carries
    /// `inner` — the propagation path for `inner` is window → document →
    /// body → div → inner (D61).
    #[test]
    fn should_bubble_an_event_to_ancestor_listeners_when_the_event_bubbles() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var order = ''; \
                     inner.addEventListener('x', function (e) { \
                         order += 'inner:' + (e.target === inner) + ',' \
                             + (e.currentTarget === inner) + ',' + (this === inner) + ';'; \
                     }); \
                     div.addEventListener('x', function (e) { \
                         order += 'div:' + (e.target === inner) + ',' \
                             + (e.currentTarget === div) + ',' + (this === div) + ';'; \
                     }); \
                     inner.dispatchEvent(new Event('x', { bubbles: true })); \
                     order"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("inner:true,true,true;div:true,true,true;".to_owned()),
            "the event fires at the target, then bubbles to the parent — the target \
             stays, currentTarget/`this` track the firing node"
        );
    }

    #[test]
    fn should_not_reach_ancestor_listeners_when_the_event_does_not_bubble() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var order = ''; \
                     inner.addEventListener('x', function () { order += 'inner'; }); \
                     div.addEventListener('x', function () { order += 'div'; }); \
                     inner.dispatchEvent(new Event('x')); \
                     order"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("inner".to_owned()),
            "a non-bubbling event fires at the target only (the spec default)"
        );
    }

    #[test]
    fn should_run_capture_listeners_from_the_outermost_node_inward() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var order = ''; \
                     window.addEventListener('x', function () { order += 'window,'; }, \
                         { capture: true }); \
                     div.addEventListener('x', function (e) { \
                         order += 'div:' + (e.currentTarget === div) + ','; \
                     }, { capture: true }); \
                     inner.addEventListener('x', function () { order += 'inner'; }); \
                     inner.dispatchEvent(new Event('x', { bubbles: true })); \
                     order"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("window,div:true,inner".to_owned()),
            "the capture phase runs outermost inward — window before div before the target"
        );
    }

    #[test]
    fn should_run_at_target_listeners_in_registration_order_regardless_of_capture() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var order = ''; \
                     inner.addEventListener('x', function () { order += 'a'; }); \
                     inner.addEventListener('x', function () { order += 'b'; }, \
                         { capture: true }); \
                     inner.dispatchEvent(new Event('x', { bubbles: true })); \
                     order"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("ab".to_owned()),
            "at the target, capture and non-capture listeners fire in registration order"
        );
    }

    #[test]
    fn should_accept_the_boolean_capture_shorthand_when_options_is_a_boolean() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var order = ''; \
                     div.addEventListener('x', function () { order += 'div,'; }, true); \
                     inner.addEventListener('x', function () { order += 'inner'; }); \
                     inner.dispatchEvent(new Event('x', { bubbles: true })); \
                     order"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("div,inner".to_owned()),
            "the boolean options shorthand registers a capture listener (the browser form)"
        );
    }

    #[test]
    fn should_stop_between_nodes_when_stop_propagation_is_called_on_a_child() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var order = ''; \
                     inner.addEventListener('x', function (e) { \
                         order += 'a'; \
                         e.stopPropagation(); \
                         order += 'b'; \
                     }); \
                     inner.addEventListener('x', function () { order += 'c'; }); \
                     div.addEventListener('x', function () { order += 'div'; }); \
                     inner.dispatchEvent(new Event('x', { bubbles: true })); \
                     order"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("abc".to_owned()),
            "stopPropagation scopes to other nodes — the same-target listeners still run, \
             the parent stays silent"
        );
    }

    #[test]
    fn should_stop_the_whole_dispatch_when_a_capture_listener_stops_propagation() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var order = ''; \
                     div.addEventListener('x', function (e) { \
                         order += 'div'; \
                         e.stopPropagation(); \
                     }, { capture: true }); \
                     inner.addEventListener('x', function () { order += 'inner'; }); \
                     inner.dispatchEvent(new Event('x', { bubbles: true })); \
                     order"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("div".to_owned()),
            "a capture-phase stopPropagation halts the dispatch before the target"
        );
    }

    #[test]
    fn should_stop_everything_after_the_target_when_stop_immediate_propagation_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var order = ''; \
                     inner.addEventListener('x', function (e) { \
                         order += 'a'; \
                         e.stopImmediatePropagation(); \
                         order += 'b'; \
                     }); \
                     inner.addEventListener('x', function () { order += 'c'; }); \
                     div.addEventListener('x', function () { order += 'div'; }); \
                     inner.dispatchEvent(new Event('x', { bubbles: true })); \
                     order"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("ab".to_owned()),
            "stopImmediatePropagation skips the rest of the target and all later nodes"
        );
    }

    #[test]
    fn should_not_reach_the_window_when_the_target_is_detached() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var n = 0; var g = 0; \
                     el.addEventListener('x', function () { n += 1; }); \
                     addEventListener('x', function () { g += 1; }); \
                     el.dispatchEvent(new Event('x', { bubbles: true })); \
                     n + ',' + g"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1,0".to_owned()),
            "a detached node's path is the node alone — the window never joins"
        );
    }

    #[test]
    fn should_fail_closed_when_the_parent_chain_is_cyclic() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var div = document.createElement('div'); \
                 document.body.appendChild(div); \
                 document.body.__rowser_script_dom.parent = document.body; \
                 div.dispatchEvent(new Event('x', { bubbles: true }))",
            )
            .expect_err("a self-loop parent chain fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(!message(&error).is_empty(), "the error carries a message");
    }

    #[test]
    fn should_fail_closed_when_the_listener_options_are_malformed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("addEventListener('x', function () {}, 42);")
            .expect_err("a non-object, non-boolean options argument fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate("addEventListener('x', function () {}, { capture: 'yes' });")
            .expect_err("a non-boolean capture flag fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fire_a_once_listener_only_on_the_first_dispatch() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var n = 0; \
                     el.addEventListener('x', function () { n += 1; }, { once: true }); \
                     el.dispatchEvent(new Event('x')); \
                     el.dispatchEvent(new Event('x')); \
                     String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1".to_owned()),
            "a once listener fires on the first dispatch only"
        );
    }

    #[test]
    fn should_remove_only_the_once_listener_and_keep_the_other_registrations() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var order = ''; \
                     el.addEventListener('x', function () { order += 'once,'; }, { once: true }); \
                     el.addEventListener('x', function () { order += 'keep,'; }); \
                     el.dispatchEvent(new Event('x')); \
                     var first = order; \
                     el.dispatchEvent(new Event('x')); \
                     first + '|' + order"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("once,keep,|once,keep,keep,".to_owned()),
            "the once removal spends only its own registration — the keeper fires on both dispatches"
        );
    }

    #[test]
    fn should_keep_a_once_listener_when_stop_immediate_propagation_skips_it() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var n = 0; \
                     var stopper = function (e) { e.stopImmediatePropagation(); }; \
                     el.addEventListener('y', stopper); \
                     el.addEventListener('y', function () { n += 1; }, { once: true }); \
                     el.dispatchEvent(new Event('y')); \
                     el.removeEventListener('y', stopper); \
                     el.dispatchEvent(new Event('y')); \
                     String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1".to_owned()),
            "a once listener skipped by stopImmediatePropagation is not removed"
        );
    }

    #[test]
    fn should_ignore_prevent_default_from_a_passive_listener() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var dp = null; \
                     el.addEventListener('x', function (e) { \
                         e.preventDefault(); \
                         dp = e.defaultPrevented; \
                     }, { passive: true }); \
                     var ret = el.dispatchEvent(new Event('x', { cancelable: true })); \
                     String(dp) + ',' + String(ret)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("false,true".to_owned()),
            "a passive listener's preventDefault is ignored (the browser shape)"
        );
    }

    #[test]
    fn should_let_a_later_non_passive_listener_prevent_default_after_a_passive_one() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var dp = null; \
                     el.addEventListener('x', function (e) { e.preventDefault(); }, \
                         { passive: true }); \
                     el.addEventListener('x', function (e) { \
                         dp = e.defaultPrevented; \
                         e.preventDefault(); \
                     }); \
                     var ret = el.dispatchEvent(new Event('x', { cancelable: true })); \
                     String(dp) + ',' + String(ret)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("false,false".to_owned()),
            "the passive marker does not leak into a later listener's preventDefault"
        );
    }

    #[test]
    fn should_keep_a_capture_registration_when_a_bare_remove_event_listener_call_targets_it() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var cap = 0; var bub = 0; \
                     var capFn = function () { cap += 1; }; \
                     el.addEventListener('x', capFn, { capture: true }); \
                     el.addEventListener('x', function () { bub += 1; }); \
                     el.removeEventListener('x', capFn); \
                     el.dispatchEvent(new Event('x')); \
                     String(cap) + ',' + String(bub)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1,1".to_owned()),
            "a bare removal matches only non-capture registrations"
        );
    }

    #[test]
    fn should_keep_a_bubble_registration_when_a_capture_qualified_removal_targets_it() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var cap = 0; var bub = 0; \
                     var bubFn = function () { bub += 1; }; \
                     el.addEventListener('x', function () { cap += 1; }, { capture: true }); \
                     el.addEventListener('x', bubFn); \
                     el.removeEventListener('x', bubFn, { capture: true }); \
                     el.dispatchEvent(new Event('x')); \
                     String(cap) + ',' + String(bub)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1,1".to_owned()),
            "a capture-qualified removal matches only capture registrations"
        );
    }

    #[test]
    fn should_fail_closed_when_the_listener_options_carry_a_non_boolean_once_or_passive_flag() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("addEventListener('x', function () {}, { once: 'yes' });")
            .expect_err("a non-boolean once flag fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate("addEventListener('x', function () {}, { passive: 1 });")
            .expect_err("a non-boolean passive flag fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_the_removal_options_are_malformed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("removeEventListener('x', function () {}, 42);")
            .expect_err("a non-object, non-boolean removal options argument fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate("removeEventListener('x', function () {}, { once: 'yes' });")
            .expect_err("a non-boolean flag in the removal options fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_read_a_tampered_once_flag_as_false() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var n = 0; \
                     el.addEventListener('x', function () { n += 1; }, { once: true }); \
                     el.__rowser_script_event_listeners.entries[1].once = 'yes'; \
                     el.dispatchEvent(new Event('x')); \
                     el.dispatchEvent(new Event('x')); \
                     String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("2".to_owned()),
            "a tampered non-boolean once flag reads false — no auto-removal (the D56 direction)"
        );
    }

    #[test]
    fn should_keep_once_false_under_the_boolean_options_shorthand() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var n = 0; \
                     el.addEventListener('x', function () { n += 1; }, true); \
                     el.dispatchEvent(new Event('x')); \
                     el.dispatchEvent(new Event('x')); \
                     String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("2".to_owned()),
            "the boolean shorthand sets the capture flag only — once stays false"
        );
    }

    #[test]
    fn should_consume_a_once_listener_before_invoking_it_when_the_listener_throws() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.__el = document.createElement('div'); \
                 window.__el.addEventListener('x', function () { \
                     throw new Error('boom'); \
                 }, { once: true });",
            )
            .expect("valid source evaluates");
        let error = engine
            .evaluate("window.__el.dispatchEvent(new Event('x'));")
            .expect_err("a throwing once listener fails the dispatch closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert_eq!(
            engine
                .evaluate("String(window.__el.dispatchEvent(new Event('x')))")
                .expect("the second dispatch runs"),
            ScriptValue::String("true".to_owned()),
            "the once listener is spent at its invocation attempt — the browser removes it too"
        );
    }

    // --- registration dedup (D116, leg 108) ---------------------------------
    //
    // The DOM "add" algorithm deduplicates: an existing registration with the
    // same event type, the same callback identity, and the same capture flag
    // wins — the new registration is not added, and the existing entry's
    // `once`/`passive` flags ride (the probe-measured browser shapes: a bare
    // re-add fires once; capture stays distinct; the options do not ride the
    // key; distinct callbacks and distinct types both remain; a removal
    // re-opens the registration).

    #[test]
    fn should_keep_capture_and_non_capture_registrations_of_the_same_callback_distinct() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var n = 0; \
                     var f = function () { n += 1; }; \
                     el.addEventListener('x', f); \
                     el.addEventListener('x', f, { capture: true }); \
                     el.dispatchEvent(new Event('x')); \
                     String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("2".to_owned()),
            "the capture flag rides the dedup key — a bare and a capture registration of \
             the same callback both remain (the probe-measured browser shape B)"
        );
    }

    #[test]
    fn should_deduplicate_regardless_of_the_once_and_passive_flags() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var n = 0; \
                     var f = function () { n += 1; }; \
                     el.addEventListener('x', f, { once: true, passive: true }); \
                     el.addEventListener('x', f); \
                     el.dispatchEvent(new Event('x')); \
                     el.dispatchEvent(new Event('x')); \
                     String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1".to_owned()),
            "the options do not ride the dedup key — the bare re-add is a no-op and the \
             existing once registration wins (the probe-measured browser shape C)"
        );
    }

    #[test]
    fn should_not_deduplicate_distinct_callbacks_with_the_same_source() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var n = 0; \
                     el.addEventListener('x', function () { n += 1; }); \
                     el.addEventListener('x', function () { n += 1; }); \
                     el.dispatchEvent(new Event('x')); \
                     String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("2".to_owned()),
            "the dedup compares callback identity, not source text — two distinct \
             function objects both remain (the probe-measured browser shape D)"
        );
    }

    #[test]
    fn should_allow_re_registration_after_removal_of_the_deduplicated_listener() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var n = 0; \
                     var f = function () { n += 1; }; \
                     el.addEventListener('x', f); \
                     el.addEventListener('x', f); \
                     el.removeEventListener('x', f); \
                     el.dispatchEvent(new Event('x')); \
                     var first = String(n); \
                     el.addEventListener('x', f); \
                     el.dispatchEvent(new Event('x')); \
                     first + '|' + String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("0|1".to_owned()),
            "the dedup does not break the removal — the removed registration is gone and \
             a re-add registers afresh (the probe-measured browser shape E)"
        );
    }

    #[test]
    fn should_deduplicate_per_event_type() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var n = 0; \
                     var f = function () { n += 1; }; \
                     el.addEventListener('x', f); \
                     el.addEventListener('y', f); \
                     el.dispatchEvent(new Event('x')); \
                     var afterX = String(n); \
                     el.dispatchEvent(new Event('y')); \
                     afterX + '|' + String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1|2".to_owned()),
            "the event type rides the dedup key — the same callback on two types both \
             remain and each dispatch fires its own registration once (the probe-measured \
             browser shape F)"
        );
    }

    // --- the event-phase property + the phase-constants family (D113, leg 105) ---

    #[test]
    fn should_read_the_event_phase_as_zero_before_dispatch() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("new Event('x').eventPhase + ',' + new CustomEvent('c').eventPhase")
                .expect("valid source evaluates"),
            ScriptValue::String("0,0".to_owned()),
            "a freshly built event reads the NONE phase (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_expose_the_phase_constants_on_the_event_constructor() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "Event.NONE + ',' + Event.CAPTURING_PHASE + ',' + Event.AT_TARGET + ',' \
                     + Event.BUBBLING_PHASE"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("0,1,2,3".to_owned()),
            "the four phase constants ride the Event constructor (the D100 statics precedent)"
        );
    }

    #[test]
    fn should_not_expose_the_phase_constants_on_the_global_object() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "typeof window.NONE + ',' + typeof window.CAPTURING_PHASE + ',' \
                     + typeof window.AT_TARGET + ',' + typeof window.BUBBLING_PHASE"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("undefined,undefined,undefined,undefined".to_owned()),
            "the constants ride the constructor only (the probe-measured shape: the \
             browser's `window.CAPTURING_PHASE` is undefined)"
        );
    }

    #[test]
    fn should_read_the_event_phase_one_two_three_across_the_dispatch_phases() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var seen = ''; \
                     window.addEventListener('x', function (e) { \
                         seen += 'cap:' + e.eventPhase + ','; \
                     }, { capture: true }); \
                     inner.addEventListener('x', function (e) { \
                         seen += 'tgt:' + e.eventPhase + ','; \
                     }); \
                     div.addEventListener('x', function (e) { \
                         seen += 'bub:' + e.eventPhase; \
                     }); \
                     inner.dispatchEvent(new Event('x', { bubbles: true })); \
                     seen"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("cap:1,tgt:2,bub:3".to_owned()),
            "capture reads 1, at-target reads 2, bubble reads 3 (the probe-measured \
             browser shape)"
        );
    }

    #[test]
    fn should_read_the_event_phase_two_for_a_single_node_path() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var win = ''; \
                     window.addEventListener('z', function (e) { \
                         win = String(e.eventPhase); \
                     }); \
                     window.dispatchEvent(new Event('z')); \
                     var d = document.createElement('div'); \
                     var det = ''; \
                     d.addEventListener('y', function (e) { \
                         det = String(e.eventPhase); \
                     }); \
                     d.dispatchEvent(new Event('y')); \
                     win + ',' + det"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("2,2".to_owned()),
            "a window or detached target is its own path — the at-target phase reads 2"
        );
    }

    #[test]
    fn should_read_the_event_phase_during_a_non_bubbling_dispatch() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var seen = ''; \
                     div.addEventListener('x', function (e) { \
                         seen += 'cap:' + e.eventPhase + ','; \
                     }, { capture: true }); \
                     inner.addEventListener('x', function (e) { \
                         seen += 'tgt:' + e.eventPhase + ','; \
                     }); \
                     div.addEventListener('x', function () { seen += 'bub'; }); \
                     inner.dispatchEvent(new Event('x')); \
                     seen"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("cap:1,tgt:2,".to_owned()),
            "a non-bubbling event still runs the capture phase (1) and at-target (2) — \
             the bubble listener never runs"
        );
    }

    #[test]
    fn should_reset_the_event_phase_to_zero_after_the_dispatch_completes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var e = new Event('x', { bubbles: true }); \
                     window.dispatchEvent(e); \
                     String(e.eventPhase)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("0".to_owned()),
            "the phase resets to NONE after a bubbled dispatch (the probe-measured shape)"
        );
        assert_eq!(
            engine
                .evaluate(
                    "var e = new Event('y'); \
                     window.dispatchEvent(e); \
                     String(e.eventPhase)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("0".to_owned()),
            "the phase resets after a non-bubbling dispatch too"
        );
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     div.addEventListener('x', function (e) { \
                         e.stopPropagation(); \
                     }, { capture: true }); \
                     var e = new Event('x', { bubbles: true }); \
                     inner.dispatchEvent(e); \
                     String(e.eventPhase)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("0".to_owned()),
            "the phase resets even when the dispatch stops early"
        );
    }

    #[test]
    fn should_reset_the_event_phase_before_the_microtask_checkpoint() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var seen = 'unset'; \
                 addEventListener('x', function (e) { \
                     Promise.resolve().then(function () { seen = String(e.eventPhase); }); \
                 });",
            )
            .expect("valid source evaluates");
        engine
            .evaluate("dispatchEvent(new Event('x'));")
            .expect("the dispatch runs");
        assert_eq!(
            engine.evaluate("seen").expect("valid source"),
            ScriptValue::String("unset".to_owned()),
            "the script-originated dispatch defers the microtask — the phase \
             read happens after the dispatch, at the job checkpoint"
        );
        engine.run_jobs().expect("the job checkpoint flushes");
        assert_eq!(
            engine.evaluate("seen").expect("valid source"),
            ScriptValue::String("0".to_owned()),
            "the phase reset rides before the microtask checkpoint — the listener's \
             microtask reads NONE (the browser's checkpoint runs after the dispatch \
             task, by which time the phase has reset)"
        );
    }

    #[test]
    fn should_re_run_the_phases_and_reset_on_a_redispatched_event() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var phases = []; \
                     inner.addEventListener('x', function (e) { \
                         phases.push(e.eventPhase); \
                     }); \
                     var e = new Event('x', { bubbles: true }); \
                     inner.dispatchEvent(e); \
                     var afterFirst = e.eventPhase; \
                     inner.dispatchEvent(e); \
                     afterFirst + '->' + e.eventPhase + ':' + phases.join(',')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("0->0:2,2".to_owned()),
            "each dispatch re-runs the phases and resets (the probe-measured reuse shape)"
        );
    }

    #[test]
    fn should_let_a_listener_write_the_event_phase_within_the_dispatch() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var div = document.createElement('div'); \
                     var inner = document.createElement('button'); \
                     document.body.appendChild(div); \
                     div.appendChild(inner); \
                     var seen = ''; \
                     inner.addEventListener('x', function (e) { e.eventPhase = 42; }); \
                     inner.addEventListener('x', function (e) { \
                         seen = String(e.eventPhase); \
                     }); \
                     inner.dispatchEvent(new Event('x', { bubbles: true })); \
                     seen"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("42".to_owned()),
            "the realm keeps the D57 plain-object posture — the event-phase property is \
             a plain writable data property (the browser's getter-only shape is the \
             recorded divergence; the D56 tamper class)"
        );
    }

    #[test]
    fn should_keep_the_last_phase_value_when_a_listener_throws_ends_the_dispatch() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var div = document.createElement('div'); \
                 var inner = document.createElement('button'); \
                 document.body.appendChild(div); \
                 div.appendChild(inner); \
                 window.__phaseEvent = new Event('x', { bubbles: true }); \
                 inner.addEventListener('x', function () { throw new Error('boom'); });",
            )
            .expect("valid source evaluates");
        let error = engine
            .evaluate("inner.dispatchEvent(window.__phaseEvent);")
            .expect_err("a throwing listener fails the dispatch closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert_eq!(
            engine
                .evaluate("String(window.__phaseEvent.eventPhase)")
                .expect("valid source"),
            ScriptValue::String("2".to_owned()),
            "the dispatch fails closed before the reset — the event keeps its last \
             phase value (the realm's throw posture; the browser continues and resets)"
        );
    }
}
