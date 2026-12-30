//! Event model v0: the DOM-free event surface over the JS seam
//! (docs/decisions.md D57, leg 49).
//!
//! The `Event`/`CustomEvent` constructors and the
//! `addEventListener`/`removeEventListener`/`dispatchEvent` methods land atop
//! the D56 binding pattern: safe function-pointer shims (the workspace denies
//! `unsafe_code`; the constructors ride Boa's safe `FunctionObjectBuilder`
//! constructor path), and the listener state rides the target object itself —
//! a hidden `__rowser_script_event_listeners` property per target. In v0 the
//! only targets are objects page script already has (the global object, or
//! any object the methods are borrowed onto); per-element targets arrive with
//! the DOM bridge.
//!
//! Dispatch is single-target (no bubbling or capture — there is no tree
//! yet): listeners fire in registration order, `stopImmediatePropagation`
//! skips the rest, `stopPropagation` is recorded but inert on a single
//! target, a throwing listener ends the dispatch without consuming the
//! registration (browsers report-and-continue — the v0 seam fails closed,
//! recorded), and promise jobs drain when the dispatch completes (the
//! microtask checkpoint). Every failure stays fail-closed on the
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
    register_constructor(context, "Event", 1, event_shim)?;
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
) -> Result<(), ScriptError> {
    let function = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(shim))
        .constructor(true)
        .name(name)
        .length(length)
        .build();
    context
        .global_object()
        .set(JsString::from(name), function, true, context)
        .map(|_| ())
        .map_err(|error| ScriptError::Engine(error.to_string()))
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
/// (the spec behaviour), otherwise it flips `defaultPrevented`.
fn prevent_default_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let event = this
        .as_object()
        .ok_or_else(|| type_error("preventDefault called on a non-object"))?;
    if read_flag(&event, "cancelable", context)? {
        event.set(JsString::from("defaultPrevented"), true, true, context)?;
    }
    Ok(JsValue::undefined())
}

/// The `stopPropagation()` method: sets the flag. On v0's single-target
/// dispatch the flag is inert for later listeners on the same target (the
/// spec scopes it to other nodes — recorded).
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
/// form); the options argument (`capture`/`once`/`passive`) is ignored in v0
/// (recorded — capture ordering needs a tree). Identical registrations are
/// not deduplicated (recorded refinement).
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

    let store = ensure_listeners_store(&target, context)?;
    let next_id = read_next_id(&store, context)?;
    let entries = entries_object(&store, context)?;
    let entry = ObjectInitializer::new(context)
        .property(
            JsString::from("type"),
            JsString::from(event_type),
            Attribute::all(),
        )
        .property(JsString::from("callback"), callback, Attribute::all())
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

/// The `removeEventListener(type, callback)` method: removes the first
/// matching registration (type + callback identity, registration order). A
/// non-callable callback removes nothing (the browser behaviour); an absent
/// store or an unknown pair is a no-op.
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

    if let Some(store) = listeners_store(&target, context)? {
        let entries = entries_object(&store, context)?;
        let mut registrations = collect_registrations(&entries, context)?;
        registrations.sort_by_key(|registration| registration.0);
        for (id, stored_type, stored_callback) in registrations {
            if stored_type != event_type {
                continue;
            }
            let same_callback = match (stored_callback.as_object(), callback.as_object()) {
                (Some(left), Some(right)) => left == right,
                _ => false,
            };
            if same_callback {
                entries.delete_property_or_throw(JsString::from(id.to_string()), context)?;
                break;
            }
        }
    }
    Ok(JsValue::undefined())
}

/// The `dispatchEvent(event)` method: runs the event over `this`'s
/// listeners. The event must be an object with a string `type` (fail-closed
/// otherwise); the dispatch itself rides [`dispatch_event_object`].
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
    let result = dispatch_event_object(context, &target, &event)?;
    Ok(JsValue::from(result))
}

/// The dispatch core over an already-resolved target and event object.
///
/// `target`/`currentTarget` are set to the target before the listeners run;
/// the matching registrations fire in registration order;
/// `stopImmediatePropagation` skips the rest; a throwing listener ends the
/// dispatch without consuming the registration (recorded); promise jobs
/// queued by listeners drain when the dispatch completes (the microtask
/// checkpoint); the return is `!(cancelable && defaultPrevented)` (the spec
/// dispatch result). Crate-visible: the `dispatchEvent` shim and the DOM
/// bridge's `click()` share it (D58).
pub(crate) fn dispatch_event_object(
    context: &mut Context,
    target: &JsObject,
    event: &JsObject,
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

    let event_value = JsValue::from(event.clone());
    let mut registrations = match listeners_store(target, context)? {
        Some(store) => {
            let entries = entries_object(&store, context)?;
            collect_registrations(&entries, context)?
                .into_iter()
                .filter(|(_, stored_type, _)| *stored_type == event_type)
                .collect::<Vec<_>>()
        }
        None => Vec::new(),
    };
    registrations.sort_by_key(|registration| registration.0);

    for (_id, _stored_type, callback) in registrations {
        if read_flag(event, STOP_IMMEDIATE_PROPAGATION_FLAG, context)? {
            break;
        }
        let callable = callback
            .as_callable()
            .ok_or_else(|| type_error("a registered event listener is no longer callable"))?;
        callable.call(
            &JsValue::from(target.clone()),
            std::slice::from_ref(&event_value),
            context,
        )?;
    }

    // The microtask checkpoint: jobs queued by listeners drain when the
    // dispatch completes (the DOM event-loop order).
    context.run_jobs()?;

    let cancelable = read_flag(event, "cancelable", context)?;
    let prevented = read_flag(event, "defaultPrevented", context)?;
    Ok(!(cancelable && prevented))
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

/// Collects the registrations as `(id, type, callback)` triples. Malformed
/// entries (a non-object value, a non-string type, a non-numeric key) are
/// skipped rather than registered — the store is host-written and
/// page-tampering is the recorded D56 refinement class.
fn collect_registrations(
    entries: &JsObject,
    context: &mut Context,
) -> JsResult<Vec<(u32, String, JsValue)>> {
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
        registrations.push((id, stored_type, callback));
    }
    Ok(registrations)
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
            "stopPropagation affects other nodes only — same-target listeners still run (v0 is single-target)"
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
    fn should_flush_jobs_queued_by_a_listener_when_the_dispatch_completes() {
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
            ScriptValue::String("job".to_owned()),
            "the listener's microtask drained at the dispatch checkpoint"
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
    fn should_fire_the_same_listener_twice_when_it_is_registered_twice() {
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
            ScriptValue::Number(2.0),
            "v0 does not deduplicate identical registrations (recorded refinement)"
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
}
